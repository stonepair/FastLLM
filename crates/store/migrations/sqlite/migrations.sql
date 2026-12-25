-- fastllm-migration: 0001_channels.sql
-- Upstream channels: one row per upstream account / endpoint.
--
-- Design notes (compared with the reference gateways):
--
-- * Configuration only. Fast-changing runtime state (cooldown until, current
--   concurrency, last latency) lives in memory or Redis, never here: writing
--   it per request would put the database on the hot path. (sub2api stores
--   rate_limited_at / overload_until on the account row; new-api writes
--   response_time and used_quota back to the channel.)
-- * Lists are child tables, not comma-separated strings, so they can be
--   indexed, constrained and edited row by row. (new-api stores `models` and
--   `group` as "a,b,c" and keeps a derived `abilities` table in sync.)
-- * One credential per row in `channel_keys`, each with its own status, so a
--   channel can hold several upstream keys and disable one without touching
--   the others. (new-api packs keys into one newline-separated column with
--   per-index status in JSON.)
-- * Secrets are encrypted at rest (AES-256-GCM, key from the environment);
--   the database never holds a plaintext upstream key. (new-api and sub2api
--   store them in plaintext.)
-- * Protocol is a closed set checked by the database; vendor-specific knobs
--   go in `settings` (JSON), not new columns. (sub2api's group table grew to
--   60+ columns.)

CREATE TABLE channels (
    id            INTEGER PRIMARY KEY,
    name          TEXT    NOT NULL UNIQUE,
    -- Wire protocol spoken by the upstream.
    protocol      TEXT    NOT NULL CHECK (protocol IN ('openai_chat', 'openai_responses', 'anthropic', 'gemini')),
    -- Scheme + host, optionally with a path prefix.
    base_url      TEXT    NOT NULL CHECK (base_url LIKE 'http://%' OR base_url LIKE 'https://%'),
    -- Higher priority is tried first; failover moves to the next tier.
    priority      INTEGER NOT NULL DEFAULT 0,
    -- Relative share among channels of the same priority.
    weight        INTEGER NOT NULL DEFAULT 1 CHECK (weight >= 0),
    -- Outbound HTTP/SOCKS5 proxy URL, if any.
    proxy         TEXT,
    -- Admin switch. Automatic health decisions do not flip this flag.
    enabled       INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    -- Protocol-specific options (e.g. Azure api-version), JSON object.
    settings      TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(settings) AND json_type(settings) = 'object'),
    remark        TEXT,
    created_at    INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at    INTEGER NOT NULL DEFAULT (unixepoch())
);

-- Models a channel serves, and the upstream name for each.
CREATE TABLE channel_models (
    channel_id     INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    -- Name clients request.
    model          TEXT    NOT NULL,
    -- Name sent upstream; NULL means the same as `model`.
    upstream_model TEXT,
    PRIMARY KEY (channel_id, model)
);
-- Routing looks channels up by model.
CREATE INDEX channel_models_by_model ON channel_models (model);

-- Upstream credentials. A channel needs at least one enabled key to serve.
CREATE TABLE channel_keys (
    id          INTEGER PRIMARY KEY,
    channel_id  INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    -- AES-256-GCM: 12-byte nonce || ciphertext || 16-byte tag.
    secret      BLOB    NOT NULL,
    -- Last characters of the plaintext key, for display only.
    hint        TEXT    NOT NULL,
    enabled     INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    created_at  INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX channel_keys_by_channel ON channel_keys (channel_id);

-- fastllm-migration: 0002_channel_provider.sql
-- Who runs the upstream, separate from the protocol it speaks: DeepSeek
-- serves both the OpenAI Chat and the Anthropic protocol, with its own
-- differences from each. Values are defined by `fastllm_providers::Provider`;
-- unknown names fail the snapshot load, so they are checked in code rather
-- than by a CHECK constraint that would need a table rebuild per provider.
ALTER TABLE channels ADD COLUMN provider TEXT NOT NULL DEFAULT 'generic';

-- fastllm-migration: 0003_admin_sessions.sql
-- Admin UI logins: one row per login, updated in place on each refresh.
--
-- A login holds one live refresh token. Refreshing replaces it and keeps
-- the replaced one's hash in `previous_hash`, so a replay of that token is
-- still recognised: within a few seconds it is a second tab racing this
-- one, later it means the token leaked and the login is revoked. Tokens
-- older than the previous one are not kept; a replay of those is simply
-- rejected as unknown.
--
-- One row per login keeps the table proportional to the number of people
-- signed in, however often they refresh. Ended logins are deleted by
-- `RefreshTokens::prune`.
--
-- Only SHA-256 digests of tokens are stored: a copy of the database does
-- not yield a usable cookie. Times are Unix seconds.

CREATE TABLE admin_logins (
    id                 INTEGER PRIMARY KEY,
    -- Random id, also carried by this login's access tokens.
    family             TEXT    NOT NULL UNIQUE,
    -- Whose login this is. Until there is a users table, a digest of the
    -- admin token: changing FASTLLM_ADMIN_TOKEN signs every browser out.
    subject            BLOB    NOT NULL,
    current_hash       BLOB    NOT NULL UNIQUE,
    previous_hash      BLOB    UNIQUE,
    -- When `current_hash` replaced `previous_hash`.
    rotated_at         INTEGER,
    created_at         INTEGER NOT NULL DEFAULT (unixepoch()),
    -- The current token stops working at `expires_at` (idle timeout); no
    -- token of the login outlives `family_expires_at` (absolute lifetime).
    expires_at         INTEGER NOT NULL,
    family_expires_at  INTEGER NOT NULL,
    -- Set on logout, reuse detection or admin revocation. Kept until the
    -- login would have expired, so replays still get a definite answer.
    revoked_at         INTEGER
);

CREATE INDEX admin_logins_family_expires ON admin_logins (family_expires_at);

-- fastllm-migration: 0004_api_keys.sql
-- Client API keys for the relay endpoints (`/v1/...`), e.g.
-- `sk-fastllm-<48 base62 chars>`.
--
-- Only the SHA-256 of each API key is stored; the full API key is shown once,
-- when it is created. API keys carry about 285 bits of randomness, so a fast
-- hash is enough (a slow one such as argon2 would add its cost to every
-- request). `hint` keeps the last four characters for display.
--
-- The relay never queries this table per request: enabled API keys are part
-- of the snapshot loaded with the channels. `last_used_at` is written back
-- in batches, off the request path.
--
-- Quotas, rate limits and model/channel restrictions belong to the users
-- and billing work (roadmap §4) and will be added as columns then.

CREATE TABLE api_keys (
    id            INTEGER PRIMARY KEY,
    name          TEXT    NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    token_hash    BLOB    NOT NULL UNIQUE,
    hint          TEXT    NOT NULL,
    enabled       INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    -- Unix seconds; NULL never expires.
    expires_at    INTEGER,
    created_at    INTEGER NOT NULL DEFAULT (unixepoch()),
    last_used_at  INTEGER
);

-- fastllm-migration: 0005_stable_ids.sql
-- no-transaction
--
-- Stable identities for channels, keys and API keys.
--
-- * Every `id` becomes AUTOINCREMENT, so an id is never handed out twice,
--   even after the row with the highest id is deleted. Plain INTEGER
--   PRIMARY KEY reuses max(id) + 1, which would silently attach old logs,
--   cooldown state or API key bindings to an unrelated new row.
-- * Channels gain `uid`, a UUIDv7 that is globally unique and never
--   changes. `id` stays the local key every table joins on; `uid` is what
--   identifies a channel outside this gateway, e.g. when one gateway hands
--   a channel to another. Existing channels get a uid generated here (a
--   random UUIDv4, since SQL cannot mint v7); new ones get v7 from code.
--
-- SQLite cannot alter a primary key, so each table is rebuilt following
-- https://www.sqlite.org/lang_altertable.html#otheralter. That needs
-- foreign keys off, which SQLite ignores inside a transaction, hence
-- `no-transaction` above and an explicit transaction here. Existing ids
-- and data are copied unchanged.

PRAGMA foreign_keys = OFF;

BEGIN;

CREATE TABLE channels_new (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    -- Global, immutable identity (UUID, lowercase hyphenated text).
    uid           TEXT    NOT NULL UNIQUE CHECK (length(uid) = 36),
    name          TEXT    NOT NULL UNIQUE,
    protocol      TEXT    NOT NULL CHECK (protocol IN ('openai_chat', 'openai_responses', 'anthropic', 'gemini')),
    provider      TEXT    NOT NULL DEFAULT 'generic',
    base_url      TEXT    NOT NULL CHECK (base_url LIKE 'http://%' OR base_url LIKE 'https://%'),
    priority      INTEGER NOT NULL DEFAULT 0,
    weight        INTEGER NOT NULL DEFAULT 1 CHECK (weight >= 0),
    proxy         TEXT,
    enabled       INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    settings      TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(settings) AND json_type(settings) = 'object'),
    remark        TEXT,
    created_at    INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at    INTEGER NOT NULL DEFAULT (unixepoch())
);

INSERT INTO channels_new
    (id, uid, name, protocol, provider, base_url, priority, weight, proxy,
     enabled, settings, remark, created_at, updated_at)
SELECT id,
       -- Random UUIDv4 in canonical form.
       lower(printf('%s-%s-4%s-%s%s-%s',
           hex(randomblob(4)), hex(randomblob(2)), substr(hex(randomblob(2)), 2),
           substr('89ab', 1 + (abs(random()) % 4), 1), substr(hex(randomblob(2)), 2),
           hex(randomblob(6)))),
       name, protocol, provider, base_url, priority, weight, proxy,
       enabled, settings, remark, created_at, updated_at
FROM channels;

CREATE TABLE channel_keys_new (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    channel_id  INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    -- AES-256-GCM: 12-byte nonce || ciphertext || 16-byte tag.
    secret      BLOB    NOT NULL,
    -- Last characters of the plaintext key, for display only.
    hint        TEXT    NOT NULL,
    enabled     INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    created_at  INTEGER NOT NULL DEFAULT (unixepoch())
);
INSERT INTO channel_keys_new SELECT id, channel_id, secret, hint, enabled, created_at FROM channel_keys;

CREATE TABLE api_keys_new (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    name          TEXT    NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    token_hash    BLOB    NOT NULL UNIQUE,
    hint          TEXT    NOT NULL,
    enabled       INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    expires_at    INTEGER,
    created_at    INTEGER NOT NULL DEFAULT (unixepoch()),
    last_used_at  INTEGER
);
INSERT INTO api_keys_new SELECT * FROM api_keys;

DROP TABLE channel_keys;
DROP TABLE channels;
DROP TABLE api_keys;
ALTER TABLE channels_new RENAME TO channels;
ALTER TABLE channel_keys_new RENAME TO channel_keys;
ALTER TABLE api_keys_new RENAME TO api_keys;

CREATE INDEX channel_keys_by_channel ON channel_keys (channel_id);

-- The copies above already advanced each table's counter in
-- sqlite_sequence to its current max(id). Ids of rows deleted before this
-- migration could not be recovered, so an id above today's maximum that
-- was used and deleted earlier may still be handed out once; from now on
-- none is reused.

PRAGMA foreign_key_check;

COMMIT;

PRAGMA foreign_keys = ON;

-- fastllm-migration: 0006_channel_groups.sql
-- Channel groups: which channels an API key may be routed to.
--
-- A group is a named set of channels. An API key either may use every
-- channel (`scope = 'all'`) or only channels in the groups it is bound to
-- (`scope = 'groups'`). The scope is explicit rather than "no groups means
-- all": a scoped API key whose groups are all deleted can use nothing, it
-- does not silently gain access to everything.
--
-- Design notes (compared with the reference gateways):
--
-- * Groups are rows, referenced by id through join tables with foreign
--   keys. new-api keeps a channel's groups as a comma-separated string and
--   has no groups table, so a misspelt group silently routes nowhere and a
--   rename breaks every reference.
-- * Many-to-many both ways: a channel can be in several groups and an API key
--   bound to several. sub2api allows one group per key.
-- * Groups carry no protocol, price or limit columns. sub2api's group row
--   grew to ~75 columns; pricing belongs to billing (roadmap section 4).
-- * The routing table is derived in memory when the snapshot is loaded,
--   never stored. new-api keeps a denormalised `abilities` table in sync by
--   hand and needs a repair command for when it drifts.
-- * Names cannot look like an id or a UUID, so a command-line argument
--   names exactly one group.

CREATE TABLE channel_groups (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    -- Global, immutable identity, like channels.uid.
    uid          TEXT    NOT NULL UNIQUE CHECK (length(uid) = 36),
    name         TEXT    NOT NULL UNIQUE CHECK (length(name) BETWEEN 1 AND 64),
    description  TEXT,
    created_at   INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE TABLE channel_group_members (
    group_id    INTEGER NOT NULL REFERENCES channel_groups(id) ON DELETE CASCADE,
    channel_id  INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    PRIMARY KEY (group_id, channel_id)
);
CREATE INDEX channel_group_members_by_channel ON channel_group_members (channel_id);

CREATE TABLE api_key_groups (
    api_key_id  INTEGER NOT NULL REFERENCES api_keys(id) ON DELETE CASCADE,
    group_id    INTEGER NOT NULL REFERENCES channel_groups(id) ON DELETE CASCADE,
    PRIMARY KEY (api_key_id, group_id)
);
CREATE INDEX api_key_groups_by_group ON api_key_groups (group_id);

-- Existing API keys keep using every channel.
ALTER TABLE api_keys ADD COLUMN scope TEXT NOT NULL DEFAULT 'all'
    CHECK (scope IN ('all', 'groups'));

-- fastllm-migration: 0007_request_logs.sql
-- One row per relay request, written in batches off the request path.
--
-- Design notes (compared with the reference gateways):
--
-- * Written asynchronously in batches inside one transaction. new-api
--   inserts one row per request on the hot path; sub2api and litellm batch
--   as here (crates/server/src/request_log.rs).
-- * No request or response bodies. litellm stores both, which makes the
--   table the largest in the database and puts user content in it. Tokens
--   and status are enough for usage, billing and debugging.
-- * References are by id without foreign keys: a request log must outlive
--   the channel or API key it names, and deleting an API key must not wait on
--   millions of rows. Names are kept alongside for reading old rows.
-- * Indexed for the questions asked of it: recent requests, and per API key,
--   channel or model over a time range. Aggregates come from GROUP BY over
--   these indexes; daily rollup tables can come later if that gets slow.

CREATE TABLE request_logs (
    id                INTEGER PRIMARY KEY,
    -- Unix milliseconds when the request arrived.
    created_at        INTEGER NOT NULL,
    -- API key id; NULL for FASTLLM_API_KEYS or an open relay.
    api_key_id        INTEGER,
    -- Serving channel; NULL when the request never reached an upstream.
    channel_id        INTEGER,
    channel_name      TEXT,
    -- Model as the client named it.
    model             TEXT    NOT NULL,
    protocol          TEXT    NOT NULL,
    -- Differs from `protocol` when the request was converted.
    upstream_protocol TEXT,
    status            INTEGER NOT NULL,
    -- 'complete', 'upstream_error', 'client_gone', or 'gateway_error' for
    -- requests the gateway answered itself.
    outcome           TEXT    NOT NULL,
    stream            INTEGER NOT NULL CHECK (stream IN (0, 1)),
    -- Upstream tries, the answering one included.
    attempts          INTEGER NOT NULL DEFAULT 0,
    hops              INTEGER NOT NULL DEFAULT 1,
    -- Milliseconds until the response headers, and until the end.
    first_byte_ms     INTEGER,
    duration_ms       INTEGER NOT NULL,
    input_tokens      INTEGER NOT NULL DEFAULT 0,
    cache_read_tokens INTEGER NOT NULL DEFAULT 0,
    cache_write_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens     INTEGER NOT NULL DEFAULT 0,
    reasoning_tokens  INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX request_logs_created ON request_logs (created_at);
CREATE INDEX request_logs_api_key ON request_logs (api_key_id, created_at);
CREATE INDEX request_logs_channel ON request_logs (channel_id, created_at);
CREATE INDEX request_logs_model ON request_logs (model, created_at);

-- fastllm-migration: 0008_audit_log.sql
-- Audit log of administrative actions: who changed what, when, from where,
-- and the object before and after.
--
-- Design notes (compared with the reference gateways):
--
-- * Before and after snapshots, like litellm's LiteLLM_AuditLog. new-api's
--   audit log records the request (route, status, IP) but not what
--   changed, so it cannot answer "what did this API key look like before".
-- * Snapshots are JSON written by the gateway and never contain secrets:
--   API keys and upstream keys appear only as hints (`sk-fastllm-…a1B2`).
-- * Failed logins are recorded too: they are the security events most
--   worth seeing.
-- * Append-only from the application's point of view. Retention is
--   separate from request logs (FASTLLM_AUDIT_RETENTION_DAYS, default a
--   year), since audit records answer questions long after the fact.
-- * Object ids carry no foreign keys: the record of a deletion must
--   outlive the deleted object.

CREATE TABLE audit_log (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    -- Unix milliseconds.
    created_at   INTEGER NOT NULL,
    -- 'admin_token' (Authorization: Bearer), 'session' (web UI login),
    -- 'cli' (the fastllm command), or 'anonymous' (failed login).
    actor        TEXT    NOT NULL CHECK (actor IN ('admin_token', 'session', 'cli', 'anonymous')),
    -- For 'session': a prefix of the login id, to tell browsers apart.
    actor_detail TEXT,
    -- Client address as the gateway saw it; NULL from the CLI.
    ip           TEXT,
    -- e.g. 'api_key.create', 'group.update', 'session.login_failed'.
    action       TEXT    NOT NULL,
    -- 'api_key', 'group', 'channel', 'session'.
    object_type  TEXT    NOT NULL,
    object_id    INTEGER,
    -- JSON snapshots; NULL before a create and after a delete.
    before       TEXT    CHECK (before IS NULL OR json_valid(before)),
    after        TEXT    CHECK (after IS NULL OR json_valid(after))
);

CREATE INDEX audit_log_created ON audit_log (created_at);
CREATE INDEX audit_log_object ON audit_log (object_type, object_id, created_at);

-- fastllm-migration: 0009_billing.sql
-- Billing: users with balances, model prices, and the cost of each request.
--
-- Money is an integer number of micro-USD (1 USD = 1 000 000). The
-- reference gateways store money as floating point and then round
-- everywhere; integers make every sum exact.
--
-- An API key may belong to a user. API keys without one (all API keys created
-- before this migration) are not billed: their usage is still recorded.

CREATE TABLE users (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    name           TEXT    NOT NULL UNIQUE CHECK (length(name) BETWEEN 1 AND 64),
    role           TEXT    NOT NULL DEFAULT 'user' CHECK (role IN ('admin', 'user')),
    enabled        INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    -- micro-USD. May go slightly negative: requests are settled after
    -- they finish, so concurrent ones can overdraw by their own cost.
    balance        INTEGER NOT NULL DEFAULT 0,
    -- Lifetime spend, micro-USD.
    spent          INTEGER NOT NULL DEFAULT 0,
    created_at     INTEGER NOT NULL DEFAULT (unixepoch())
);

ALTER TABLE api_keys ADD COLUMN user_id INTEGER REFERENCES users(id) ON DELETE SET NULL;
-- Optional cap on what this API key may spend, micro-USD; NULL is no cap.
ALTER TABLE api_keys ADD COLUMN spend_limit INTEGER CHECK (spend_limit IS NULL OR spend_limit >= 0);
ALTER TABLE api_keys ADD COLUMN spent INTEGER NOT NULL DEFAULT 0;
-- Most requests per minute; NULL is no limit.
ALTER TABLE api_keys ADD COLUMN rpm_limit INTEGER CHECK (rpm_limit IS NULL OR rpm_limit > 0);
CREATE INDEX api_keys_by_user ON api_keys (user_id);

-- Price per model, keyed by the name clients use. All prices are
-- micro-USD per million tokens, so 2.50 USD/M is 2 500 000.
CREATE TABLE model_prices (
    model             TEXT    PRIMARY KEY,
    input             INTEGER NOT NULL DEFAULT 0 CHECK (input >= 0),
    output            INTEGER NOT NULL DEFAULT 0 CHECK (output >= 0),
    -- NULL falls back to `input`.
    cache_read        INTEGER CHECK (cache_read IS NULL OR cache_read >= 0),
    cache_write       INTEGER CHECK (cache_write IS NULL OR cache_write >= 0),
    -- Flat price per request, micro-USD, added to the token cost.
    per_request       INTEGER NOT NULL DEFAULT 0 CHECK (per_request >= 0),
    updated_at        INTEGER NOT NULL DEFAULT (unixepoch())
);

-- Price multiplier per channel group, in parts per million (1 000 000 is
-- 1x). A request served by a channel in several groups uses the highest.
ALTER TABLE channel_groups ADD COLUMN price_ratio INTEGER NOT NULL DEFAULT 1000000
    CHECK (price_ratio >= 0);

ALTER TABLE request_logs ADD COLUMN user_id INTEGER;
-- micro-USD charged; NULL when the request was not billed.
ALTER TABLE request_logs ADD COLUMN cost INTEGER;
-- 1 when the upstream reported no usage and tokens were estimated.
ALTER TABLE request_logs ADD COLUMN usage_estimated INTEGER NOT NULL DEFAULT 0
    CHECK (usage_estimated IN (0, 1));
CREATE INDEX request_logs_user ON request_logs (user_id, created_at);

-- fastllm-migration: 0010_price_tiers.sql
-- Prices that depend on the request: long-context tiers and long cache
-- retention.
--
-- * Long cache writes. Anthropic's 1-hour cache and OpenAI's 12-hour
--   retention cost more to write than the default (5 minutes / 30
--   minutes). `cache_write_long` is that price. No model offers both, so
--   one column covers both.
-- * Long-context tiers. Gemini Pro above 200k input tokens, GPT-5.4 above
--   272k and others bill the whole request at higher prices. A tier
--   applies when the request's input (uncached + cache read + cache write)
--   is above `above_tokens`; the highest such tier wins and replaces every
--   token price of the base row.
--
-- Missing prices fall back within the same row, never to a cheaper row:
-- cache read and cache write to the row's input price, long cache write to
-- the row's cache write price.

ALTER TABLE model_prices ADD COLUMN cache_write_long INTEGER
    CHECK (cache_write_long IS NULL OR cache_write_long >= 0);

CREATE TABLE model_price_tiers (
    model            TEXT    NOT NULL REFERENCES model_prices(model) ON DELETE CASCADE,
    -- Strictly above: a request with exactly this many input tokens is
    -- still in the tier below.
    above_tokens     INTEGER NOT NULL CHECK (above_tokens > 0),
    input            INTEGER NOT NULL CHECK (input >= 0),
    output           INTEGER NOT NULL CHECK (output >= 0),
    cache_read       INTEGER CHECK (cache_read IS NULL OR cache_read >= 0),
    cache_write      INTEGER CHECK (cache_write IS NULL OR cache_write >= 0),
    cache_write_long INTEGER CHECK (cache_write_long IS NULL OR cache_write_long >= 0),
    PRIMARY KEY (model, above_tokens)
);

-- The part of `cache_write_tokens` written with long retention.
ALTER TABLE request_logs ADD COLUMN cache_write_long_tokens INTEGER NOT NULL DEFAULT 0;

-- fastllm-migration: 0011_service_tiers.sql
-- Prices per service tier: OpenAI's and Gemini's `flex`, `priority` and
-- `ultrafast`, and Anthropic's `speed: fast`.
--
-- * A non-standard tier is a full set of prices of its own, not a
--   multiplier: litellm's file lists each tier's prices separately, and
--   they are not one ratio of the standard ones (gpt-4o priority is 1.7x,
--   gpt-5 priority 2x).
-- * The standard prices stay in `model_prices` and `model_price_tiers`.
--   `model_service_tiers` holds the others; its long-context tiers are in
--   `model_price_tiers` under the same tier name, so one row shape serves
--   both.
-- * A request asking for a tier the model has no price for is refused,
--   never billed at the standard price.
-- * Anthropic's fast mode is a multiplier of every price
--   (`fast_ratio`, parts per million; litellm's
--   `provider_specific_entry.fast`). NULL: fast mode is not priced, and
--   fast requests are refused.

CREATE TABLE model_service_tiers (
    model            TEXT    NOT NULL REFERENCES model_prices(model) ON DELETE CASCADE,
    tier             TEXT    NOT NULL CHECK (tier IN ('flex', 'priority', 'ultrafast')),
    input            INTEGER NOT NULL CHECK (input >= 0),
    output           INTEGER NOT NULL CHECK (output >= 0),
    cache_read       INTEGER CHECK (cache_read IS NULL OR cache_read >= 0),
    cache_write      INTEGER CHECK (cache_write IS NULL OR cache_write >= 0),
    cache_write_long INTEGER CHECK (cache_write_long IS NULL OR cache_write_long >= 0),
    PRIMARY KEY (model, tier)
);

-- Long-context tiers gain the service tier they belong to ('' is
-- standard). The primary key changes, which SQLite can only do by
-- rebuilding the table.
CREATE TABLE model_price_tiers_new (
    model            TEXT    NOT NULL REFERENCES model_prices(model) ON DELETE CASCADE,
    service_tier     TEXT    NOT NULL DEFAULT ''
        CHECK (service_tier IN ('', 'flex', 'priority', 'ultrafast')),
    above_tokens     INTEGER NOT NULL CHECK (above_tokens > 0),
    input            INTEGER NOT NULL CHECK (input >= 0),
    output           INTEGER NOT NULL CHECK (output >= 0),
    cache_read       INTEGER CHECK (cache_read IS NULL OR cache_read >= 0),
    cache_write      INTEGER CHECK (cache_write IS NULL OR cache_write >= 0),
    cache_write_long INTEGER CHECK (cache_write_long IS NULL OR cache_write_long >= 0),
    PRIMARY KEY (model, service_tier, above_tokens)
);
INSERT INTO model_price_tiers_new
    (model, above_tokens, input, output, cache_read, cache_write, cache_write_long)
    SELECT model, above_tokens, input, output, cache_read, cache_write, cache_write_long
    FROM model_price_tiers;
DROP TABLE model_price_tiers;
ALTER TABLE model_price_tiers_new RENAME TO model_price_tiers;

ALTER TABLE model_prices ADD COLUMN fast_ratio INTEGER CHECK (fast_ratio IS NULL OR fast_ratio > 0);

-- The tier the request was billed at: 'standard', 'flex', 'priority',
-- 'ultrafast', or 'fast' for Anthropic's fast mode. NULL: not billed.
ALTER TABLE request_logs ADD COLUMN service_tier TEXT;

-- fastllm-migration: 0012_modality_and_search_prices.sql
-- Prices for audio tokens, reasoning tokens and web searches.
--
-- * Audio tokens: OpenAI's audio models and Gemini Flash price audio input
--   (and OpenAI audio output) above text. `input_audio`, `output_audio`
--   and `cache_read_audio` are per million tokens, on every row that has
--   token prices (standard, service tiers, long-context tiers). NULL is
--   the same row's text price, as litellm reads it.
-- * Reasoning tokens: some models (Alibaba's Qwen) price them above
--   visible output. NULL is the row's output price.
-- * Web search: micro-USD per search, on the model only (no tier or
--   context length changes it). `web_search_per_request`: Gemini 2.x
--   bills one grounded request however many queries it ran; Gemini 3 and
--   everyone else bill each search. A request that turns web search on
--   for a model with no search price is refused.
--
-- Image input tokens are not priced separately: every chat model in
-- litellm's file prices them as text.

ALTER TABLE model_prices ADD COLUMN input_audio INTEGER CHECK (input_audio IS NULL OR input_audio >= 0);
ALTER TABLE model_prices ADD COLUMN output_audio INTEGER CHECK (output_audio IS NULL OR output_audio >= 0);
ALTER TABLE model_prices ADD COLUMN cache_read_audio INTEGER CHECK (cache_read_audio IS NULL OR cache_read_audio >= 0);
ALTER TABLE model_prices ADD COLUMN reasoning INTEGER CHECK (reasoning IS NULL OR reasoning >= 0);
ALTER TABLE model_prices ADD COLUMN web_search INTEGER CHECK (web_search IS NULL OR web_search >= 0);
ALTER TABLE model_prices ADD COLUMN web_search_per_request INTEGER NOT NULL DEFAULT 0
    CHECK (web_search_per_request IN (0, 1));

ALTER TABLE model_service_tiers ADD COLUMN input_audio INTEGER CHECK (input_audio IS NULL OR input_audio >= 0);
ALTER TABLE model_service_tiers ADD COLUMN output_audio INTEGER CHECK (output_audio IS NULL OR output_audio >= 0);
ALTER TABLE model_service_tiers ADD COLUMN cache_read_audio INTEGER CHECK (cache_read_audio IS NULL OR cache_read_audio >= 0);
ALTER TABLE model_service_tiers ADD COLUMN reasoning INTEGER CHECK (reasoning IS NULL OR reasoning >= 0);

ALTER TABLE model_price_tiers ADD COLUMN input_audio INTEGER CHECK (input_audio IS NULL OR input_audio >= 0);
ALTER TABLE model_price_tiers ADD COLUMN output_audio INTEGER CHECK (output_audio IS NULL OR output_audio >= 0);
ALTER TABLE model_price_tiers ADD COLUMN cache_read_audio INTEGER CHECK (cache_read_audio IS NULL OR cache_read_audio >= 0);
ALTER TABLE model_price_tiers ADD COLUMN reasoning INTEGER CHECK (reasoning IS NULL OR reasoning >= 0);

ALTER TABLE request_logs ADD COLUMN audio_input_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE request_logs ADD COLUMN audio_output_tokens INTEGER NOT NULL DEFAULT 0;
ALTER TABLE request_logs ADD COLUMN web_searches INTEGER NOT NULL DEFAULT 0;

-- fastllm-migration: 0013_audit_source.sql
-- Where an audited action came from, and what it changed.
--
-- * `source` is the tool: 'web' (the console), 'cli' (the fastllm
--   command), 'api' (a script with the admin token), or 'unknown' (an
--   authenticated request that said nothing about itself, and rows
--   written before this column existed). It is separate from `actor`,
--   which says how the caller authenticated.
-- * `client` identifies the program and machine: the browser's or
--   script's User-Agent, or for the CLI the OS user and host
--   (`alice@build-01`). Free text, for people to read; never trusted.
-- * `changes` lists the fields an update changed, as JSON
--   `[{"field": "weight", "from": 1, "to": 3}, ...]`, computed when the
--   entry is written so the history can be read without diffing
--   snapshots. NULL for creates and deletes.

ALTER TABLE audit_log ADD COLUMN source TEXT NOT NULL DEFAULT 'unknown'
    CHECK (source IN ('web', 'cli', 'api', 'unknown'));
ALTER TABLE audit_log ADD COLUMN client TEXT;
ALTER TABLE audit_log ADD COLUMN changes TEXT
    CHECK (changes IS NULL OR json_valid(changes));

-- Rows from before: the CLI was the only writer without an IP; admin
-- token and session rows are left 'unknown', since either a browser or a
-- script could have sent them.
UPDATE audit_log SET source = 'cli' WHERE actor = 'cli';

-- fastllm-migration: 0014_api_keys_need_groups.sql
-- Every API key must be limited to at least one channel group.
--
-- An API key that could use every channel was the default: it could reach
-- any channel added later, including ones meant for other customers, and
-- it paid the base price everywhere. From now on an API key names the
-- groups it may use; creating or changing one to "all channels" is
-- refused (crates/store/src/api_keys.rs).
--
-- Existing all-channel API keys are disabled here, not converted: which
-- groups they should get is the operator's call. Each is left in the
-- audit log, so its history says why it stopped working. Re-enabling
-- one requires giving it groups first.

INSERT INTO audit_log (created_at, actor, source, client, action, object_type, object_id, before, after)
SELECT unixepoch() * 1000, 'cli', 'cli', 'migration 0014', 'api_key.disable', 'api_key', id,
       json_object('enabled', json(CASE WHEN enabled THEN 'true' ELSE 'false' END), 'groups', json('null')),
       json_object('enabled', json('false'), 'groups', json('null'))
FROM api_keys WHERE scope = 'all' AND enabled = 1;

UPDATE api_keys SET enabled = 0 WHERE scope = 'all';

-- fastllm-migration: 0015_account_quotas.sql
-- Accounts (the `users` table) and API keys get billing modes and quotas.
-- See docs/design/accounts.md.
--
-- The table keeps its name: `users` rows are accounts, the party that
-- pays. Renaming it would rebuild `api_keys` (SQLite cannot alter a
-- foreign key) for a name only code sees; the API and console say
-- "account".
--
-- * `billing`: 'prepaid' refuses requests once the balance is spent;
--   'postpaid' never checks the balance and is bounded only by quotas.
--   Existing accounts are prepaid, as they were.
-- * Quotas, at both levels: `quota` caps lifetime spend (API keys already
--   had `spend_limit` for this); `period_quota` caps spend per `period`
--   ('day', 'week' starting Monday, 'month'), calendar periods in the
--   gateway's time zone. `period_spent` counts the current period,
--   which began at `period_start` (Unix seconds); a charge that lands in
--   a later period starts the count again, so no reset job is needed.
-- * `alert_at`: percent of the period quota at which the console flags
--   the account. Never refuses a request.

ALTER TABLE users ADD COLUMN billing TEXT NOT NULL DEFAULT 'prepaid'
    CHECK (billing IN ('prepaid', 'postpaid'));
ALTER TABLE users ADD COLUMN quota INTEGER CHECK (quota IS NULL OR quota >= 0);
ALTER TABLE users ADD COLUMN period TEXT CHECK (period IS NULL OR period IN ('day', 'week', 'month'));
ALTER TABLE users ADD COLUMN period_quota INTEGER CHECK (period_quota IS NULL OR period_quota >= 0);
ALTER TABLE users ADD COLUMN period_spent INTEGER NOT NULL DEFAULT 0;
ALTER TABLE users ADD COLUMN period_start INTEGER NOT NULL DEFAULT 0;
ALTER TABLE users ADD COLUMN alert_at INTEGER NOT NULL DEFAULT 80
    CHECK (alert_at BETWEEN 1 AND 100);
ALTER TABLE users ADD COLUMN remark TEXT;

ALTER TABLE api_keys ADD COLUMN period TEXT CHECK (period IS NULL OR period IN ('day', 'week', 'month'));
ALTER TABLE api_keys ADD COLUMN period_quota INTEGER CHECK (period_quota IS NULL OR period_quota >= 0);
ALTER TABLE api_keys ADD COLUMN period_spent INTEGER NOT NULL DEFAULT 0;
ALTER TABLE api_keys ADD COLUMN period_start INTEGER NOT NULL DEFAULT 0;

-- fastllm-migration: 0016_members.sql
-- Members: the people who sign in. See docs/design/accounts.md §5–6.
--
-- A member belongs to one account. The platform's own operators belong to
-- the platform account, marked by `users.platform = 1`: one per database,
-- never billed, never deleted. Customer accounts' members come in phase 3;
-- the table already allows them.
--
-- * `username` is unique across the whole gateway, so a login form needs
--   nothing else. Case is kept but compared without it.
-- * `password_hash` is an argon2id PHC string; the password itself is
--   never stored.
-- * `role` depends on the account: platform members are 'owner',
--   'operator' or 'viewer'; customer members are 'owner', 'admin',
--   'member' or 'viewer'.
-- * Admin logins (`admin_logins.subject`) now name a member, so one login
--   cannot be refreshed as another. Existing logins were made with the
--   admin token and keep working until they expire.

ALTER TABLE users ADD COLUMN platform INTEGER NOT NULL DEFAULT 0 CHECK (platform IN (0, 1));
CREATE UNIQUE INDEX users_one_platform ON users (platform) WHERE platform = 1;

-- The platform account. Its name is reserved: a customer account cannot
-- take it, and the account is hidden from customer lists.
INSERT INTO users (name, role, billing, platform)
SELECT 'platform', 'admin', 'postpaid', 1
WHERE NOT EXISTS (SELECT 1 FROM users WHERE platform = 1)
  AND NOT EXISTS (SELECT 1 FROM users WHERE name = 'platform');
-- An existing account named `platform` becomes the platform account
-- instead of clashing with it.
UPDATE users SET platform = 1, billing = 'postpaid'
WHERE name = 'platform' AND NOT EXISTS (SELECT 1 FROM users WHERE platform = 1);

CREATE TABLE members (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id     INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    username       TEXT    NOT NULL CHECK (length(username) BETWEEN 2 AND 64),
    display_name   TEXT,
    password_hash  TEXT    NOT NULL,
    role           TEXT    NOT NULL CHECK (role IN ('owner', 'operator', 'viewer', 'admin', 'member')),
    enabled        INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    created_at     INTEGER NOT NULL DEFAULT (unixepoch()),
    last_login_at  INTEGER
);
CREATE UNIQUE INDEX members_username ON members (username COLLATE NOCASE);
CREATE INDEX members_by_account ON members (account_id);

-- Who did it, by member, for actions taken while signed in.
ALTER TABLE audit_log ADD COLUMN member_id INTEGER;
ALTER TABLE audit_log ADD COLUMN member_name TEXT;

-- fastllm-migration: 0017_account_members.sql
-- Customer accounts' members, their quotas, and the groups an account may
-- use. See docs/design/accounts.md §3–5.
--
-- * `account_groups`: the groups the platform lets an account's API keys
--   use. An API key billed to an account may only be bound to these; taking
--   a group away unbinds it from the account's API keys. Seeded from the
--   groups each account's API keys use today, so nothing stops working.
-- * Members get the same quota columns as accounts and API keys. A member's
--   spend is what the API keys they created spent.
-- * `api_keys.member_id`: the customer member who created the API key, and
--   whose quota it counts against. NULL for API keys the platform made.

CREATE TABLE account_groups (
    account_id  INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    group_id    INTEGER NOT NULL REFERENCES channel_groups(id) ON DELETE CASCADE,
    PRIMARY KEY (account_id, group_id)
);
CREATE INDEX account_groups_by_group ON account_groups (group_id);

INSERT OR IGNORE INTO account_groups (account_id, group_id)
SELECT DISTINCT t.user_id, g.group_id
FROM api_keys t JOIN api_key_groups g ON g.api_key_id = t.id
WHERE t.user_id IS NOT NULL;

ALTER TABLE members ADD COLUMN quota INTEGER CHECK (quota IS NULL OR quota >= 0);
ALTER TABLE members ADD COLUMN spent INTEGER NOT NULL DEFAULT 0;
ALTER TABLE members ADD COLUMN period TEXT CHECK (period IS NULL OR period IN ('day', 'week', 'month'));
ALTER TABLE members ADD COLUMN period_quota INTEGER CHECK (period_quota IS NULL OR period_quota >= 0);
ALTER TABLE members ADD COLUMN period_spent INTEGER NOT NULL DEFAULT 0;
ALTER TABLE members ADD COLUMN period_start INTEGER NOT NULL DEFAULT 0;

ALTER TABLE api_keys ADD COLUMN member_id INTEGER REFERENCES members(id) ON DELETE SET NULL;
CREATE INDEX api_keys_by_member ON api_keys (member_id);

-- fastllm-migration: 0018_teams.sql
-- Teams: groups of an account's members with a budget of their own. See
-- docs/design/accounts.md §10.
--
-- * A team belongs to one account. A member is in at most one team, or
--   in none; teams do not nest.
-- * A team's quota bounds what all its members' tokens spend together,
--   checked between the account's and the member's.
-- * `restrict_groups = 0`: the team's tokens may use every group its
--   account may. `1`: only the groups in `team_groups`, which must be
--   among the account's (taking a group from the account takes it from
--   its teams too).
-- * `members.team_admin`: the member manages their own team (its members,
--   their quotas and tokens) whatever their account role.

CREATE TABLE teams (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id       INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name             TEXT    NOT NULL CHECK (length(name) BETWEEN 1 AND 64),
    description      TEXT,
    quota            INTEGER CHECK (quota IS NULL OR quota >= 0),
    spent            INTEGER NOT NULL DEFAULT 0,
    period           TEXT CHECK (period IS NULL OR period IN ('day', 'week', 'month')),
    period_quota     INTEGER CHECK (period_quota IS NULL OR period_quota >= 0),
    period_spent     INTEGER NOT NULL DEFAULT 0,
    period_start     INTEGER NOT NULL DEFAULT 0,
    restrict_groups  INTEGER NOT NULL DEFAULT 0 CHECK (restrict_groups IN (0, 1)),
    created_at       INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE UNIQUE INDEX teams_name ON teams (account_id, name COLLATE NOCASE);

CREATE TABLE team_groups (
    team_id   INTEGER NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
    group_id  INTEGER NOT NULL REFERENCES channel_groups(id) ON DELETE CASCADE,
    PRIMARY KEY (team_id, group_id)
);

ALTER TABLE members ADD COLUMN team_id INTEGER REFERENCES teams(id) ON DELETE SET NULL;
ALTER TABLE members ADD COLUMN team_admin INTEGER NOT NULL DEFAULT 0 CHECK (team_admin IN (0, 1));
CREATE INDEX members_by_team ON members (team_id);

-- fastllm-migration: 0019_tags_and_spend.sql
-- Tags, and who spent what, for reports. See docs/design/accounts.md §11.
--
-- * Tags are `key: value` labels for sorting and reporting; they never
--   change quotas, access or routing. One value per key on an item.
--   Teams are tagged by their account's owners and admins (department,
--   cost centre); accounts by the platform (industry, sales owner).
-- * Request logs record the member and team that spent, as they were at
--   the time, so a month's report stays right after people move teams.
--   Rows from before this migration have neither.

CREATE TABLE team_tags (
    team_id  INTEGER NOT NULL REFERENCES teams(id) ON DELETE CASCADE,
    key      TEXT    NOT NULL CHECK (length(key) BETWEEN 1 AND 32),
    value    TEXT    NOT NULL CHECK (length(value) BETWEEN 1 AND 64),
    PRIMARY KEY (team_id, key)
);
CREATE INDEX team_tags_by_key ON team_tags (key, value);

CREATE TABLE account_tags (
    account_id  INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    key         TEXT    NOT NULL CHECK (length(key) BETWEEN 1 AND 32),
    value       TEXT    NOT NULL CHECK (length(value) BETWEEN 1 AND 64),
    PRIMARY KEY (account_id, key)
);
CREATE INDEX account_tags_by_key ON account_tags (key, value);

ALTER TABLE request_logs ADD COLUMN member_id INTEGER;
ALTER TABLE request_logs ADD COLUMN team_id INTEGER;
CREATE INDEX request_logs_member ON request_logs (member_id, created_at);
CREATE INDEX request_logs_team ON request_logs (team_id, created_at);

-- fastllm-migration: 0020_channel_tags.sql
-- Channel tags: `key: value` labels for sorting and filtering channels
-- (provider: Azure, region: us-west, billing: company card). Like team
-- and account tags (0019) they never change routing, which groups decide.

CREATE TABLE channel_tags (
    channel_id  INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    key         TEXT    NOT NULL CHECK (length(key) BETWEEN 1 AND 32),
    value       TEXT    NOT NULL CHECK (length(value) BETWEEN 1 AND 64),
    PRIMARY KEY (channel_id, key)
);
CREATE INDEX channel_tags_by_key ON channel_tags (key, value);

-- fastllm-migration: 0021_access_tokens.sql
-- Personal access tokens: a member's own credential for the admin API,
-- for scripts and the remote command line (`fastllm login`).
--
-- * Each belongs to one member and acts as them: a request may do what
--   both the member's role and the token's scopes allow, so disabling or
--   demoting the member narrows their tokens at once. Deleting the member
--   deletes their tokens.
-- * `scopes` is the token's list, e.g. `api_keys:write,logs:read`, parsed by
--   `fastllm_core::access::Scopes`.
-- * Only the SHA-256 of the token is kept, as for API keys; they carry
--   about 285 bits of randomness. `hint` keeps the last four characters.
--   The prefix (`fl-pat-`) differs from API keys' (`sk-fastllm-`), so
--   neither can be mistaken for the other, by people or by secret
--   scanners.

CREATE TABLE access_tokens (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    member_id     INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    name          TEXT    NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    token_hash    BLOB    NOT NULL UNIQUE,
    hint          TEXT    NOT NULL,
    scopes        TEXT    NOT NULL,
    -- Unix seconds; NULL never expires.
    expires_at    INTEGER,
    created_at    INTEGER NOT NULL DEFAULT (unixepoch()),
    last_used_at  INTEGER
);
CREATE INDEX access_tokens_by_member ON access_tokens (member_id);

-- The audit log names actions taken with an access token
-- (`actor = 'access_token'`, its name in `actor_detail`). SQLite cannot
-- change a CHECK constraint, so the table is rebuilt with the same
-- columns and rows.
CREATE TABLE audit_log_new (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    created_at   INTEGER NOT NULL,
    actor        TEXT    NOT NULL
        CHECK (actor IN ('admin_token', 'session', 'access_token', 'cli', 'anonymous')),
    actor_detail TEXT,
    ip           TEXT,
    action       TEXT    NOT NULL,
    object_type  TEXT    NOT NULL,
    object_id    INTEGER,
    before       TEXT    CHECK (before IS NULL OR json_valid(before)),
    after        TEXT    CHECK (after IS NULL OR json_valid(after)),
    source       TEXT    NOT NULL DEFAULT 'unknown'
        CHECK (source IN ('web', 'cli', 'api', 'unknown')),
    client       TEXT,
    changes      TEXT    CHECK (changes IS NULL OR json_valid(changes)),
    member_id    INTEGER,
    member_name  TEXT
);
INSERT INTO audit_log_new
    (id, created_at, actor, actor_detail, ip, action, object_type, object_id, before, after,
     source, client, changes, member_id, member_name)
SELECT id, created_at, actor, actor_detail, ip, action, object_type, object_id, before, after,
       source, client, changes, member_id, member_name
FROM audit_log;
DROP TABLE audit_log;
ALTER TABLE audit_log_new RENAME TO audit_log;
CREATE INDEX audit_log_created ON audit_log (created_at);
CREATE INDEX audit_log_object ON audit_log (object_type, object_id, created_at);

-- fastllm-migration: 0022_gateway_overhead.sql
-- The gateway's own time on a request, in microseconds: from arrival to
-- the last upstream send, less the time spent waiting on earlier
-- attempts and between them. Parsing, authentication, the billing check,
-- routing and encoding are in it; the upstream is not. NULL for requests
-- that never reached an upstream, and for rows written before this.

ALTER TABLE request_logs ADD COLUMN overhead_us INTEGER;

-- fastllm-migration: 0023_settlements.sql
-- Charge batches already applied, by id, so a batch resent after a lost
-- answer (the commit went through, the gateway did not hear) is skipped
-- rather than charged twice. Rows older than a week are pruned as
-- batches are applied: a resend comes seconds later, not days.

CREATE TABLE settlements (
    id         TEXT PRIMARY KEY,
    applied_at INTEGER NOT NULL
) STRICT;

-- fastllm-migration: 0024_rate_limits.sql
-- Per-minute limits. An API key's bound that API key; an account's bound
-- all of its API keys together, so making more API keys does not raise them.
-- NULL: no limit. Tokens are input plus output, cache reads excluded.
ALTER TABLE api_keys ADD COLUMN tpm_limit INTEGER CHECK (tpm_limit IS NULL OR tpm_limit > 0);
ALTER TABLE users ADD COLUMN rpm_limit INTEGER CHECK (rpm_limit IS NULL OR rpm_limit > 0);
ALTER TABLE users ADD COLUMN tpm_limit INTEGER CHECK (tpm_limit IS NULL OR tpm_limit > 0);

-- fastllm-migration: 0025_identities.sql
-- Identities, personal and team accounts. See docs/design/identity.md.
--
-- * `identities`: who signs in (username, password). One person, one
--   identity, however many accounts they belong to.
-- * `members` becomes the membership: an identity's role, quota and
--   state in one account. An identity has at most one membership per
--   account. `api_keys.member_id` and `access_tokens.member_id` keep
--   naming a membership, so an API key is always tied to one account.
-- * `users.kind`: `personal` (its owner alone) or `team` (members by
--   invitation). The platform account keeps `platform = 1`.
-- * `invites`: a link a team's owner or admin hands to someone to join.
--   Only the SHA-256 of its code is kept.
-- * Teams inside accounts are gone: their tables, `team_tags`, and
--   `request_logs.team_id`.
--
-- Development stage: members, their API keys and personal access tokens are
-- not carried over. Accounts, balances and API keys are kept.

DROP TABLE IF EXISTS team_tags;
DROP TABLE IF EXISTS team_groups;
DROP INDEX IF EXISTS request_logs_team;
ALTER TABLE request_logs DROP COLUMN team_id;

ALTER TABLE users ADD COLUMN kind TEXT NOT NULL DEFAULT 'personal'
    CHECK (kind IN ('personal', 'team'));

CREATE TABLE identities (
    id             INTEGER PRIMARY KEY AUTOINCREMENT,
    username       TEXT    NOT NULL CHECK (length(username) BETWEEN 2 AND 64),
    display_name   TEXT,
    password_hash  TEXT    NOT NULL,
    enabled        INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    created_at     INTEGER NOT NULL DEFAULT (unixepoch()),
    last_login_at  INTEGER
);
CREATE UNIQUE INDEX identities_username ON identities (username COLLATE NOCASE);

-- Dropping `members` sets `api_keys.member_id` to NULL through its
-- foreign key; the new table keeps the name, so the reference holds.
DROP TABLE access_tokens;
DROP TABLE members;
DROP TABLE teams;

CREATE TABLE members (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    identity_id   INTEGER NOT NULL REFERENCES identities(id) ON DELETE CASCADE,
    account_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    role          TEXT    NOT NULL CHECK (role IN ('owner', 'operator', 'viewer', 'admin', 'member')),
    enabled       INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    quota         INTEGER CHECK (quota IS NULL OR quota >= 0),
    spent         INTEGER NOT NULL DEFAULT 0,
    period        TEXT CHECK (period IS NULL OR period IN ('day', 'week', 'month')),
    period_quota  INTEGER CHECK (period_quota IS NULL OR period_quota >= 0),
    period_spent  INTEGER NOT NULL DEFAULT 0,
    period_start  INTEGER NOT NULL DEFAULT 0,
    created_at    INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE UNIQUE INDEX members_one_per_account ON members (identity_id, account_id);
CREATE INDEX members_by_account ON members (account_id);

CREATE TABLE access_tokens (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    member_id     INTEGER NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    name          TEXT    NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    token_hash    BLOB    NOT NULL UNIQUE,
    hint          TEXT    NOT NULL,
    scopes        TEXT    NOT NULL,
    expires_at    INTEGER,
    created_at    INTEGER NOT NULL DEFAULT (unixepoch()),
    last_used_at  INTEGER
);
CREATE INDEX access_tokens_by_member ON access_tokens (member_id);

CREATE TABLE invites (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id  INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    code_hash   BLOB    NOT NULL UNIQUE,
    role        TEXT    NOT NULL CHECK (role IN ('owner', 'admin', 'member', 'viewer')),
    -- The membership that sent it; NULL when the platform did.
    invited_by  INTEGER REFERENCES members(id) ON DELETE SET NULL,
    quota         INTEGER CHECK (quota IS NULL OR quota >= 0),
    period        TEXT CHECK (period IS NULL OR period IN ('day', 'week', 'month')),
    period_quota  INTEGER CHECK (period_quota IS NULL OR period_quota >= 0),
    created_at  INTEGER NOT NULL DEFAULT (unixepoch()),
    expires_at  INTEGER NOT NULL,
    -- Set once accepted, with who took it.
    used_at     INTEGER,
    used_by     INTEGER REFERENCES identities(id) ON DELETE SET NULL
);
CREATE INDEX invites_by_account ON invites (account_id);

-- Logins named members; every console session starts over.
DELETE FROM admin_logins;

-- fastllm-migration: 0026_member_limit.sql
-- Most members an account may have; NULL: no limit. Set by the platform.
-- Checked when someone is added or accepts an invitation; lowering it
-- below the current count removes nobody, it only stops new members.
-- Pending invitations do not hold seats.
ALTER TABLE users ADD COLUMN member_limit INTEGER CHECK (member_limit IS NULL OR member_limit > 0);

-- fastllm-migration: 0027_request_ids.sql
-- A request id per relayed request: the client's `x-request-id` when it
-- sent a usable one, else one the gateway made (UUIDv7). Returned to the
-- client as `x-fastllm-request-id` and sent upstream as `x-request-id`,
-- so one id finds the request in the gateway's log, the upstream's, and
-- the client's. NULL for rows written before.
ALTER TABLE request_logs ADD COLUMN request_id TEXT;
CREATE INDEX request_logs_request_id ON request_logs (request_id) WHERE request_id IS NOT NULL;

-- fastllm-migration: 0028_no_all_channel_api_keys.sql
-- No API key may use every channel any more, and none is left that does.
--
-- Migration 0014 disabled the all-channel API keys it found, but API keys
-- written later (by an older build, a script, a restored backup) could
-- still carry `scope = 'all'`, enabled: the relay let them reach every
-- channel, including ones meant for other customers. Here each one is
-- given groups instead, as its account allows:
--
-- * An API key of the platform account (or without one) gets every group:
--   what it could reach before, now named.
-- * A customer's API key gets the groups its account may use.
-- * A customer's API key whose account may use no group is disabled, with
--   no groups: it can be enabled once the account is allowed some.
--
-- Each change is in the audit log. Then a trigger refuses any write that
-- would make an API key `all` again, so the scope is gone for good; the
-- column keeps its CHECK so old rows read the same.

CREATE TEMP TABLE legacy_api_keys AS
SELECT t.id, t.enabled AS was_enabled, t.user_id,
       COALESCE(u.platform, 1) AS platform
FROM api_keys t LEFT JOIN users u ON u.id = t.user_id
WHERE t.scope = 'all';

INSERT OR IGNORE INTO api_key_groups (api_key_id, group_id)
SELECT l.id, g.id FROM legacy_api_keys l, channel_groups g WHERE l.platform = 1;

INSERT OR IGNORE INTO api_key_groups (api_key_id, group_id)
SELECT l.id, ag.group_id FROM legacy_api_keys l
JOIN account_groups ag ON ag.account_id = l.user_id
WHERE l.platform = 0;

UPDATE api_keys SET scope = 'groups' WHERE id IN (SELECT id FROM legacy_api_keys);

-- Nothing to route to: off until the account is allowed a group.
UPDATE api_keys SET enabled = 0
WHERE id IN (SELECT id FROM legacy_api_keys)
  AND NOT EXISTS (SELECT 1 FROM api_key_groups g WHERE g.api_key_id = api_keys.id);

INSERT INTO audit_log (created_at, actor, source, client, action, object_type, object_id, before, after)
SELECT unixepoch() * 1000, 'cli', 'cli', 'migration 0028', 'api_key.update', 'api_key', l.id,
       json_object('enabled', json(CASE WHEN l.was_enabled THEN 'true' ELSE 'false' END),
                   'groups', json('null')),
       json_object('enabled', json(CASE WHEN t.enabled THEN 'true' ELSE 'false' END),
                   'groups', (SELECT json_group_array(g.group_id) FROM
                                (SELECT group_id FROM api_key_groups
                                 WHERE api_key_id = l.id ORDER BY group_id) g))
FROM legacy_api_keys l JOIN api_keys t ON t.id = l.id;

DROP TABLE legacy_api_keys;

CREATE TRIGGER api_keys_no_all_insert BEFORE INSERT ON api_keys
WHEN NEW.scope = 'all'
BEGIN
    SELECT RAISE(ABORT, 'an API key must be limited to groups');
END;

CREATE TRIGGER api_keys_no_all_update BEFORE UPDATE OF scope ON api_keys
WHEN NEW.scope = 'all'
BEGIN
    SELECT RAISE(ABORT, 'an API key must be limited to groups');
END;

-- fastllm-migration: 0029_api_key_hints.sql
-- API key hints read like vendors' keys: the prefix, the first three and the
-- last four random characters, `sk-fastllm-cEK...xAAA`. API keys made
-- before kept only the last four (`sk-fastllm-…a1B2`, or bare `a1B2` from
-- early test data); the first three are not stored anywhere, so those
-- become `sk-fastllm-...a1B2`: the same shape, without the head.

UPDATE api_keys
SET hint = 'sk-fastllm-...' || substr(hint, -4)
WHERE hint NOT LIKE '%...%';

UPDATE access_tokens
SET hint = 'fl-pat-...' || substr(hint, -4)
WHERE hint NOT LIKE '%...%';

-- fastllm-migration: 0030_api_key_secrets.sql
-- An API key's secret, kept so the console can copy it again: sealed with
-- AES-256-GCM under a key derived from the master key (purpose
-- `api-token-secrets`, kept from before API tokens were called API keys,
-- so stored secrets still open), the API key id as associated data, like
-- channel keys. The hash stays the lookup; this column is never read by the
-- relay. NULL for API keys made before, whose secret was never stored:
-- those can only be replaced.
ALTER TABLE api_keys ADD COLUMN secret BLOB;

-- fastllm-migration: 0031_admin_accounts.sql
-- Every API key is billed to an account, the platform's admins'
-- included: nobody's requests go unbilled.
--
-- * `users.admin_id`: the platform admin (identity) an account belongs
--   to. Each admin has one, a personal postpaid account named after
--   them, which their API keys are billed to unless they pick another.
--   Nobody signs in to it; the platform manages it like any account
--   (billing, balance, quotas), and it may use every group.
-- * API keys billed to nobody, or to the platform account, are deleted:
--   they were made while developing, and nothing is kept for them.
-- * Triggers refuse any API key without an account from now on.

ALTER TABLE users ADD COLUMN admin_id INTEGER REFERENCES identities(id) ON DELETE SET NULL;
CREATE UNIQUE INDEX users_one_per_admin ON users (admin_id) WHERE admin_id IS NOT NULL;

INSERT INTO users (name, role, billing, kind, admin_id)
SELECT CASE WHEN EXISTS (SELECT 1 FROM users u WHERE u.name = i.username)
            THEN substr('admin-' || i.username, 1, 64)
            ELSE i.username END,
       'user', 'postpaid', 'personal', i.id
FROM identities i
WHERE EXISTS (SELECT 1 FROM members m JOIN users p ON p.id = m.account_id
              WHERE m.identity_id = i.id AND p.platform = 1);

CREATE TEMP TABLE unbilled_api_keys AS
SELECT id FROM api_keys
WHERE user_id IS NULL OR user_id IN (SELECT id FROM users WHERE platform = 1);
DELETE FROM api_key_groups WHERE api_key_id IN (SELECT id FROM unbilled_api_keys);
DELETE FROM api_keys WHERE id IN (SELECT id FROM unbilled_api_keys);
DROP TABLE unbilled_api_keys;

CREATE TRIGGER api_keys_billed_insert BEFORE INSERT ON api_keys
WHEN NEW.user_id IS NULL
  OR EXISTS (SELECT 1 FROM users WHERE id = NEW.user_id AND platform = 1)
BEGIN
    SELECT RAISE(ABORT, 'an API key must be billed to an account');
END;

CREATE TRIGGER api_keys_billed_update BEFORE UPDATE OF user_id ON api_keys
WHEN NEW.user_id IS NULL
  OR EXISTS (SELECT 1 FROM users WHERE id = NEW.user_id AND platform = 1)
BEGIN
    SELECT RAISE(ABORT, 'an API key must be billed to an account');
END;

-- fastllm-migration: 0032_hourly_usage.sql
-- Usage per hour, model and account, kept after the request logs it sums
-- are pruned (FASTLLM_LOG_RETENTION_DAYS, 30 by default), so the overview
-- can show a year of activity.
--
-- * `hour` is Unix seconds at the start of the UTC hour the requests
--   arrived in. Hours, not days: the overview groups them into days in
--   FASTLLM_TIMEZONE, which may change, and a day's sum cannot be split
--   again. A year is at most 8 784 hours per model and account.
-- * One row per (hour, model, account); `user_id` 0 for requests billed
--   to no account (refused before one was known), so the key has no
--   NULL.
-- * Written with each batch of request logs, in the same transaction
--   (`RequestLogs::insert`), so the two never disagree.
-- * Filled from the request logs still kept, so a gateway that already
--   has some shows them at once.

CREATE TABLE hourly_usage (
    hour           INTEGER NOT NULL,
    model          TEXT    NOT NULL,
    user_id        INTEGER NOT NULL DEFAULT 0,
    requests       INTEGER NOT NULL DEFAULT 0,
    failed         INTEGER NOT NULL DEFAULT 0,
    input_tokens   INTEGER NOT NULL DEFAULT 0,
    output_tokens  INTEGER NOT NULL DEFAULT 0,
    -- Cache reads and writes and reasoning, which the input and output
    -- counts leave out.
    other_tokens   INTEGER NOT NULL DEFAULT 0,
    -- micro-USD.
    cost           INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (hour, model, user_id)
) WITHOUT ROWID;

CREATE INDEX hourly_usage_by_user ON hourly_usage (user_id, hour);

INSERT INTO hourly_usage
    (hour, model, user_id, requests, failed, input_tokens, output_tokens, other_tokens, cost)
SELECT created_at / 3600000 * 3600, model, coalesce(user_id, 0),
       count(*),
       sum(status >= 400 OR outcome <> 'complete'),
       sum(input_tokens), sum(output_tokens),
       sum(cache_read_tokens + cache_write_tokens + reasoning_tokens),
       sum(coalesce(cost, 0))
FROM request_logs
GROUP BY 1, 2, 3;

-- fastllm-migration: 0033_settings.sql
-- Settings of the platform, of each customer account, and of each
-- person (docs/design/settings.md). What each setting is, its type and
-- default live in `fastllm_core::settings`; here only the values that
-- differ from the default are stored, one row per setting, as JSON.
--
-- * A missing row means the default; resetting a setting deletes its row.
-- * An account's or person's settings go with them (ON DELETE CASCADE).
-- * Adding a setting needs no change here: it is registered in code.
--
-- The platform settings that were environment variables (FASTLLM_SIGNUP,
-- FASTLLM_BUILTIN_PRICES, FASTLLM_LOG_RETENTION_DAYS,
-- FASTLLM_AUDIT_RETENTION_DAYS, FASTLLM_TIMEZONE, FASTLLM_BILLING_*) are
-- read from `platform_settings` now; the variables are gone.

CREATE TABLE platform_settings (
    key         TEXT    PRIMARY KEY,
    value       TEXT    NOT NULL,
    -- Unix seconds.
    updated_at  INTEGER NOT NULL
);

CREATE TABLE account_settings (
    account_id  INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    key         TEXT    NOT NULL,
    value       TEXT    NOT NULL,
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (account_id, key)
);

CREATE TABLE identity_settings (
    identity_id INTEGER NOT NULL REFERENCES identities(id) ON DELETE CASCADE,
    key         TEXT    NOT NULL,
    value       TEXT    NOT NULL,
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (identity_id, key)
);

-- fastllm-migration: 0034_login_devices.sql
-- Where each console login was last used from, so a person can see their
-- signed-in devices and end the ones they do not recognise
-- (`GET /api/admin/me/sessions`). Both are updated on every refresh;
-- older logins have neither.

ALTER TABLE admin_logins ADD COLUMN ip TEXT;
ALTER TABLE admin_logins ADD COLUMN user_agent TEXT;

-- A person's logins are listed and ended together.
CREATE INDEX admin_logins_subject ON admin_logins (subject);

-- fastllm-migration: 0035_group_order.sql
-- The order channels are tried in belongs to each group, not to the
-- channel: the same channel can be primary in one group and a fallback in
-- another. An API key is always bound to groups (0028), so a channel's
-- place only means something within them.
--
-- * `priority`: higher is tried first; equal priorities form one level.
-- * `weight`: share of a level's traffic while its channels are equally
--   loaded.
--
-- Each membership starts with the channel's old priority and weight, so
-- routing is unchanged by this migration. A key bound to several groups
-- sees a channel at its best place among them (see
-- fastllm_core::routing).

ALTER TABLE channel_group_members ADD COLUMN priority INTEGER NOT NULL DEFAULT 0;
ALTER TABLE channel_group_members ADD COLUMN weight INTEGER NOT NULL DEFAULT 1
    CHECK (weight >= 0);

UPDATE channel_group_members
SET priority = (SELECT priority FROM channels WHERE id = channel_id),
    weight   = (SELECT weight   FROM channels WHERE id = channel_id);

ALTER TABLE channels DROP COLUMN priority;
ALTER TABLE channels DROP COLUMN weight;

-- fastllm-migration: 0036_orphan_accounts.sql
-- No account without someone who signs in to it.
--
-- A platform admin's own account (`users.admin_id`, migration 0031) lost
-- its admin when the admin's login was deleted (`ON DELETE SET NULL`):
-- an account with no member and no admin, which nobody could sign in to
-- or manage from the portal. Creating an admin of the same name again
-- then made another (`admin-<name>-2`, `-3`, ...).
--
-- * Those accounts go, where nothing depends on them: no API key, no
--   money in or out. One that has any stays, for its API keys and
--   ledger, and is managed by the platform like any account.
-- * From now on, deleting a login takes its admin account along, on the
--   same terms (the trigger below; `Members::delete` does the same when
--   an admin is removed).

DELETE FROM users
WHERE platform = 0
  AND admin_id IS NULL
  AND NOT EXISTS (SELECT 1 FROM members m WHERE m.account_id = users.id)
  AND NOT EXISTS (SELECT 1 FROM api_keys k WHERE k.user_id = users.id)
  AND balance = 0
  AND spent = 0;

CREATE TRIGGER identities_take_admin_account BEFORE DELETE ON identities
BEGIN
    DELETE FROM users
    WHERE admin_id = OLD.id
      AND platform = 0
      AND NOT EXISTS (SELECT 1 FROM api_keys k WHERE k.user_id = users.id)
      AND balance = 0
      AND spent = 0;
END;

-- fastllm-migration: 0037_model_order.sql
-- A group's order may be set for one model on its own.
--
-- The group's order (channel_group_members.priority and weight, 0035) is
-- the default for every model its channels serve. A model given its own
-- order has a full one here: every channel of the group serving it, each
-- at its place for that model. Nothing mixes: a model with rows here
-- uses only these, so no channel sits half at the default and half at an
-- override.
--
-- * A channel that joins the group, or starts serving the model, after
--   the model's order was set has no row: it is placed after every
--   channel that has one (its own last level), until someone orders it.
--   It never takes a share of the model's traffic unnoticed.
-- * Leaving the group removes the channel's rows (the trigger below);
--   deleting the group or the channel removes them by cascade.

CREATE TABLE group_model_order (
    group_id    INTEGER NOT NULL REFERENCES channel_groups(id) ON DELETE CASCADE,
    model       TEXT    NOT NULL CHECK (length(model) BETWEEN 1 AND 255),
    channel_id  INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
    priority    INTEGER NOT NULL DEFAULT 0,
    weight      INTEGER NOT NULL DEFAULT 1 CHECK (weight >= 0),
    PRIMARY KEY (group_id, model, channel_id)
);
CREATE INDEX group_model_order_by_channel ON group_model_order (channel_id);

CREATE TRIGGER group_model_order_leaves_with_member
AFTER DELETE ON channel_group_members
BEGIN
    DELETE FROM group_model_order
    WHERE group_id = OLD.group_id AND channel_id = OLD.channel_id;
END;

-- fastllm-migration: 0038_weight_tiers.sql
-- Weights read as tiers in the console: standby 0, light 1, standard 2,
-- main 4. The default was 1, which would now read as light; every weight
-- is doubled, so the old default becomes standard and every level splits
-- its traffic exactly as before (only ratios within a level count).
UPDATE channel_group_members SET weight = weight * 2;
UPDATE group_model_order SET weight = weight * 2;

-- fastllm-migration: 0039_short_ids.sql
-- Short public ids for channels, groups and API keys: a prefix naming the
-- kind and ten random hex digits, `ch_3fa9c01b2e`, `grp_…`, `key_…`. The
-- console's links use them, so an address says what it points at and
-- gives away neither how many there are nor which came first. The integer
-- `id` stays what every table joins on and what keys are sealed with.
--
-- Each row gets one here, and a trigger gives every new row one, so no
-- code that inserts rows has to. Forty random bits make a clash rare; the
-- unique index refuses one (the insert fails and can be retried).

ALTER TABLE channels ADD COLUMN sid TEXT;
UPDATE channels SET sid = 'ch_' || lower(hex(randomblob(5)));
CREATE UNIQUE INDEX channels_sid ON channels (sid);
CREATE TRIGGER channels_sid AFTER INSERT ON channels WHEN NEW.sid IS NULL
BEGIN
    UPDATE channels SET sid = 'ch_' || lower(hex(randomblob(5))) WHERE id = NEW.id;
END;

ALTER TABLE channel_groups ADD COLUMN sid TEXT;
UPDATE channel_groups SET sid = 'grp_' || lower(hex(randomblob(5)));
CREATE UNIQUE INDEX channel_groups_sid ON channel_groups (sid);
CREATE TRIGGER channel_groups_sid AFTER INSERT ON channel_groups WHEN NEW.sid IS NULL
BEGIN
    UPDATE channel_groups SET sid = 'grp_' || lower(hex(randomblob(5))) WHERE id = NEW.id;
END;

ALTER TABLE api_keys ADD COLUMN sid TEXT;
UPDATE api_keys SET sid = 'key_' || lower(hex(randomblob(5)));
CREATE UNIQUE INDEX api_keys_sid ON api_keys (sid);
CREATE TRIGGER api_keys_sid AFTER INSERT ON api_keys WHEN NEW.sid IS NULL
BEGIN
    UPDATE api_keys SET sid = 'key_' || lower(hex(randomblob(5))) WHERE id = NEW.id;
END;

-- fastllm-migration: 0040_request_origin.sql
-- Who sent a request: a client through the relay ('client'), an admin
-- testing a channel's model from the console ('test'), or the gateway
-- itself checking a key whose cooldown ended ('probe'). Tests and probes
-- are real upstream requests that spend tokens, so they are logged like
-- any other, and told apart by this column. Rows from before are all
-- client requests.
ALTER TABLE request_logs ADD COLUMN origin TEXT NOT NULL DEFAULT 'client'
    CHECK (origin IN ('client', 'test', 'probe'));

-- fastllm-migration: 0041_group_disabled_models.sql
-- Models a group withholds: its channels still serve them, and other
-- groups' API keys still reach them, but an API key reaching a channel
-- only through this group is refused them, as if the group did not
-- give them. An admin turns a model off for a group and back on,
-- without touching the channels.
--
-- * Kept by name, not by channel: a channel that joins the group later,
--   or starts serving the model, does not bring it back.
-- * A model no channel of the group serves any more stays listed, so it
--   is still off if it comes back.

CREATE TABLE group_disabled_models (
    group_id  INTEGER NOT NULL REFERENCES channel_groups(id) ON DELETE CASCADE,
    model     TEXT    NOT NULL CHECK (length(model) BETWEEN 1 AND 255),
    PRIMARY KEY (group_id, model)
) WITHOUT ROWID;

-- fastllm-migration: 0042_every_request_billed.sql
-- Every request is billed to an account: the fixed keys from
-- FASTLLM_API_KEYS and the open relay are gone, and an admin's channel
-- tests are billed to the admin's own account. The only request logged
-- without one is the gateway's own probe of a cooled-down key, which no
-- one asked for, and a request refused before any API key was known
-- (wrong or missing credentials).
--
-- Request logs that went to no account and were neither are deleted:
-- requests from before migration 0031 made with API keys billed to no
-- one, through FASTLLM_API_KEYS, through the open relay, and tests from
-- before tests were billed. They were made while developing; their hours
-- in `hourly_usage` (account 0) are dropped with them, and those of the
-- requests kept are added back.

DELETE FROM request_logs
WHERE user_id IS NULL AND origin <> 'probe' AND NOT (origin = 'client' AND status = 401);

DELETE FROM hourly_usage WHERE user_id = 0;

INSERT INTO hourly_usage
    (hour, model, user_id, requests, failed, input_tokens, output_tokens, other_tokens, cost)
SELECT created_at / 3600000 * 3600, model, 0,
       count(*),
       sum(status >= 400 OR outcome <> 'complete'),
       sum(input_tokens), sum(output_tokens),
       sum(cache_read_tokens + cache_write_tokens + reasoning_tokens),
       sum(coalesce(cost, 0))
FROM request_logs
WHERE user_id IS NULL
GROUP BY 1, 2;

-- fastllm-migration: 0043_group_visibility.sql
-- Public and private groups. A public group is open to every customer
-- account: its members may bind their API keys to it without the
-- platform assigning it. A private group is only for the accounts
-- assigned it in `account_groups`, team or personal.
--
-- * Every group so far was private in effect (only accounts assigned it
--   could use it), so existing groups stay private and nothing changes.
-- * `account_groups` keeps its rows while a group is public; they apply
--   again if it turns private.
-- * Turning a group private unbinds it from the API keys of accounts not
--   assigned it, as taking a group from an account does.

ALTER TABLE channel_groups ADD COLUMN visibility TEXT NOT NULL DEFAULT 'private'
    CHECK (visibility IN ('public', 'private'));

-- fastllm-migration: 0044_account_group_ratio.sql
-- A group's price ratio for one account: a group assigned to several
-- teams or people can charge each its own. NULL, as for every row so far,
-- uses the group's own ratio. In parts per million, like
-- `channel_groups.price_ratio`.
--
-- * The ratio belongs to the assignment, so it goes when the account is
--   taken off the group, and is kept while the group is public (it
--   applies to that account there too).
-- * Billing is otherwise unchanged: an API key bound to several groups
--   serving a request pays the lowest of their ratios, each read for the
--   API key's account.

ALTER TABLE account_groups ADD COLUMN price_ratio INTEGER
    CHECK (price_ratio IS NULL OR price_ratio >= 0);

-- fastllm-migration: 0045_upstreams.sql
-- Channels are now upstreams, and channel groups just groups: the names
-- the console, the API and the command line use. Nothing about how they
-- work changes; only names do.
--
-- * Tables, columns, indexes and triggers are renamed. SQLite rewrites
--   the foreign keys and triggers that point at a renamed table or
--   column, so every reference follows.
-- * Short ids move from `ch_` to `up_`, keeping their digits, so an
--   address `/channels/ch_3fa9c01b2e` is now `/upstreams/up_3fa9c01b2e`.
-- * The audit log is rewritten to match: `channel.*` actions become
--   `upstream.*`, object type `channel` becomes `upstream`, and the
--   `channels` field of group snapshots and change lists becomes
--   `upstreams`, so old entries read like new ones.

ALTER TABLE channels RENAME TO upstreams;
ALTER TABLE channel_keys RENAME TO upstream_keys;
ALTER TABLE channel_models RENAME TO upstream_models;
ALTER TABLE channel_tags RENAME TO upstream_tags;
ALTER TABLE channel_groups RENAME TO groups;
ALTER TABLE channel_group_members RENAME TO group_members;

ALTER TABLE upstream_keys RENAME COLUMN channel_id TO upstream_id;
ALTER TABLE upstream_models RENAME COLUMN channel_id TO upstream_id;
ALTER TABLE upstream_tags RENAME COLUMN channel_id TO upstream_id;
ALTER TABLE group_members RENAME COLUMN channel_id TO upstream_id;
ALTER TABLE group_model_order RENAME COLUMN channel_id TO upstream_id;
ALTER TABLE request_logs RENAME COLUMN channel_id TO upstream_id;
ALTER TABLE request_logs RENAME COLUMN channel_name TO upstream_name;

-- Indexes keep their names through a rename; give them the new ones.
DROP INDEX IF EXISTS channel_keys_by_channel;
CREATE INDEX upstream_keys_by_upstream ON upstream_keys (upstream_id);
-- One key per upstream: made again under its new name when the store
-- opens, after splitting any upstream with several keys.
DROP INDEX IF EXISTS channel_keys_one_per_channel;
DROP INDEX IF EXISTS channel_models_by_model;
CREATE INDEX upstream_models_by_model ON upstream_models (model);
DROP INDEX IF EXISTS channel_tags_by_key;
CREATE INDEX upstream_tags_by_key ON upstream_tags (key, value);
DROP INDEX IF EXISTS channel_group_members_by_channel;
CREATE INDEX group_members_by_upstream ON group_members (upstream_id);
DROP INDEX IF EXISTS group_model_order_by_channel;
CREATE INDEX group_model_order_by_upstream ON group_model_order (upstream_id);
DROP INDEX IF EXISTS request_logs_channel;
CREATE INDEX request_logs_upstream ON request_logs (upstream_id, created_at);
DROP INDEX IF EXISTS channels_sid;
DROP INDEX IF EXISTS channel_groups_sid;

-- Short ids: `ch_` becomes `up_`.
UPDATE upstreams SET sid = 'up_' || substr(sid, 4) WHERE sid LIKE 'ch\_%' ESCAPE '\';
CREATE UNIQUE INDEX upstreams_sid ON upstreams (sid);
CREATE UNIQUE INDEX groups_sid ON groups (sid);

DROP TRIGGER channels_sid;
CREATE TRIGGER upstreams_sid AFTER INSERT ON upstreams WHEN NEW.sid IS NULL
BEGIN
    UPDATE upstreams SET sid = 'up_' || lower(hex(randomblob(5))) WHERE id = NEW.id;
END;
DROP TRIGGER channel_groups_sid;
CREATE TRIGGER groups_sid AFTER INSERT ON groups WHEN NEW.sid IS NULL
BEGIN
    UPDATE groups SET sid = 'grp_' || lower(hex(randomblob(5))) WHERE id = NEW.id;
END;
DROP TRIGGER group_model_order_leaves_with_member;
CREATE TRIGGER group_model_order_leaves_with_member
AFTER DELETE ON group_members
BEGIN
    DELETE FROM group_model_order
    WHERE group_id = OLD.group_id AND upstream_id = OLD.upstream_id;
END;

-- The audit log, in the new words.
UPDATE audit_log SET action = 'upstream.' || substr(action, 9)
WHERE action LIKE 'channel.%';
UPDATE audit_log SET object_type = 'upstream' WHERE object_type = 'channel';
UPDATE audit_log SET
    before  = replace(before, '"channels":', '"upstreams":'),
    after   = replace(after, '"channels":', '"upstreams":'),
    changes = replace(changes, '"field":"channels"', '"field":"upstreams"')
WHERE object_type = 'group';
UPDATE audit_log SET client = 'one key per upstream' WHERE client = 'one key per channel';


-- fastllm-migration: 0046_organizations.sql
-- Organizations: a level above teams (`docs/design/organizations.md`).
--
-- * `organizations`: a name and a remark. Billing stays on each team: an
--   organization has no balance, quota or groups of its own.
-- * `users.org_id`: the organization a team account is in, at most one.
--   Personal and platform accounts are in none. Deleting an organization
--   takes its teams out of it; the teams and their API keys stay.
-- * `org_admins`: which logins run which organization. An organization's
--   admins make teams in it and manage its teams' members. Platform logins
--   are never one: the platform's people and customers do not share
--   logins.

CREATE TABLE organizations (
    id          INTEGER PRIMARY KEY,
    name        TEXT NOT NULL UNIQUE COLLATE NOCASE,
    remark      TEXT,
    created_at  INTEGER NOT NULL DEFAULT (unixepoch())
);

ALTER TABLE users ADD COLUMN org_id INTEGER REFERENCES organizations(id) ON DELETE SET NULL;
CREATE INDEX users_org ON users (org_id) WHERE org_id IS NOT NULL;

CREATE TRIGGER users_org_is_a_teams
BEFORE UPDATE OF org_id ON users
WHEN NEW.org_id IS NOT NULL AND (NEW.kind <> 'team' OR NEW.platform = 1)
BEGIN
    SELECT RAISE(ABORT, 'only a team account can be in an organization');
END;

CREATE TABLE org_admins (
    org_id       INTEGER NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    identity_id  INTEGER NOT NULL REFERENCES identities(id) ON DELETE CASCADE,
    created_at   INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (org_id, identity_id)
);
CREATE INDEX org_admins_identity ON org_admins (identity_id);

-- fastllm-migration: 0047_projects.sql
-- Projects: a budget, models and rate limits in an organization, given to
-- some of its teams (`docs/design/projects.md`). A project holds no money:
-- requests are still paid from the API key's account; the project bounds
-- what its API keys spend together.
--
-- * `projects`: name (unique in its organization), description, metadata
--   (a JSON object of string values), disabled flag, budget (total and
--   period, micro-USD, as accounts and API keys have) and its spend, and
--   per-minute limits across its API keys.
-- * `project_models`: the models its API keys may use; none: no limit.
-- * `project_model_limits`: per-minute limits on one model across them.
-- * `project_teams`: the team accounts it is given to, all in its
--   organization.
-- * `api_keys.project_id`: the project an API key belongs to, set when it
--   is made. A project with API keys is not deleted (disable it instead),
--   so the reference never dangles.
-- * `request_logs.project_id`: the project a request counted against, for
--   per-model spend.

CREATE TABLE projects (
    id            INTEGER PRIMARY KEY,
    org_id        INTEGER NOT NULL REFERENCES organizations(id) ON DELETE RESTRICT,
    name          TEXT NOT NULL COLLATE NOCASE,
    description   TEXT,
    metadata      TEXT NOT NULL DEFAULT '{}',
    enabled       INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    quota         INTEGER CHECK (quota IS NULL OR quota >= 0),
    period        TEXT CHECK (period IS NULL OR period IN ('day', 'week', 'month')),
    period_quota  INTEGER CHECK (period_quota IS NULL OR period_quota >= 0),
    spent         INTEGER NOT NULL DEFAULT 0,
    period_spent  INTEGER NOT NULL DEFAULT 0,
    period_start  INTEGER NOT NULL DEFAULT 0,
    rpm_limit     INTEGER CHECK (rpm_limit IS NULL OR rpm_limit > 0),
    tpm_limit     INTEGER CHECK (tpm_limit IS NULL OR tpm_limit > 0),
    created_at    INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE (org_id, name)
);

CREATE TABLE project_models (
    project_id  INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    model       TEXT NOT NULL,
    PRIMARY KEY (project_id, model)
);

CREATE TABLE project_model_limits (
    project_id  INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    model       TEXT NOT NULL,
    rpm_limit   INTEGER CHECK (rpm_limit IS NULL OR rpm_limit > 0),
    tpm_limit   INTEGER CHECK (tpm_limit IS NULL OR tpm_limit > 0),
    PRIMARY KEY (project_id, model)
);

CREATE TABLE project_teams (
    project_id  INTEGER NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    account_id  INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at  INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (project_id, account_id)
);
CREATE INDEX project_teams_account ON project_teams (account_id);

ALTER TABLE api_keys ADD COLUMN project_id INTEGER REFERENCES projects(id) ON DELETE RESTRICT;
CREATE INDEX api_keys_project ON api_keys (project_id) WHERE project_id IS NOT NULL;

ALTER TABLE request_logs ADD COLUMN project_id INTEGER;
CREATE INDEX request_logs_project ON request_logs (project_id, created_at)
    WHERE project_id IS NOT NULL;

-- A team leaving its organization leaves the organization's projects too:
-- a project is only ever given to teams of its own organization.
CREATE TRIGGER users_org_leaves_projects
AFTER UPDATE OF org_id ON users
WHEN OLD.org_id IS NOT NEW.org_id
BEGIN
    DELETE FROM project_teams
    WHERE account_id = NEW.id
      AND project_id IN (SELECT id FROM projects WHERE org_id IS NOT NEW.org_id);
END;

-- fastllm-migration: 0048_upstream_cost.sql
ALTER TABLE upstreams ADD COLUMN cost_ratio_ppm INTEGER NOT NULL DEFAULT 1000000
    CHECK (cost_ratio_ppm >= 0);

ALTER TABLE request_logs ADD COLUMN upstream_cost_ratio_ppm INTEGER;
ALTER TABLE request_logs ADD COLUMN upstream_cost INTEGER;

-- fastllm-migration: 0049_organization_spend.sql
-- Organization attribution is recorded when the request starts. Old
-- logs cannot be assigned reliably after teams have moved.
ALTER TABLE request_logs ADD COLUMN org_id INTEGER;
CREATE INDEX request_logs_org_spend ON request_logs (org_id, created_at)
    WHERE org_id IS NOT NULL;

-- Retired organization and project IDs may still occur in request logs.
CREATE TABLE collaboration_ids (
    kind TEXT PRIMARY KEY,
    last_id INTEGER NOT NULL
);
INSERT INTO collaboration_ids VALUES
    ('organization', (SELECT coalesce(max(id), 0) FROM organizations)),
    ('project', max((SELECT coalesce(max(id), 0) FROM projects),
                    (SELECT coalesce(max(project_id), 0) FROM request_logs)));

-- The team that opened this organization grants administration to its
-- current owners while it belongs to the organization.
ALTER TABLE organizations ADD COLUMN founding_team_id INTEGER;
CREATE VIEW effective_org_admins AS
    SELECT org_id, identity_id, created_at, 0 AS inherited FROM org_admins
    UNION ALL
    SELECT o.id, m.identity_id, max(o.created_at, m.created_at), 1
      FROM organizations o
      JOIN users u ON u.id = o.founding_team_id AND u.org_id = o.id AND u.enabled
      JOIN members m ON m.account_id = u.id AND m.enabled AND m.role = 'owner'
     WHERE NOT EXISTS (SELECT 1 FROM org_admins a
                        WHERE a.org_id = o.id AND a.identity_id = m.identity_id);

-- fastllm-migration: 0050_more_short_ids.sql
-- Short public ids for accounts, organizations and projects, as 0039 gave
-- upstreams, groups and API keys: a prefix naming the kind and ten random
-- hex digits, `acc_3fa9c01b2e`, `org_…`, `prj_…`. The console's links use
-- them; the integer `id` stays what tables join on and the API takes.

ALTER TABLE users ADD COLUMN sid TEXT;
UPDATE users SET sid = 'acc_' || lower(hex(randomblob(5)));
CREATE UNIQUE INDEX users_sid ON users (sid);
CREATE TRIGGER users_sid AFTER INSERT ON users WHEN NEW.sid IS NULL
BEGIN
    UPDATE users SET sid = 'acc_' || lower(hex(randomblob(5))) WHERE id = NEW.id;
END;

ALTER TABLE organizations ADD COLUMN sid TEXT;
UPDATE organizations SET sid = 'org_' || lower(hex(randomblob(5)));
CREATE UNIQUE INDEX organizations_sid ON organizations (sid);
CREATE TRIGGER organizations_sid AFTER INSERT ON organizations WHEN NEW.sid IS NULL
BEGIN
    UPDATE organizations SET sid = 'org_' || lower(hex(randomblob(5))) WHERE id = NEW.id;
END;

ALTER TABLE projects ADD COLUMN sid TEXT;
UPDATE projects SET sid = 'prj_' || lower(hex(randomblob(5)));
CREATE UNIQUE INDEX projects_sid ON projects (sid);
CREATE TRIGGER projects_sid AFTER INSERT ON projects WHEN NEW.sid IS NULL
BEGIN
    UPDATE projects SET sid = 'prj_' || lower(hex(randomblob(5))) WHERE id = NEW.id;
END;

-- fastllm-migration: 0051_org_groups.sql
-- Private groups assigned to an organization: every team in it may use
-- them, as if each were assigned the group (`docs/design/accounts.md`).
--
-- * A team joining the organization gains its groups; one leaving loses
--   them, and its API keys are unbound from those it no longer has.
-- * `price_ratio` is the ratio the group charges the organization's
--   teams. A team's own assignment ratio (`account_groups`) comes first;
--   NULL uses the group's.
-- * Like `account_groups`, the rows stay while a group is public.

CREATE TABLE org_groups (
    org_id       INTEGER NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
    group_id     INTEGER NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    price_ratio  INTEGER CHECK (price_ratio IS NULL OR price_ratio >= 0),
    PRIMARY KEY (org_id, group_id)
);
CREATE INDEX org_groups_group ON org_groups (group_id);

-- The ratio each group charges each account where not the group's: the
-- account's own assignment first, else its organization's.
CREATE VIEW account_ratios AS
    SELECT account_id, group_id, price_ratio FROM account_groups
     WHERE price_ratio IS NOT NULL
    UNION ALL
    SELECT u.id, o.group_id, o.price_ratio
      FROM org_groups o JOIN users u ON u.org_id = o.org_id
     WHERE o.price_ratio IS NOT NULL
       AND NOT EXISTS (SELECT 1 FROM account_groups a
                        WHERE a.account_id = u.id AND a.group_id = o.group_id
                          AND a.price_ratio IS NOT NULL);

-- fastllm-migration: 0052_sync_keys.sql
-- Distribution keys: credentials another site uses to read this site's
-- upstreams in the groups the key is given (`docs/design/channel-sync.md`).
--
-- * Only the SHA-256 is stored; the key is shown once.
-- * What a key may read is its groups' upstreams. Taking a group off a
--   key stops later reads of it; what was read stays with the reader.

CREATE TABLE sync_keys (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    sid           TEXT UNIQUE,
    name          TEXT NOT NULL,
    token_hash    BLOB NOT NULL UNIQUE,
    hint          TEXT NOT NULL,
    enabled       INTEGER NOT NULL DEFAULT 1,
    expires_at    INTEGER,
    created_at    INTEGER NOT NULL DEFAULT (unixepoch()),
    last_used_at  INTEGER
);
CREATE TRIGGER sync_keys_sid AFTER INSERT ON sync_keys WHEN NEW.sid IS NULL
BEGIN
    UPDATE sync_keys SET sid = 'syn_' || lower(hex(randomblob(5))) WHERE id = NEW.id;
END;

CREATE TABLE sync_key_groups (
    sync_key_id  INTEGER NOT NULL REFERENCES sync_keys(id) ON DELETE CASCADE,
    group_id     INTEGER NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    PRIMARY KEY (sync_key_id, group_id)
);
CREATE INDEX sync_key_groups_group ON sync_key_groups (group_id);

-- fastllm-migration: 0053_suppliers.sql
-- Upstream suppliers: other sites this one syncs upstreams from, each with
-- the distribution key that site gave it (`docs/design/channel-sync.md`).
--
-- * The key is sealed like an upstream key, under a key of its own.
-- * A synced upstream remembers where it came from: the supplier and the
--   upstream's uid there, which it keeps as its own uid, so it is the
--   same upstream on every site it reaches. Syncing it again updates it
--   in place. Deleting the supplier leaves its upstreams as local ones.

CREATE TABLE suppliers (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    sid             TEXT UNIQUE,
    name            TEXT NOT NULL UNIQUE COLLATE NOCASE,
    base_url        TEXT NOT NULL,
    secret          BLOB NOT NULL,
    hint            TEXT NOT NULL,
    enabled         INTEGER NOT NULL DEFAULT 1,
    created_at      INTEGER NOT NULL DEFAULT (unixepoch()),
    last_synced_at  INTEGER,
    last_error      TEXT
);
CREATE TRIGGER suppliers_sid AFTER INSERT ON suppliers WHEN NEW.sid IS NULL
BEGIN
    UPDATE suppliers SET sid = 'sup_' || lower(hex(randomblob(5))) WHERE id = NEW.id;
END;

ALTER TABLE upstreams ADD COLUMN origin_supplier_id INTEGER
    REFERENCES suppliers(id) ON DELETE SET NULL;

-- fastllm-migration: 0054_sync_feed.sql
-- What distribution keys read incrementally (`docs/design/channel-sync.md`
-- §3): a supplier's group can hold thousands of upstreams, so a
-- downstream site reads what changed since it last looked, not the whole
-- group each time.
--
-- * `sync_counter.rev` goes up by one on every change that matters to a
--   downstream site; writes are serialised, so revisions commit in order.
--   Within one group's feed no two entries share a revision, so it pages
--   by revision alone.
-- * `upstreams.sync_rev` is the revision of an upstream's last such
--   change: its address, protocol, provider, proxy, settings, name,
--   enabled state, models, key, or joining a group. Triggers keep it, so
--   the code that edits upstreams need not.
-- * `sync_tombstones` records an upstream leaving a group (taken out, or
--   deleted). An upstream turned off or left without a key is not
--   distributed either, but needs no tombstone: its `sync_rev` moves and
--   the feed reports it as gone.

CREATE TABLE sync_counter (
    only  INTEGER PRIMARY KEY CHECK (only = 1),
    rev   INTEGER NOT NULL
);
INSERT INTO sync_counter (only, rev) VALUES (1, 0);

ALTER TABLE upstreams ADD COLUMN sync_rev INTEGER NOT NULL DEFAULT 0;

-- Number the upstreams already here, so a first read sees each once.
UPDATE upstreams SET sync_rev = (
    SELECT count(*) FROM upstreams u WHERE u.id <= upstreams.id
);
UPDATE sync_counter SET rev = (SELECT coalesce(max(sync_rev), 0) FROM upstreams);
CREATE INDEX upstreams_by_sync_rev ON upstreams (sync_rev);

CREATE TABLE sync_tombstones (
    group_id      INTEGER NOT NULL,
    upstream_uid  TEXT    NOT NULL,
    rev           INTEGER NOT NULL,
    at            INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (group_id, upstream_uid)
);
CREATE INDEX sync_tombstones_by_rev ON sync_tombstones (group_id, rev);

-- An upstream's own fields. (Recursive triggers are off, so setting
-- `sync_rev` here does not fire this again.)
CREATE TRIGGER sync_rev_upstream_insert AFTER INSERT ON upstreams
BEGIN
    UPDATE sync_counter SET rev = rev + 1;
    UPDATE upstreams SET sync_rev = (SELECT rev FROM sync_counter) WHERE id = NEW.id;
END;

CREATE TRIGGER sync_rev_upstream_update
AFTER UPDATE OF name, protocol, provider, base_url, proxy, enabled, settings ON upstreams
WHEN OLD.name IS NOT NEW.name
  OR OLD.protocol IS NOT NEW.protocol
  OR OLD.provider IS NOT NEW.provider
  OR OLD.base_url IS NOT NEW.base_url
  OR OLD.proxy IS NOT NEW.proxy
  OR OLD.enabled IS NOT NEW.enabled
  OR OLD.settings IS NOT NEW.settings
BEGIN
    UPDATE sync_counter SET rev = rev + 1;
    UPDATE upstreams SET sync_rev = (SELECT rev FROM sync_counter) WHERE id = NEW.id;
END;

-- Its models and key.
CREATE TRIGGER sync_rev_models_insert AFTER INSERT ON upstream_models
BEGIN
    UPDATE sync_counter SET rev = rev + 1;
    UPDATE upstreams SET sync_rev = (SELECT rev FROM sync_counter) WHERE id = NEW.upstream_id;
END;

CREATE TRIGGER sync_rev_models_delete AFTER DELETE ON upstream_models
BEGIN
    UPDATE sync_counter SET rev = rev + 1;
    UPDATE upstreams SET sync_rev = (SELECT rev FROM sync_counter) WHERE id = OLD.upstream_id;
END;

CREATE TRIGGER sync_rev_keys_insert AFTER INSERT ON upstream_keys
BEGIN
    UPDATE sync_counter SET rev = rev + 1;
    UPDATE upstreams SET sync_rev = (SELECT rev FROM sync_counter) WHERE id = NEW.upstream_id;
END;

-- One revision per upstream: a group's feed pages by revision, so no
-- two of its entries may share one.
CREATE TRIGGER sync_rev_keys_update AFTER UPDATE OF secret, enabled, upstream_id ON upstream_keys
BEGIN
    UPDATE sync_counter SET rev = rev + 1;
    UPDATE upstreams SET sync_rev = (SELECT rev FROM sync_counter) WHERE id = NEW.upstream_id;
    UPDATE sync_counter SET rev = rev + 1 WHERE OLD.upstream_id IS NOT NEW.upstream_id;
    UPDATE upstreams SET sync_rev = (SELECT rev FROM sync_counter)
    WHERE id = OLD.upstream_id AND OLD.upstream_id IS NOT NEW.upstream_id;
END;

CREATE TRIGGER sync_rev_keys_delete AFTER DELETE ON upstream_keys
BEGIN
    UPDATE sync_counter SET rev = rev + 1;
    UPDATE upstreams SET sync_rev = (SELECT rev FROM sync_counter) WHERE id = OLD.upstream_id;
END;

-- Joining a group: the upstream is new to that group's readers. Coming
-- back clears the tombstone of its leaving.
CREATE TRIGGER sync_rev_member_insert AFTER INSERT ON group_members
BEGIN
    UPDATE sync_counter SET rev = rev + 1;
    UPDATE upstreams SET sync_rev = (SELECT rev FROM sync_counter) WHERE id = NEW.upstream_id;
    DELETE FROM sync_tombstones
    WHERE group_id = NEW.group_id
      AND upstream_uid = (SELECT uid FROM upstreams WHERE id = NEW.upstream_id);
END;

-- Leaving one. When the upstream itself is deleted its row is gone by
-- the time the membership cascades, so that case is recorded below,
-- before the delete. A deleted group has no readers left to tell.
CREATE TRIGGER sync_tombstone_member_delete AFTER DELETE ON group_members
WHEN EXISTS (SELECT 1 FROM upstreams WHERE id = OLD.upstream_id)
 AND EXISTS (SELECT 1 FROM groups WHERE id = OLD.group_id)
BEGIN
    UPDATE sync_counter SET rev = rev + 1;
    INSERT OR REPLACE INTO sync_tombstones (group_id, upstream_uid, rev)
    SELECT OLD.group_id, uid, (SELECT rev FROM sync_counter)
    FROM upstreams WHERE id = OLD.upstream_id;
END;

CREATE TRIGGER sync_tombstone_upstream_delete BEFORE DELETE ON upstreams
BEGIN
    UPDATE sync_counter SET rev = rev + 1;
    INSERT OR REPLACE INTO sync_tombstones (group_id, upstream_uid, rev)
    SELECT group_id, OLD.uid, (SELECT rev FROM sync_counter)
    FROM group_members WHERE upstream_id = OLD.id;
END;

CREATE TRIGGER sync_tombstones_leave_with_group AFTER DELETE ON groups
BEGIN
    DELETE FROM sync_tombstones WHERE group_id = OLD.id;
END;

-- fastllm-migration: 0055_group_subscriptions.sql
-- A local group following one of a supplier's groups on a schedule
-- (`docs/design/channel-sync.md` §4.2): each run reads the supplier's
-- changes since `cursor`, a page at a time, and brings them here.
--
-- * New upstreams join the local group at its last level; ones here
--   already are updated in place and keep their place. One taken out of
--   the local group is not put back.
-- * An upstream the supplier stops giving stays here, marked with
--   `upstreams.origin_gone_at`, and is no longer updated.
-- * A synced upstream deleted here is remembered in `supplier_skips`, so
--   a subscription does not make it again; syncing it by hand does.

CREATE TABLE group_subscriptions (
    id                 INTEGER PRIMARY KEY AUTOINCREMENT,
    group_id           INTEGER NOT NULL REFERENCES groups(id) ON DELETE CASCADE,
    supplier_id        INTEGER NOT NULL REFERENCES suppliers(id) ON DELETE CASCADE,
    remote_group_uid   TEXT    NOT NULL,
    remote_group_name  TEXT    NOT NULL,
    -- The level of the local group the upstreams it brings join: the
    -- group's last level when it was made.
    priority           INTEGER NOT NULL,
    -- Seconds between runs.
    interval_secs      INTEGER NOT NULL CHECK (interval_secs >= 60),
    -- The supplier's revision read up to.
    cursor             INTEGER NOT NULL DEFAULT 0,
    enabled            INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    -- Unix seconds; NULL: never run.
    last_run_at        INTEGER,
    next_run_at        INTEGER NOT NULL DEFAULT (unixepoch()),
    last_error         TEXT,
    -- The supplier no longer shares the group: stopped until it does.
    stopped            INTEGER NOT NULL DEFAULT 0 CHECK (stopped IN (0, 1)),
    created_at         INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE (group_id, supplier_id, remote_group_uid)
);
CREATE INDEX group_subscriptions_due ON group_subscriptions (next_run_at) WHERE enabled;

-- Upstreams from a supplier that its subscriptions should not make again.
CREATE TABLE supplier_skips (
    supplier_id   INTEGER NOT NULL REFERENCES suppliers(id) ON DELETE CASCADE,
    upstream_uid  TEXT    NOT NULL,
    PRIMARY KEY (supplier_id, upstream_uid)
);

CREATE TRIGGER supplier_skips_on_delete AFTER DELETE ON upstreams
WHEN OLD.origin_supplier_id IS NOT NULL
BEGIN
    INSERT OR IGNORE INTO supplier_skips (supplier_id, upstream_uid)
    VALUES (OLD.origin_supplier_id, OLD.uid);
END;

-- Taken out of a subscribed group here: noted so the subscription does
-- not put it back. Cleared when it is put back here.
CREATE TABLE subscription_removed (
    subscription_id  INTEGER NOT NULL REFERENCES group_subscriptions(id) ON DELETE CASCADE,
    upstream_id      INTEGER NOT NULL REFERENCES upstreams(id) ON DELETE CASCADE,
    PRIMARY KEY (subscription_id, upstream_id)
);

ALTER TABLE upstreams ADD COLUMN origin_gone_at INTEGER;

CREATE TRIGGER subscription_removed_on_leave AFTER DELETE ON group_members
BEGIN
    INSERT OR IGNORE INTO subscription_removed (subscription_id, upstream_id)
    SELECT s.id, OLD.upstream_id
    FROM group_subscriptions s JOIN upstreams u ON u.id = OLD.upstream_id
    WHERE s.group_id = OLD.group_id AND s.supplier_id = u.origin_supplier_id;
END;

CREATE TRIGGER subscription_removed_on_join AFTER INSERT ON group_members
BEGIN
    DELETE FROM subscription_removed
    WHERE upstream_id = NEW.upstream_id
      AND subscription_id IN (SELECT id FROM group_subscriptions WHERE group_id = NEW.group_id);
END;

-- fastllm-migration: 0056_subscription_run_version.sql
-- Prevent a worker superseded by a newer claim from writing its cursor or result.
ALTER TABLE group_subscriptions ADD COLUMN run_version INTEGER NOT NULL DEFAULT 0;

-- fastllm-migration: 0057_runtime_versions.sql
-- Auth changes and committed subscription pages invalidate gateway snapshots.
CREATE TABLE runtime_versions (
    only INTEGER PRIMARY KEY CHECK (only = 1),
    auth INTEGER NOT NULL DEFAULT 0,
    subscription_routes INTEGER NOT NULL DEFAULT 0
);
INSERT INTO runtime_versions (only) VALUES (1);

CREATE TRIGGER runtime_api_key_insert AFTER INSERT ON api_keys BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_api_key_delete AFTER DELETE ON api_keys BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_api_key_update
AFTER UPDATE OF token_hash, enabled, expires_at, user_id, project_id, rpm_limit, tpm_limit ON api_keys BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_api_key_group_insert AFTER INSERT ON api_key_groups BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_api_key_group_delete AFTER DELETE ON api_key_groups BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_account_limits AFTER UPDATE OF rpm_limit, tpm_limit ON users BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_project_limits AFTER UPDATE OF rpm_limit, tpm_limit ON projects BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_project_model_insert AFTER INSERT ON project_models BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_project_model_delete AFTER DELETE ON project_models BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_project_model_limit_insert AFTER INSERT ON project_model_limits BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_project_model_limit_update AFTER UPDATE ON project_model_limits BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_project_model_limit_delete AFTER DELETE ON project_model_limits BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;

-- fastllm-migration: 0058_billing_holds.sql
-- Short-lived billing holds shared by gateways using the same database.
CREATE TABLE billing_holds (
    id TEXT PRIMARY KEY,
    account_id INTEGER NOT NULL,
    member_id INTEGER,
    project_id INTEGER,
    api_key_id INTEGER,
    amount INTEGER CHECK (amount >= 0),
    expires_at INTEGER NOT NULL
);
CREATE INDEX billing_holds_expiry ON billing_holds(expires_at);
CREATE INDEX billing_holds_account ON billing_holds(account_id) WHERE amount IS NOT NULL;
CREATE INDEX billing_holds_member ON billing_holds(member_id) WHERE amount IS NOT NULL;
CREATE INDEX billing_holds_project ON billing_holds(project_id) WHERE amount IS NOT NULL;
CREATE INDEX billing_holds_api_key ON billing_holds(api_key_id) WHERE amount IS NOT NULL;

-- fastllm-migration: 0059_shared_gateway_config.sql
-- Most upstream routing changes already advance sync_counter.
ALTER TABLE runtime_versions ADD COLUMN routing_config INTEGER NOT NULL DEFAULT 0;
CREATE TRIGGER runtime_upstream_cost AFTER UPDATE OF cost_ratio_ppm ON upstreams BEGIN
    UPDATE runtime_versions SET routing_config = routing_config + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_group_member_place AFTER UPDATE OF priority, weight ON group_members BEGIN
    UPDATE runtime_versions SET routing_config = routing_config + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_group_delete AFTER DELETE ON groups BEGIN
    UPDATE runtime_versions SET routing_config = routing_config + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_model_order_insert AFTER INSERT ON group_model_order BEGIN
    UPDATE runtime_versions SET routing_config = routing_config + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_model_order_update AFTER UPDATE ON group_model_order BEGIN
    UPDATE runtime_versions SET routing_config = routing_config + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_model_order_delete AFTER DELETE ON group_model_order BEGIN
    UPDATE runtime_versions SET routing_config = routing_config + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_model_disabled_insert AFTER INSERT ON group_disabled_models BEGIN
    UPDATE runtime_versions SET routing_config = routing_config + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_model_disabled_delete AFTER DELETE ON group_disabled_models BEGIN
    UPDATE runtime_versions SET routing_config = routing_config + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_platform_insert AFTER INSERT ON platform_settings BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_platform_update AFTER UPDATE ON platform_settings BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_platform_delete AFTER DELETE ON platform_settings BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;

-- Portals and management views read prices and ratios from the ledger snapshot.
CREATE TRIGGER runtime_price_insert AFTER INSERT ON model_prices BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_price_update AFTER UPDATE ON model_prices BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_price_delete AFTER DELETE ON model_prices BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_price_tier_insert AFTER INSERT ON model_price_tiers BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_price_tier_update AFTER UPDATE ON model_price_tiers BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_price_tier_delete AFTER DELETE ON model_price_tiers BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_service_tier_insert AFTER INSERT ON model_service_tiers BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_service_tier_update AFTER UPDATE ON model_service_tiers BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_service_tier_delete AFTER DELETE ON model_service_tiers BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_group_ratio AFTER UPDATE OF price_ratio ON groups BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_account_ratio_insert AFTER INSERT ON account_groups BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_account_ratio_update AFTER UPDATE ON account_groups BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_account_ratio_delete AFTER DELETE ON account_groups BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;

CREATE TRIGGER runtime_org_ratio_insert AFTER INSERT ON org_groups BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_org_ratio_update AFTER UPDATE ON org_groups BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_org_ratio_delete AFTER DELETE ON org_groups BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;
CREATE TRIGGER runtime_account_org_change AFTER UPDATE OF org_id ON users
WHEN OLD.org_id IS NOT NEW.org_id BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE only = 1;
END;

-- fastllm-migration: 0060_shared_runtime_recovery.sql
-- The concurrency fence survives loss of Redis's routing observations.
CREATE TABLE upstream_slot_leases (
    owner TEXT PRIMARY KEY,
    upstream_id INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);
CREATE INDEX upstream_slot_leases_by_upstream ON upstream_slot_leases(upstream_id, expires_at);
CREATE INDEX upstream_slot_leases_by_expiry ON upstream_slot_leases(expires_at);

-- Evidence of a possibly billable upstream dispatch that outlives the gateway.
ALTER TABLE billing_holds ADD COLUMN upstream_attempt TEXT;

CREATE TABLE relay_idempotency (
    api_key_id INTEGER NOT NULL,
    key_hash TEXT NOT NULL,
    owner TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    PRIMARY KEY (api_key_id, key_hash)
);
CREATE INDEX relay_idempotency_expiry ON relay_idempotency(expires_at);

-- fastllm-migration: 0061_relay_reconciliation.sql
-- The gateway operation ID is independent of client-provided tracing IDs.
ALTER TABLE request_logs ADD COLUMN operation_id TEXT;
CREATE UNIQUE INDEX request_logs_operation ON request_logs(operation_id) WHERE operation_id IS NOT NULL;

-- Keep the placeholder's rollup coordinates even if raw log retention removes it.
CREATE TABLE relay_reconciliation (
    operation_id TEXT PRIMARY KEY,
    hour INTEGER NOT NULL,
    model TEXT NOT NULL,
    user_id INTEGER NOT NULL,
    recovered_at INTEGER NOT NULL
);
CREATE INDEX relay_reconciliation_age ON relay_reconciliation(recovered_at);

CREATE INDEX settlements_age ON settlements(applied_at);

-- fastllm-migration: 0062_relay_reconciliation_quarantine.sql
CREATE TABLE relay_reconciliation_quarantine (
    operation_id TEXT PRIMARY KEY,
    account_id INTEGER NOT NULL,
    member_id INTEGER,
    project_id INTEGER,
    api_key_id INTEGER,
    amount INTEGER,
    expires_at INTEGER NOT NULL,
    upstream_attempt TEXT NOT NULL,
    decode_error TEXT NOT NULL,
    quarantined_at INTEGER NOT NULL
);

-- fastllm-migration: 0063_request_spend_hourly.sql
CREATE TABLE request_spend_hourly (
    hour INTEGER NOT NULL,
    user_id INTEGER NOT NULL,
    model TEXT NOT NULL,
    api_key_id INTEGER NOT NULL,
    member_id INTEGER NOT NULL,
    project_id INTEGER NOT NULL,
    org_id INTEGER NOT NULL,
    requests INTEGER NOT NULL,
    failed INTEGER NOT NULL,
    cost INTEGER NOT NULL,
    input_tokens INTEGER NOT NULL,
    output_tokens INTEGER NOT NULL,
    PRIMARY KEY (hour, user_id, model, api_key_id, member_id, project_id, org_id)
);

CREATE INDEX request_spend_hourly_account ON request_spend_hourly (user_id, hour);
CREATE INDEX request_spend_hourly_org ON request_spend_hourly (org_id, hour);

-- A recovery placeholder may outlive its raw log. Keep its rollup key
-- alongside the existing reconciliation metadata.
ALTER TABLE relay_reconciliation ADD COLUMN spend_api_key_id INTEGER NOT NULL DEFAULT 0;
ALTER TABLE relay_reconciliation ADD COLUMN spend_member_id INTEGER NOT NULL DEFAULT 0;
ALTER TABLE relay_reconciliation ADD COLUMN spend_project_id INTEGER NOT NULL DEFAULT 0;
ALTER TABLE relay_reconciliation ADD COLUMN spend_org_id INTEGER NOT NULL DEFAULT 0;

UPDATE relay_reconciliation
SET spend_api_key_id = COALESCE((
        SELECT api_key_id FROM request_logs
        WHERE request_logs.operation_id = relay_reconciliation.operation_id
    ), 0),
    spend_member_id = COALESCE((
        SELECT member_id FROM request_logs
        WHERE request_logs.operation_id = relay_reconciliation.operation_id
    ), 0),
    spend_project_id = COALESCE((
        SELECT project_id FROM request_logs
        WHERE request_logs.operation_id = relay_reconciliation.operation_id
    ), 0),
    spend_org_id = COALESCE((
        SELECT org_id FROM request_logs
        WHERE request_logs.operation_id = relay_reconciliation.operation_id
    ), 0);

-- Retained logs supply the detailed dimensions. Subtract their contribution
-- from the old hourly aggregates to recover history without double counting.
INSERT INTO request_spend_hourly (
    hour, user_id, model, api_key_id, member_id, project_id, org_id,
    requests, failed, cost, input_tokens, output_tokens
)
WITH detailed AS (
    SELECT (created_at - ((created_at % 3600000 + 3600000) % 3600000)) / 1000 AS hour,
           user_id, model, COALESCE(api_key_id, 0) AS api_key_id,
           COALESCE(member_id, 0) AS member_id, COALESCE(project_id, 0) AS project_id,
           COALESCE(org_id, 0) AS org_id, COUNT(*) AS requests,
           SUM(CASE WHEN status >= 400 OR outcome <> 'complete' THEN 1 ELSE 0 END) AS failed,
           SUM(COALESCE(cost, 0)) AS cost, SUM(input_tokens) AS input_tokens,
           SUM(output_tokens) AS output_tokens
    FROM request_logs
    WHERE user_id IS NOT NULL
    GROUP BY 1, 2, 3, 4, 5, 6, 7
), covered AS (
    SELECT hour, user_id, model, SUM(requests) AS requests, SUM(failed) AS failed,
           SUM(cost) AS cost, SUM(input_tokens) AS input_tokens, SUM(output_tokens) AS output_tokens
    FROM detailed
    GROUP BY hour, user_id, model
), combined AS (
    SELECT * FROM detailed
    UNION ALL
    SELECT h.hour, h.user_id, h.model, 0, 0, 0, 0,
           h.requests - COALESCE(c.requests, 0), h.failed - COALESCE(c.failed, 0),
           h.cost - COALESCE(c.cost, 0), h.input_tokens - COALESCE(c.input_tokens, 0),
           h.output_tokens - COALESCE(c.output_tokens, 0)
    FROM hourly_usage h
    LEFT JOIN covered c ON c.hour = h.hour AND c.user_id = h.user_id AND c.model = h.model
    WHERE h.user_id <> 0 AND h.requests > COALESCE(c.requests, 0)
)
SELECT hour, user_id, model, api_key_id, member_id, project_id, org_id,
       SUM(requests), SUM(failed), SUM(cost), SUM(input_tokens), SUM(output_tokens)
FROM combined
GROUP BY hour, user_id, model, api_key_id, member_id, project_id, org_id;

-- fastllm-migration: 0064_log_segments.sql
CREATE TABLE log_segments (
    starts_at INTEGER NOT NULL PRIMARY KEY,
    ends_at INTEGER NOT NULL CHECK (ends_at - starts_at = 604800000),
    table_name TEXT NOT NULL UNIQUE,
    database_name TEXT NOT NULL DEFAULT 'main',
    schema_version INTEGER NOT NULL DEFAULT 1
);

-- fastllm-migration: 0065_request_log_backfill.sql
CREATE TABLE request_log_backfill (
    singleton INTEGER NOT NULL PRIMARY KEY CHECK (singleton = 1),
    last_id INTEGER,
    copied_rows INTEGER NOT NULL DEFAULT 0
);

INSERT INTO request_log_backfill (singleton) VALUES (1);

-- fastllm-migration: 0066_request_log_layout.sql
CREATE TABLE request_log_layout (
    singleton INTEGER NOT NULL PRIMARY KEY CHECK (singleton = 1),
    weekly_enabled BOOLEAN NOT NULL DEFAULT FALSE,
    last_id INTEGER NOT NULL DEFAULT 0
);

INSERT INTO request_log_layout (singleton) VALUES (1);

-- fastllm-migration: 0067_request_log_retention.sql
CREATE TABLE request_log_retention (
    singleton INTEGER NOT NULL PRIMARY KEY CHECK (singleton = 1),
    retired_before INTEGER
);

INSERT INTO request_log_retention (singleton) VALUES (1);

-- fastllm-migration: 0068_request_log_outbox.sql
ALTER TABLE relay_reconciliation ADD COLUMN outbox_log_id INTEGER;

CREATE TABLE request_log_outbox (
    event_id TEXT NOT NULL PRIMARY KEY,
    operation_id TEXT NOT NULL,
    event_version INTEGER NOT NULL CHECK (event_version IN (1, 2)),
    schema_version INTEGER NOT NULL,
    log_id INTEGER NOT NULL,
    payload TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    available_at INTEGER NOT NULL,
    lease_token TEXT,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    UNIQUE (operation_id, event_version)
);

CREATE INDEX request_log_outbox_ready ON request_log_outbox (available_at, event_id);

-- fastllm-migration: 0069_request_log_delivery.sql
CREATE TABLE request_log_delivery_identity (
    singleton INTEGER NOT NULL PRIMARY KEY CHECK (singleton = 1),
    database_id TEXT
);

INSERT INTO request_log_delivery_identity (singleton) VALUES (1);

CREATE TABLE request_log_applied_events (
    operation_id TEXT NOT NULL PRIMARY KEY,
    source_database_id TEXT NOT NULL,
    log_id INTEGER NOT NULL UNIQUE,
    event_version INTEGER NOT NULL CHECK (event_version IN (0, 1, 2)),
    event_id TEXT UNIQUE,
    recovery_payload TEXT,
    CHECK ((event_version = 0 AND event_id IS NULL AND recovery_payload IS NULL)
        OR (event_version = 1 AND event_id IS NOT NULL AND recovery_payload IS NOT NULL)
        OR (event_version = 2 AND event_id IS NOT NULL AND recovery_payload IS NULL))
);

-- fastllm-migration: 0070_request_log_delivery_binding.sql
ALTER TABLE request_log_delivery_identity ADD COLUMN peer_database_id TEXT;
ALTER TABLE request_log_delivery_identity ADD COLUMN delivery_role TEXT
    CHECK (delivery_role IN ('source', 'target'));

-- fastllm-migration: 0071_request_log_outbox_capacity.sql
CREATE TABLE request_log_outbox_capacity (
    singleton INTEGER NOT NULL PRIMARY KEY CHECK (singleton = 1),
    slot_limit INTEGER NOT NULL CHECK (slot_limit >= 2),
    slots_used INTEGER NOT NULL CHECK (slots_used >= 0)
);

CREATE TABLE request_log_outbox_reservations (
    operation_id TEXT NOT NULL PRIMARY KEY,
    slots INTEGER NOT NULL CHECK (slots IN (1, 2))
);

INSERT INTO request_log_outbox_reservations (operation_id, slots)
SELECT operation_id, 1 FROM relay_reconciliation WHERE outbox_log_id IS NOT NULL;

INSERT INTO request_log_outbox_capacity (singleton, slot_limit, slots_used)
SELECT 1, 100000,
    (SELECT COUNT(*) FROM request_log_outbox) +
    (SELECT COUNT(*) FROM request_log_outbox_reservations);

-- fastllm-migration: 0072_request_log_history_import.sql
CREATE TABLE request_log_history_import (
    singleton INTEGER NOT NULL PRIMARY KEY CHECK (singleton = 1),
    source_last_id INTEGER NOT NULL,
    source_retired_before INTEGER,
    verified BOOLEAN NOT NULL DEFAULT FALSE
);

-- fastllm-migration: 0073_request_log_imported_recoveries.sql
ALTER TABLE request_log_history_import ADD COLUMN delivery_enabled BOOLEAN NOT NULL DEFAULT FALSE;
UPDATE request_log_history_import SET verified = FALSE;

CREATE TABLE request_log_imported_recoveries (
    operation_id TEXT NOT NULL PRIMARY KEY,
    hour INTEGER NOT NULL,
    model TEXT NOT NULL,
    user_id INTEGER NOT NULL,
    log_id INTEGER
);

-- fastllm-migration: 0074_request_log_cutover.sql
ALTER TABLE request_log_delivery_identity ADD COLUMN outbox_active BOOLEAN NOT NULL DEFAULT FALSE;

CREATE TABLE request_spend_edges (
    created_at INTEGER NOT NULL,
    operation_id TEXT,
    user_id INTEGER NOT NULL,
    member_id INTEGER NOT NULL,
    model TEXT NOT NULL,
    project_id INTEGER NOT NULL,
    org_id INTEGER NOT NULL,
    failed INTEGER NOT NULL,
    cost INTEGER NOT NULL,
    input_tokens INTEGER NOT NULL,
    output_tokens INTEGER NOT NULL
);

CREATE INDEX request_spend_edges_by_time ON request_spend_edges (created_at);
CREATE UNIQUE INDEX request_spend_edges_operation ON request_spend_edges (operation_id);

-- fastllm-migration: 0075_request_log_outbox_monitoring.sql
ALTER TABLE request_log_outbox ADD COLUMN payload_bytes INTEGER
    GENERATED ALWAYS AS (length(CAST(payload AS BLOB))) VIRTUAL;
ALTER TABLE request_log_outbox ADD COLUMN last_failed_at INTEGER;

CREATE INDEX request_log_outbox_created ON request_log_outbox (created_at, event_id, payload_bytes);

-- fastllm-migration: 0076_request_log_hourly_refresh.sql
ALTER TABLE request_log_delivery_identity
    ADD COLUMN hourly_refresh_until BIGINT NOT NULL DEFAULT 0;

-- fastllm-migration: 0077_retrieval_protocols.sql
-- Widen the existing CHECK without rebuilding the upstreams table and
-- its foreign keys, indexes and sync triggers. Reload the schema on this
-- connection immediately, including for connection pools that stay open.
PRAGMA writable_schema = ON;
UPDATE sqlite_schema
SET sql = replace(sql,
    'CHECK (protocol IN (''openai_chat'', ''openai_responses'', ''anthropic'', ''gemini''))',
    'CHECK (protocol IN (''openai_chat'', ''openai_responses'', ''anthropic'', ''gemini'', ''openai_embeddings'', ''rerank''))')
WHERE type = 'table' AND name = 'upstreams';
PRAGMA writable_schema = RESET;

-- fastllm-migration: 0078_wallet.sql
CREATE TABLE balance_entries (
    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
    id VARCHAR(36) NOT NULL UNIQUE,
    account_id INTEGER NOT NULL,
    source VARCHAR(32) NOT NULL,
    amount INTEGER NOT NULL,
    balance_after INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE INDEX balance_entries_by_account ON balance_entries (account_id, sequence);

CREATE TABLE redeem_codes (
    id VARCHAR(36) PRIMARY KEY NOT NULL,
    code_hash VARCHAR(64) NOT NULL UNIQUE,
    hint VARCHAR(32) NOT NULL,
    amount INTEGER NOT NULL CHECK (amount > 0),
    created_at INTEGER NOT NULL,
    expires_at INTEGER,
    revoked_at INTEGER,
    redeemed_at INTEGER,
    redeemed_by INTEGER
);

CREATE INDEX redeem_codes_by_created_at ON redeem_codes (created_at, id);

-- fastllm-migration: 0079_payment_orders.sql
CREATE TABLE payment_orders (
    id VARCHAR(36) PRIMARY KEY NOT NULL,
    request_id VARCHAR(36) NOT NULL,
    account_id INTEGER NOT NULL,
    amount_cents INTEGER NOT NULL CHECK (amount_cents BETWEEN 50 AND 99999999),
    currency VARCHAR(3) NOT NULL CHECK (currency = 'usd'),
    status VARCHAR(16) NOT NULL CHECK (status IN ('pending', 'credited', 'expired')),
    stripe_session VARCHAR(255) UNIQUE,
    checkout_url TEXT,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    credited_at INTEGER,
    UNIQUE (account_id, request_id)
);

CREATE INDEX payment_orders_by_account ON payment_orders (account_id, created_at, id);

-- fastllm-migration: 0080_top_up_packages.sql
CREATE TABLE top_up_packages (
    id VARCHAR(36) PRIMARY KEY NOT NULL,
    name VARCHAR(80) NOT NULL,
    price_cents INTEGER NOT NULL CHECK (price_cents BETWEEN 50 AND 99999999),
    credit_amount INTEGER NOT NULL CHECK (credit_amount BETWEEN 1 AND 9007199254740991),
    enabled INTEGER NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1
);

ALTER TABLE payment_orders ADD COLUMN package_id VARCHAR(36);
ALTER TABLE payment_orders ADD COLUMN package_revision INTEGER;
ALTER TABLE payment_orders ADD COLUMN package_name VARCHAR(80);
ALTER TABLE payment_orders ADD COLUMN credit_amount INTEGER CHECK (credit_amount > 0);

-- fastllm-migration: 0081_timed_usage_credit.sql
ALTER TABLE top_up_packages ADD COLUMN valid_days INTEGER;
ALTER TABLE top_up_packages ADD COLUMN wallet_fallback INTEGER;
ALTER TABLE payment_orders ADD COLUMN valid_days INTEGER;
ALTER TABLE payment_orders ADD COLUMN wallet_fallback INTEGER;

CREATE TABLE usage_passes (
    id VARCHAR(36) PRIMARY KEY NOT NULL,
    account_id INTEGER NOT NULL,
    name VARCHAR(80) NOT NULL,
    credit_amount INTEGER NOT NULL CHECK (credit_amount > 0),
    remaining INTEGER NOT NULL CHECK (remaining >= 0),
    wallet_fallback INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);
CREATE INDEX usage_passes_account ON usage_passes (account_id, expires_at);
CREATE INDEX usage_passes_expiry ON usage_passes (expires_at);

CREATE TABLE usage_pass_holds (
    request_id VARCHAR(80) PRIMARY KEY NOT NULL,
    pass_id VARCHAR(36) NOT NULL,
    amount INTEGER NOT NULL CHECK (amount >= 0),
    wallet_fallback INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE INDEX usage_pass_holds_pass ON usage_pass_holds (pass_id, request_id);
CREATE INDEX usage_pass_holds_created ON usage_pass_holds (created_at);

-- fastllm-migration: 0082_usage_windows_and_subscriptions.sql
ALTER TABLE top_up_packages ADD COLUMN quota_reset VARCHAR(8);
ALTER TABLE top_up_packages ADD COLUMN auto_renew INTEGER;
ALTER TABLE payment_orders ADD COLUMN quota_reset VARCHAR(8);
ALTER TABLE payment_orders ADD COLUMN auto_renew INTEGER;
ALTER TABLE usage_passes ADD COLUMN starts_at INTEGER NOT NULL DEFAULT 0;
ALTER TABLE usage_passes ADD COLUMN quota_reset VARCHAR(8);
ALTER TABLE usage_pass_holds ADD COLUMN window_start INTEGER NOT NULL DEFAULT 0;

CREATE TABLE usage_pass_windows (
    pass_id VARCHAR(36) NOT NULL,
    window_start INTEGER NOT NULL,
    remaining INTEGER NOT NULL CHECK (remaining >= 0),
    PRIMARY KEY (pass_id, window_start)
);

CREATE TABLE wallet_subscriptions (
    order_id VARCHAR(36) PRIMARY KEY NOT NULL,
    account_id INTEGER NOT NULL,
    stripe_id VARCHAR(255) NOT NULL UNIQUE,
    status VARCHAR(32) NOT NULL,
    cancel_at_period_end INTEGER NOT NULL,
    paid_through INTEGER NOT NULL DEFAULT 0,
    failed_since INTEGER
);
CREATE INDEX wallet_subscriptions_account ON wallet_subscriptions (account_id, order_id);

CREATE TABLE wallet_subscription_invoices (
    stripe_invoice VARCHAR(255) PRIMARY KEY NOT NULL,
    stripe_subscription VARCHAR(255) NOT NULL,
    pass_id VARCHAR(36) NOT NULL UNIQUE,
    period_start INTEGER NOT NULL,
    period_end INTEGER NOT NULL,
    UNIQUE (stripe_subscription, period_start)
);

-- fastllm-migration: 0083_payment_provider_and_reconciliation.sql
ALTER TABLE payment_orders ADD COLUMN provider VARCHAR(32) NOT NULL DEFAULT 'stripe';
ALTER TABLE payment_orders ADD COLUMN provider_reference VARCHAR(255);
ALTER TABLE payment_orders ADD COLUMN reconcile_after INTEGER NOT NULL DEFAULT 0;
CREATE UNIQUE INDEX payment_orders_provider_reference ON payment_orders (provider, provider_reference);
CREATE INDEX payment_orders_reconcile ON payment_orders (provider, status, reconcile_after, id);

-- fastllm-migration: 0084_wallet_refunds.sql
CREATE TABLE wallet_refunds (
    order_id VARCHAR(36) PRIMARY KEY NOT NULL,
    payment_intent VARCHAR(255) NOT NULL UNIQUE,
    provider_reference VARCHAR(255) UNIQUE,
    status VARCHAR(16) NOT NULL CHECK (status IN ('pending', 'succeeded', 'failed')),
    created_at INTEGER NOT NULL,
    reconcile_after INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX wallet_refunds_reconcile ON wallet_refunds (status, reconcile_after, order_id);

-- fastllm-migration: 0085_epay_cny_checkout.sql
ALTER TABLE top_up_packages ADD COLUMN price_cny_cents INTEGER CHECK (price_cny_cents BETWEEN 1 AND 99999999);
ALTER TABLE payment_orders ADD COLUMN charge_cny_cents INTEGER CHECK (charge_cny_cents BETWEEN 1 AND 99999999);
ALTER TABLE payment_orders ADD COLUMN payment_method VARCHAR(16) NOT NULL DEFAULT 'stripe';
ALTER TABLE payment_orders ADD COLUMN provider_merchant VARCHAR(128);

-- fastllm-migration: 0086_payment_operations.sql
ALTER TABLE payment_orders ADD COLUMN confirmed_at INTEGER;
ALTER TABLE wallet_refunds ADD COLUMN submitted_at INTEGER;
ALTER TABLE wallet_refunds ADD COLUMN resolved_at INTEGER;
ALTER TABLE wallet_refunds ADD COLUMN resolution_evidence VARCHAR(240);
ALTER TABLE wallet_subscription_invoices ADD COLUMN paid_at INTEGER;
CREATE INDEX payment_orders_operations ON payment_orders (created_at, id);
CREATE INDEX payment_orders_confirmed ON payment_orders (confirmed_at);
CREATE INDEX wallet_refunds_resolved ON wallet_refunds (resolved_at);
CREATE INDEX wallet_subscription_invoices_paid ON wallet_subscription_invoices (paid_at);

-- fastllm-migration: 0087_price_catalog.sql
CREATE TABLE price_catalog_versions (
    version VARCHAR(64) PRIMARY KEY,
    source_date VARCHAR(10) NOT NULL,
    etag VARCHAR(512)
);
CREATE TABLE price_catalog_models (
    version VARCHAR(64) NOT NULL REFERENCES price_catalog_versions(version) ON DELETE CASCADE,
    model VARCHAR(255) NOT NULL,
    entry TEXT NOT NULL,
    PRIMARY KEY (version, model)
);
CREATE TABLE price_catalog_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    generation INTEGER NOT NULL DEFAULT 0,
    active_version VARCHAR(64) REFERENCES price_catalog_versions(version),
    previous_version VARCHAR(64) REFERENCES price_catalog_versions(version)
);
INSERT INTO price_catalog_state (id) VALUES (1);

-- fastllm-migration: 0088_image_token_prices.sql
ALTER TABLE model_prices ADD COLUMN input_image INTEGER CHECK (input_image >= 0);
ALTER TABLE model_prices ADD COLUMN output_image INTEGER CHECK (output_image >= 0);
ALTER TABLE model_prices ADD COLUMN cache_read_image INTEGER CHECK (cache_read_image >= 0);
ALTER TABLE model_price_tiers ADD COLUMN input_image INTEGER CHECK (input_image >= 0);
ALTER TABLE model_price_tiers ADD COLUMN output_image INTEGER CHECK (output_image >= 0);
ALTER TABLE model_price_tiers ADD COLUMN cache_read_image INTEGER CHECK (cache_read_image >= 0);
ALTER TABLE model_service_tiers ADD COLUMN input_image INTEGER CHECK (input_image >= 0);
ALTER TABLE model_service_tiers ADD COLUMN output_image INTEGER CHECK (output_image >= 0);
ALTER TABLE model_service_tiers ADD COLUMN cache_read_image INTEGER CHECK (cache_read_image >= 0);

-- fastllm-migration: 0089_price_catalog_sync.sql
ALTER TABLE price_catalog_state ADD COLUMN synced_generation INTEGER NOT NULL DEFAULT 0;
ALTER TABLE price_catalog_state ADD COLUMN synced_at INTEGER NOT NULL DEFAULT 0;
ALTER TABLE price_catalog_state ADD COLUMN synced_etag VARCHAR(512);
ALTER TABLE price_catalog_state ADD COLUMN synced_publication TEXT;

-- fastllm-migration: 0090_web_fetch_logs.sql
ALTER TABLE request_logs ADD COLUMN web_fetches INTEGER NOT NULL DEFAULT 0;
ALTER TABLE request_logs ADD COLUMN client_web_fetches INTEGER NOT NULL DEFAULT 0;
ALTER TABLE request_logs ADD COLUMN client_agent TEXT;

-- fastllm-migration: 0091_request_log_currency.sql
ALTER TABLE request_logs ADD COLUMN original_charge TEXT;

-- fastllm-migration: 0092_group_settings.sql
ALTER TABLE "groups" ADD COLUMN settings TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(settings) AND json_type(settings) = 'object');

-- fastllm-migration: 0093_request_log_approvals.sql
ALTER TABLE request_logs ADD COLUMN approval_id TEXT;
CREATE TABLE request_log_approvals (
    id VARCHAR(36) PRIMARY KEY,
    created_at INTEGER NOT NULL,
    summary TEXT NOT NULL
);
CREATE INDEX request_log_approvals_by_created ON request_log_approvals (created_at, id);

-- fastllm-migration: 0094_request_log_user_agent.sql
ALTER TABLE request_logs ADD COLUMN user_agent TEXT;
ALTER TABLE request_logs ADD COLUMN client_hint TEXT;

-- fastllm-migration: 0095_request_log_route.sql
ALTER TABLE request_logs ADD COLUMN route_groups TEXT;
ALTER TABLE request_logs ADD COLUMN route_trace TEXT;
