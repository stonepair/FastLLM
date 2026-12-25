-- fastllm-migration: 0001_baseline.sql
-- no-transaction

-- FastLLM schema at SQLite migration 0061, using native database types and constraints.

CREATE TABLE upstream_models (
    upstream_id BIGINT NOT NULL,
    model VARCHAR(255) NOT NULL,
    upstream_model TEXT,
    PRIMARY KEY (upstream_id, model)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE admin_logins (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    family VARCHAR(255) NOT NULL UNIQUE,
    subject VARBINARY(32) NOT NULL,
    current_hash BINARY(32) NOT NULL UNIQUE,
    previous_hash BINARY(32) UNIQUE,
    rotated_at BIGINT,
    created_at BIGINT NOT NULL DEFAULT (UNIX_TIMESTAMP()),
    expires_at BIGINT NOT NULL,
    family_expires_at BIGINT NOT NULL,
    revoked_at BIGINT,
    ip TEXT,
    user_agent TEXT
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE upstreams (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    uid VARCHAR(36) NOT NULL UNIQUE CHECK (char_length(uid) = 36),
    name VARCHAR(255) NOT NULL UNIQUE,
    protocol TEXT NOT NULL CHECK (protocol IN ('openai_chat', 'openai_responses', 'anthropic', 'gemini')),
    provider TEXT NOT NULL DEFAULT ('generic'),
    base_url TEXT NOT NULL CHECK (base_url LIKE 'http://%' OR base_url LIKE 'https://%'),
    proxy TEXT,
    enabled BOOLEAN NOT NULL DEFAULT TRUE CHECK (enabled IN (0, 1)),
    settings TEXT NOT NULL DEFAULT ('{}') CHECK (json_valid(settings) AND json_type(settings) = 'OBJECT'),
    remark TEXT,
    created_at BIGINT NOT NULL DEFAULT (UNIX_TIMESTAMP()),
    updated_at BIGINT NOT NULL DEFAULT (UNIX_TIMESTAMP()),
    sid VARCHAR(32),
    cost_ratio_ppm BIGINT NOT NULL DEFAULT 1000000 CHECK (cost_ratio_ppm >= 0),
    origin_supplier_id BIGINT,
    sync_rev BIGINT NOT NULL DEFAULT 0,
    origin_gone_at BIGINT
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE upstream_keys (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    upstream_id BIGINT NOT NULL,
    secret LONGBLOB NOT NULL,
    hint TEXT NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT TRUE CHECK (enabled IN (0, 1)),
    created_at BIGINT NOT NULL DEFAULT (UNIX_TIMESTAMP())
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE api_keys (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    name VARCHAR(255) NOT NULL CHECK (char_length(name) BETWEEN 1 AND 100),
    token_hash BINARY(32) NOT NULL UNIQUE,
    hint TEXT NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT TRUE CHECK (enabled IN (0, 1)),
    expires_at BIGINT,
    created_at BIGINT NOT NULL DEFAULT (UNIX_TIMESTAMP()),
    last_used_at BIGINT,
    scope TEXT NOT NULL DEFAULT ('all') CHECK (scope IN ('all', 'groups')),
    user_id BIGINT NOT NULL,
    spend_limit BIGINT CHECK (spend_limit IS NULL OR spend_limit >= 0),
    spent BIGINT NOT NULL DEFAULT 0,
    rpm_limit BIGINT CHECK (rpm_limit IS NULL OR rpm_limit > 0),
    period TEXT CHECK (period IS NULL OR period IN ('day', 'week', 'month')),
    period_quota BIGINT CHECK (period_quota IS NULL OR period_quota >= 0),
    period_spent BIGINT NOT NULL DEFAULT 0,
    period_start BIGINT NOT NULL DEFAULT 0,
    member_id BIGINT,
    tpm_limit BIGINT CHECK (tpm_limit IS NULL OR tpm_limit > 0),
    secret LONGBLOB,
    sid VARCHAR(32),
    project_id BIGINT
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE `groups` (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    uid VARCHAR(36) NOT NULL UNIQUE CHECK (char_length(uid) = 36),
    name VARCHAR(255) NOT NULL UNIQUE CHECK (char_length(name) BETWEEN 1 AND 64),
    description TEXT,
    created_at BIGINT NOT NULL DEFAULT (UNIX_TIMESTAMP()),
    price_ratio BIGINT NOT NULL DEFAULT 1000000 CHECK (price_ratio >= 0),
    sid VARCHAR(32),
    visibility TEXT NOT NULL DEFAULT ('private') CHECK (visibility IN ('public', 'private'))
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE group_members (
    group_id BIGINT NOT NULL,
    upstream_id BIGINT NOT NULL,
    priority BIGINT NOT NULL DEFAULT 0,
    weight BIGINT NOT NULL DEFAULT 1 CHECK (weight >= 0),
    PRIMARY KEY (group_id, upstream_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE api_key_groups (
    api_key_id BIGINT NOT NULL,
    group_id BIGINT NOT NULL,
    PRIMARY KEY (api_key_id, group_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE request_logs (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    created_at BIGINT NOT NULL,
    api_key_id BIGINT,
    upstream_id BIGINT,
    upstream_name TEXT,
    model VARCHAR(255) NOT NULL,
    protocol TEXT NOT NULL,
    upstream_protocol TEXT,
    status BIGINT NOT NULL,
    outcome TEXT NOT NULL,
    stream BOOLEAN NOT NULL CHECK (stream IN (0, 1)),
    attempts BIGINT NOT NULL DEFAULT 0,
    hops BIGINT NOT NULL DEFAULT 1,
    first_byte_ms BIGINT,
    duration_ms BIGINT NOT NULL,
    input_tokens BIGINT NOT NULL DEFAULT 0,
    cache_read_tokens BIGINT NOT NULL DEFAULT 0,
    cache_write_tokens BIGINT NOT NULL DEFAULT 0,
    output_tokens BIGINT NOT NULL DEFAULT 0,
    reasoning_tokens BIGINT NOT NULL DEFAULT 0,
    user_id BIGINT,
    cost BIGINT,
    usage_estimated BOOLEAN NOT NULL DEFAULT FALSE CHECK (usage_estimated IN (0, 1)),
    cache_write_long_tokens BIGINT NOT NULL DEFAULT 0,
    service_tier VARCHAR(24),
    audio_input_tokens BIGINT NOT NULL DEFAULT 0,
    audio_output_tokens BIGINT NOT NULL DEFAULT 0,
    web_searches BIGINT NOT NULL DEFAULT 0,
    member_id BIGINT,
    overhead_us BIGINT,
    request_id VARCHAR(255),
    origin TEXT NOT NULL DEFAULT ('client') CHECK (origin IN ('client', 'test', 'probe')),
    project_id BIGINT,
    upstream_cost_ratio_ppm BIGINT,
    upstream_cost BIGINT,
    org_id BIGINT,
    operation_id VARCHAR(128)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE users (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    name VARCHAR(255) NOT NULL UNIQUE CHECK (char_length(name) BETWEEN 1 AND 64),
    role TEXT NOT NULL DEFAULT ('user') CHECK (role IN ('admin', 'user')),
    enabled BOOLEAN NOT NULL DEFAULT TRUE CHECK (enabled IN (0, 1)),
    balance BIGINT NOT NULL DEFAULT 0,
    spent BIGINT NOT NULL DEFAULT 0,
    created_at BIGINT NOT NULL DEFAULT (UNIX_TIMESTAMP()),
    billing TEXT NOT NULL DEFAULT ('prepaid') CHECK (billing IN ('prepaid', 'postpaid')),
    quota BIGINT CHECK (quota IS NULL OR quota >= 0),
    period TEXT CHECK (period IS NULL OR period IN ('day', 'week', 'month')),
    period_quota BIGINT CHECK (period_quota IS NULL OR period_quota >= 0),
    period_spent BIGINT NOT NULL DEFAULT 0,
    period_start BIGINT NOT NULL DEFAULT 0,
    alert_at BIGINT NOT NULL DEFAULT 80 CHECK (alert_at BETWEEN 1 AND 100),
    remark TEXT,
    platform BOOLEAN NOT NULL DEFAULT FALSE CHECK (platform IN (0, 1)),
    rpm_limit BIGINT CHECK (rpm_limit IS NULL OR rpm_limit > 0),
    tpm_limit BIGINT CHECK (tpm_limit IS NULL OR tpm_limit > 0),
    kind VARCHAR(255) NOT NULL DEFAULT 'personal' CHECK (kind IN ('personal', 'team')),
    member_limit BIGINT CHECK (member_limit IS NULL OR member_limit > 0),
    admin_id BIGINT,
    org_id BIGINT,
    sid VARCHAR(32),
    platform_guard TINYINT GENERATED ALWAYS AS (CASE WHEN platform THEN 1 ELSE NULL END) STORED
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE model_prices (
    model VARCHAR(255) PRIMARY KEY,
    input BIGINT NOT NULL DEFAULT 0 CHECK (input >= 0),
    output BIGINT NOT NULL DEFAULT 0 CHECK (output >= 0),
    cache_read BIGINT CHECK (cache_read IS NULL OR cache_read >= 0),
    cache_write BIGINT CHECK (cache_write IS NULL OR cache_write >= 0),
    per_request BIGINT NOT NULL DEFAULT 0 CHECK (per_request >= 0),
    updated_at BIGINT NOT NULL DEFAULT (UNIX_TIMESTAMP()),
    cache_write_long BIGINT CHECK (cache_write_long IS NULL OR cache_write_long >= 0),
    fast_ratio BIGINT CHECK (fast_ratio IS NULL OR fast_ratio > 0),
    input_audio BIGINT CHECK (input_audio IS NULL OR input_audio >= 0),
    output_audio BIGINT CHECK (output_audio IS NULL OR output_audio >= 0),
    cache_read_audio BIGINT CHECK (cache_read_audio IS NULL OR cache_read_audio >= 0),
    reasoning BIGINT CHECK (reasoning IS NULL OR reasoning >= 0),
    web_search BIGINT CHECK (web_search IS NULL OR web_search >= 0),
    web_search_per_request BOOLEAN NOT NULL DEFAULT FALSE CHECK (web_search_per_request IN (0, 1))
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE model_service_tiers (
    model VARCHAR(255) NOT NULL,
    tier VARCHAR(24) NOT NULL CHECK (tier IN ('flex', 'priority', 'ultrafast')),
    input BIGINT NOT NULL CHECK (input >= 0),
    output BIGINT NOT NULL CHECK (output >= 0),
    cache_read BIGINT CHECK (cache_read IS NULL OR cache_read >= 0),
    cache_write BIGINT CHECK (cache_write IS NULL OR cache_write >= 0),
    cache_write_long BIGINT CHECK (cache_write_long IS NULL OR cache_write_long >= 0),
    input_audio BIGINT CHECK (input_audio IS NULL OR input_audio >= 0),
    output_audio BIGINT CHECK (output_audio IS NULL OR output_audio >= 0),
    cache_read_audio BIGINT CHECK (cache_read_audio IS NULL OR cache_read_audio >= 0),
    reasoning BIGINT CHECK (reasoning IS NULL OR reasoning >= 0),
    PRIMARY KEY (model, tier)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE model_price_tiers (
    model VARCHAR(255) NOT NULL,
    service_tier VARCHAR(24) NOT NULL DEFAULT '' CHECK (service_tier IN ('', 'flex', 'priority', 'ultrafast')),
    above_tokens BIGINT NOT NULL CHECK (above_tokens > 0),
    input BIGINT NOT NULL CHECK (input >= 0),
    output BIGINT NOT NULL CHECK (output >= 0),
    cache_read BIGINT CHECK (cache_read IS NULL OR cache_read >= 0),
    cache_write BIGINT CHECK (cache_write IS NULL OR cache_write >= 0),
    cache_write_long BIGINT CHECK (cache_write_long IS NULL OR cache_write_long >= 0),
    input_audio BIGINT CHECK (input_audio IS NULL OR input_audio >= 0),
    output_audio BIGINT CHECK (output_audio IS NULL OR output_audio >= 0),
    cache_read_audio BIGINT CHECK (cache_read_audio IS NULL OR cache_read_audio >= 0),
    reasoning BIGINT CHECK (reasoning IS NULL OR reasoning >= 0),
    PRIMARY KEY (model, service_tier, above_tokens)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE account_groups (
    account_id BIGINT NOT NULL,
    group_id BIGINT NOT NULL,
    price_ratio BIGINT CHECK (price_ratio IS NULL OR price_ratio >= 0),
    PRIMARY KEY (account_id, group_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE account_tags (
    account_id BIGINT NOT NULL,
    `key` VARCHAR(191) NOT NULL CHECK (char_length(`key`) BETWEEN 1 AND 32),
    value VARCHAR(255) NOT NULL CHECK (char_length(value) BETWEEN 1 AND 64),
    PRIMARY KEY (account_id, `key`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE upstream_tags (
    upstream_id BIGINT NOT NULL,
    `key` VARCHAR(191) NOT NULL CHECK (char_length(`key`) BETWEEN 1 AND 32),
    value VARCHAR(255) NOT NULL CHECK (char_length(value) BETWEEN 1 AND 64),
    PRIMARY KEY (upstream_id, `key`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE audit_log (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    created_at BIGINT NOT NULL,
    actor TEXT NOT NULL CHECK (actor IN ('admin_token', 'session', 'access_token', 'cli', 'anonymous')),
    actor_detail TEXT,
    ip TEXT,
    action TEXT NOT NULL,
    object_type VARCHAR(64) NOT NULL,
    object_id BIGINT,
    `before` TEXT CHECK (`before` IS NULL OR json_valid(`before`)),
    `after` TEXT CHECK (`after` IS NULL OR json_valid(`after`)),
    source TEXT NOT NULL DEFAULT ('unknown') CHECK (source IN ('web', 'cli', 'api', 'unknown')),
    client TEXT,
    changes TEXT CHECK (changes IS NULL OR json_valid(changes)),
    member_id BIGINT,
    member_name TEXT
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE settlements (
    id VARCHAR(255) PRIMARY KEY,
    applied_at BIGINT NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE identities (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    username VARCHAR(255) NOT NULL CHECK (char_length(username) BETWEEN 2 AND 64),
    display_name TEXT,
    password_hash TEXT NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT TRUE CHECK (enabled IN (0, 1)),
    created_at BIGINT NOT NULL DEFAULT (UNIX_TIMESTAMP()),
    last_login_at BIGINT
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE members (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    identity_id BIGINT NOT NULL,
    account_id BIGINT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('owner', 'operator', 'viewer', 'admin', 'member')),
    enabled BOOLEAN NOT NULL DEFAULT TRUE CHECK (enabled IN (0, 1)),
    quota BIGINT CHECK (quota IS NULL OR quota >= 0),
    spent BIGINT NOT NULL DEFAULT 0,
    period TEXT CHECK (period IS NULL OR period IN ('day', 'week', 'month')),
    period_quota BIGINT CHECK (period_quota IS NULL OR period_quota >= 0),
    period_spent BIGINT NOT NULL DEFAULT 0,
    period_start BIGINT NOT NULL DEFAULT 0,
    created_at BIGINT NOT NULL DEFAULT (UNIX_TIMESTAMP())
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE access_tokens (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    member_id BIGINT NOT NULL,
    name VARCHAR(255) NOT NULL CHECK (char_length(name) BETWEEN 1 AND 100),
    token_hash BINARY(32) NOT NULL UNIQUE,
    hint TEXT NOT NULL,
    scopes TEXT NOT NULL,
    expires_at BIGINT,
    created_at BIGINT NOT NULL DEFAULT (UNIX_TIMESTAMP()),
    last_used_at BIGINT
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE invites (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    account_id BIGINT NOT NULL,
    code_hash BINARY(32) NOT NULL UNIQUE,
    role TEXT NOT NULL CHECK (role IN ('owner', 'admin', 'member', 'viewer')),
    invited_by BIGINT,
    quota BIGINT CHECK (quota IS NULL OR quota >= 0),
    period TEXT CHECK (period IS NULL OR period IN ('day', 'week', 'month')),
    period_quota BIGINT CHECK (period_quota IS NULL OR period_quota >= 0),
    created_at BIGINT NOT NULL DEFAULT (UNIX_TIMESTAMP()),
    expires_at BIGINT NOT NULL,
    used_at BIGINT,
    used_by BIGINT
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE hourly_usage (
    hour BIGINT NOT NULL,
    model VARCHAR(255) NOT NULL,
    user_id BIGINT NOT NULL DEFAULT 0,
    requests BIGINT NOT NULL DEFAULT 0,
    failed BIGINT NOT NULL DEFAULT 0,
    input_tokens BIGINT NOT NULL DEFAULT 0,
    output_tokens BIGINT NOT NULL DEFAULT 0,
    other_tokens BIGINT NOT NULL DEFAULT 0,
    cost BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (hour, model, user_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE platform_settings (
    `key` VARCHAR(191) PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at BIGINT NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE account_settings (
    account_id BIGINT NOT NULL,
    `key` VARCHAR(191) NOT NULL,
    value TEXT NOT NULL,
    updated_at BIGINT NOT NULL,
    PRIMARY KEY (account_id, `key`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE identity_settings (
    identity_id BIGINT NOT NULL,
    `key` VARCHAR(191) NOT NULL,
    value TEXT NOT NULL,
    updated_at BIGINT NOT NULL,
    PRIMARY KEY (identity_id, `key`)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE group_model_order (
    group_id BIGINT NOT NULL,
    model VARCHAR(255) NOT NULL CHECK (char_length(model) BETWEEN 1 AND 255),
    upstream_id BIGINT NOT NULL,
    priority BIGINT NOT NULL DEFAULT 0,
    weight BIGINT NOT NULL DEFAULT 1 CHECK (weight >= 0),
    PRIMARY KEY (group_id, model, upstream_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE group_disabled_models (
    group_id BIGINT NOT NULL,
    model VARCHAR(255) NOT NULL CHECK (char_length(model) BETWEEN 1 AND 255),
    PRIMARY KEY (group_id, model)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE organizations (
    id BIGINT PRIMARY KEY,
    name VARCHAR(255) NOT NULL UNIQUE COLLATE utf8mb4_0900_as_ci,
    remark TEXT,
    created_at BIGINT NOT NULL DEFAULT (UNIX_TIMESTAMP()),
    founding_team_id BIGINT,
    sid VARCHAR(32)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE org_admins (
    org_id BIGINT NOT NULL,
    identity_id BIGINT NOT NULL,
    created_at BIGINT NOT NULL DEFAULT (UNIX_TIMESTAMP()),
    PRIMARY KEY (org_id, identity_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE projects (
    id BIGINT PRIMARY KEY,
    org_id BIGINT NOT NULL,
    name VARCHAR(255) NOT NULL COLLATE utf8mb4_0900_as_ci,
    description TEXT,
    metadata TEXT NOT NULL DEFAULT ('{}'),
    enabled BOOLEAN NOT NULL DEFAULT TRUE CHECK (enabled IN (0, 1)),
    quota BIGINT CHECK (quota IS NULL OR quota >= 0),
    period TEXT CHECK (period IS NULL OR period IN ('day', 'week', 'month')),
    period_quota BIGINT CHECK (period_quota IS NULL OR period_quota >= 0),
    spent BIGINT NOT NULL DEFAULT 0,
    period_spent BIGINT NOT NULL DEFAULT 0,
    period_start BIGINT NOT NULL DEFAULT 0,
    rpm_limit BIGINT CHECK (rpm_limit IS NULL OR rpm_limit > 0),
    tpm_limit BIGINT CHECK (tpm_limit IS NULL OR tpm_limit > 0),
    created_at BIGINT NOT NULL DEFAULT (UNIX_TIMESTAMP()),
    sid VARCHAR(32),
    UNIQUE (org_id, name)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE project_models (
    project_id BIGINT NOT NULL,
    model VARCHAR(255) NOT NULL,
    PRIMARY KEY (project_id, model)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE project_model_limits (
    project_id BIGINT NOT NULL,
    model VARCHAR(255) NOT NULL,
    rpm_limit BIGINT CHECK (rpm_limit IS NULL OR rpm_limit > 0),
    tpm_limit BIGINT CHECK (tpm_limit IS NULL OR tpm_limit > 0),
    PRIMARY KEY (project_id, model)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE project_teams (
    project_id BIGINT NOT NULL,
    account_id BIGINT NOT NULL,
    created_at BIGINT NOT NULL DEFAULT (UNIX_TIMESTAMP()),
    PRIMARY KEY (project_id, account_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE collaboration_ids (
    kind VARCHAR(255) PRIMARY KEY,
    last_id BIGINT NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE org_groups (
    org_id BIGINT NOT NULL,
    group_id BIGINT NOT NULL,
    price_ratio BIGINT CHECK (price_ratio IS NULL OR price_ratio >= 0),
    PRIMARY KEY (org_id, group_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE sync_keys (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    sid VARCHAR(32) UNIQUE,
    name VARCHAR(255) NOT NULL,
    token_hash BINARY(32) NOT NULL UNIQUE,
    hint TEXT NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    expires_at BIGINT,
    created_at BIGINT NOT NULL DEFAULT (UNIX_TIMESTAMP()),
    last_used_at BIGINT
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE sync_key_groups (
    sync_key_id BIGINT NOT NULL,
    group_id BIGINT NOT NULL,
    PRIMARY KEY (sync_key_id, group_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE suppliers (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    sid VARCHAR(32) UNIQUE,
    name VARCHAR(255) NOT NULL UNIQUE COLLATE utf8mb4_0900_as_ci,
    base_url TEXT NOT NULL,
    secret LONGBLOB NOT NULL,
    hint TEXT NOT NULL,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    created_at BIGINT NOT NULL DEFAULT (UNIX_TIMESTAMP()),
    last_synced_at BIGINT,
    last_error TEXT
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE sync_counter (
    `only` BIGINT PRIMARY KEY CHECK (`only` = 1),
    rev BIGINT NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE sync_tombstones (
    group_id BIGINT NOT NULL,
    upstream_uid VARCHAR(36) NOT NULL,
    rev BIGINT NOT NULL,
    at BIGINT NOT NULL DEFAULT (UNIX_TIMESTAMP()),
    PRIMARY KEY (group_id, upstream_uid)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE group_subscriptions (
    id BIGINT AUTO_INCREMENT PRIMARY KEY,
    group_id BIGINT NOT NULL,
    supplier_id BIGINT NOT NULL,
    remote_group_uid VARCHAR(36) NOT NULL,
    remote_group_name TEXT NOT NULL,
    priority BIGINT NOT NULL,
    interval_secs BIGINT NOT NULL CHECK (interval_secs >= 60),
    `cursor` BIGINT NOT NULL DEFAULT 0,
    enabled BOOLEAN NOT NULL DEFAULT TRUE CHECK (enabled IN (0, 1)),
    last_run_at BIGINT,
    next_run_at BIGINT NOT NULL DEFAULT (UNIX_TIMESTAMP()),
    last_error TEXT,
    stopped BOOLEAN NOT NULL DEFAULT FALSE CHECK (stopped IN (0, 1)),
    created_at BIGINT NOT NULL DEFAULT (UNIX_TIMESTAMP()),
    run_version BIGINT NOT NULL DEFAULT 0,
    UNIQUE (group_id, supplier_id, remote_group_uid)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE supplier_skips (
    supplier_id BIGINT NOT NULL,
    upstream_uid VARCHAR(36) NOT NULL,
    PRIMARY KEY (supplier_id, upstream_uid)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE subscription_removed (
    subscription_id BIGINT NOT NULL,
    upstream_id BIGINT NOT NULL,
    PRIMARY KEY (subscription_id, upstream_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE runtime_versions (
    `only` BIGINT PRIMARY KEY CHECK (`only` = 1),
    auth BIGINT NOT NULL DEFAULT 0,
    subscription_routes BIGINT NOT NULL DEFAULT 0,
    routing_config BIGINT NOT NULL DEFAULT 0
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE billing_holds (
    id VARCHAR(255) PRIMARY KEY,
    account_id BIGINT NOT NULL,
    member_id BIGINT,
    project_id BIGINT,
    api_key_id BIGINT,
    amount BIGINT CHECK (amount >= 0),
    expires_at BIGINT NOT NULL,
    upstream_attempt TEXT
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE upstream_slot_leases (
    owner VARCHAR(128) PRIMARY KEY,
    upstream_id BIGINT NOT NULL,
    expires_at BIGINT NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE relay_idempotency (
    api_key_id BIGINT NOT NULL,
    key_hash VARCHAR(64) NOT NULL,
    owner VARCHAR(128) NOT NULL,
    expires_at BIGINT NOT NULL,
    PRIMARY KEY (api_key_id, key_hash)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE relay_reconciliation (
    operation_id VARCHAR(128) PRIMARY KEY,
    hour BIGINT NOT NULL,
    model VARCHAR(255) NOT NULL,
    user_id BIGINT NOT NULL,
    recovered_at BIGINT NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

ALTER TABLE upstream_models ADD FOREIGN KEY (upstream_id) REFERENCES upstreams(id) ON DELETE CASCADE;

ALTER TABLE upstreams ADD FOREIGN KEY (origin_supplier_id) REFERENCES suppliers(id) ON DELETE SET NULL;

ALTER TABLE upstream_keys ADD FOREIGN KEY (upstream_id) REFERENCES upstreams(id) ON DELETE CASCADE;

ALTER TABLE api_keys ADD FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE RESTRICT;

ALTER TABLE api_keys ADD FOREIGN KEY (member_id) REFERENCES members(id) ON DELETE SET NULL;

ALTER TABLE api_keys ADD FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE RESTRICT;

ALTER TABLE group_members ADD FOREIGN KEY (group_id) REFERENCES `groups`(id) ON DELETE CASCADE;

ALTER TABLE group_members ADD FOREIGN KEY (upstream_id) REFERENCES upstreams(id) ON DELETE CASCADE;

ALTER TABLE api_key_groups ADD FOREIGN KEY (api_key_id) REFERENCES api_keys(id) ON DELETE CASCADE;

ALTER TABLE api_key_groups ADD FOREIGN KEY (group_id) REFERENCES `groups`(id) ON DELETE CASCADE;

ALTER TABLE users ADD FOREIGN KEY (admin_id) REFERENCES identities(id) ON DELETE SET NULL;

ALTER TABLE users ADD FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE SET NULL;

ALTER TABLE model_service_tiers ADD FOREIGN KEY (model) REFERENCES model_prices(model) ON DELETE CASCADE;

ALTER TABLE model_price_tiers ADD FOREIGN KEY (model) REFERENCES model_prices(model) ON DELETE CASCADE;

ALTER TABLE account_groups ADD FOREIGN KEY (account_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE account_groups ADD FOREIGN KEY (group_id) REFERENCES `groups`(id) ON DELETE CASCADE;

ALTER TABLE account_tags ADD FOREIGN KEY (account_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE upstream_tags ADD FOREIGN KEY (upstream_id) REFERENCES upstreams(id) ON DELETE CASCADE;

ALTER TABLE members ADD FOREIGN KEY (identity_id) REFERENCES identities(id) ON DELETE CASCADE;

ALTER TABLE members ADD FOREIGN KEY (account_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE access_tokens ADD FOREIGN KEY (member_id) REFERENCES members(id) ON DELETE CASCADE;

ALTER TABLE invites ADD FOREIGN KEY (account_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE invites ADD FOREIGN KEY (invited_by) REFERENCES members(id) ON DELETE SET NULL;

ALTER TABLE invites ADD FOREIGN KEY (used_by) REFERENCES identities(id) ON DELETE SET NULL;

ALTER TABLE account_settings ADD FOREIGN KEY (account_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE identity_settings ADD FOREIGN KEY (identity_id) REFERENCES identities(id) ON DELETE CASCADE;

ALTER TABLE group_model_order ADD FOREIGN KEY (group_id) REFERENCES `groups`(id) ON DELETE CASCADE;

ALTER TABLE group_model_order ADD FOREIGN KEY (upstream_id) REFERENCES upstreams(id) ON DELETE CASCADE;

ALTER TABLE group_disabled_models ADD FOREIGN KEY (group_id) REFERENCES `groups`(id) ON DELETE CASCADE;

ALTER TABLE org_admins ADD FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE org_admins ADD FOREIGN KEY (identity_id) REFERENCES identities(id) ON DELETE CASCADE;

ALTER TABLE projects ADD FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE RESTRICT;

ALTER TABLE project_models ADD FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE project_model_limits ADD FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE project_teams ADD FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE project_teams ADD FOREIGN KEY (account_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE org_groups ADD FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE org_groups ADD FOREIGN KEY (group_id) REFERENCES `groups`(id) ON DELETE CASCADE;

ALTER TABLE sync_key_groups ADD FOREIGN KEY (sync_key_id) REFERENCES sync_keys(id) ON DELETE CASCADE;

ALTER TABLE sync_key_groups ADD FOREIGN KEY (group_id) REFERENCES `groups`(id) ON DELETE CASCADE;

ALTER TABLE group_subscriptions ADD FOREIGN KEY (group_id) REFERENCES `groups`(id) ON DELETE CASCADE;

ALTER TABLE group_subscriptions ADD FOREIGN KEY (supplier_id) REFERENCES suppliers(id) ON DELETE CASCADE;

ALTER TABLE supplier_skips ADD FOREIGN KEY (supplier_id) REFERENCES suppliers(id) ON DELETE CASCADE;

ALTER TABLE subscription_removed ADD FOREIGN KEY (subscription_id) REFERENCES group_subscriptions(id) ON DELETE CASCADE;

ALTER TABLE subscription_removed ADD FOREIGN KEY (upstream_id) REFERENCES upstreams(id) ON DELETE CASCADE;

CREATE INDEX admin_logins_family_expires ON admin_logins (family_expires_at);

CREATE INDEX api_key_groups_by_group ON api_key_groups (group_id);

CREATE INDEX request_logs_created ON request_logs (created_at);

CREATE INDEX request_logs_api_key ON request_logs (api_key_id, created_at);

CREATE INDEX request_logs_model ON request_logs (model, created_at);

CREATE INDEX api_keys_by_user ON api_keys (user_id);

CREATE INDEX request_logs_user ON request_logs (user_id, created_at);

CREATE UNIQUE INDEX users_one_platform ON users (platform_guard);

CREATE INDEX account_groups_by_group ON account_groups (group_id);

CREATE INDEX api_keys_by_member ON api_keys (member_id);

CREATE INDEX account_tags_by_key ON account_tags (`key`, value);

CREATE INDEX request_logs_member ON request_logs (member_id, created_at);

CREATE INDEX audit_log_created ON audit_log (created_at);

CREATE INDEX audit_log_object ON audit_log (object_type, object_id, created_at);

CREATE UNIQUE INDEX identities_username ON identities ((lower(username)));

CREATE UNIQUE INDEX members_one_per_account ON members (identity_id, account_id);

CREATE INDEX members_by_account ON members (account_id);

CREATE INDEX access_tokens_by_member ON access_tokens (member_id);

CREATE INDEX invites_by_account ON invites (account_id);

CREATE INDEX request_logs_request_id ON request_logs (request_id);

CREATE UNIQUE INDEX users_one_per_admin ON users (admin_id);

CREATE INDEX hourly_usage_by_user ON hourly_usage (user_id, hour);

CREATE INDEX admin_logins_subject ON admin_logins (subject);

CREATE UNIQUE INDEX api_keys_sid ON api_keys (sid);

CREATE INDEX upstream_keys_by_upstream ON upstream_keys (upstream_id);

CREATE INDEX upstream_models_by_model ON upstream_models (model);

CREATE INDEX upstream_tags_by_key ON upstream_tags (`key`, value);

CREATE INDEX group_members_by_upstream ON group_members (upstream_id);

CREATE INDEX group_model_order_by_upstream ON group_model_order (upstream_id);

CREATE INDEX request_logs_upstream ON request_logs (upstream_id, created_at);

CREATE UNIQUE INDEX upstreams_sid ON upstreams (sid);

CREATE UNIQUE INDEX groups_sid ON `groups` (sid);

CREATE INDEX users_org ON users (org_id);

CREATE INDEX org_admins_identity ON org_admins (identity_id);

CREATE INDEX project_teams_account ON project_teams (account_id);

CREATE INDEX api_keys_project ON api_keys (project_id);

CREATE INDEX request_logs_project ON request_logs (project_id, created_at);

CREATE INDEX request_logs_org_spend ON request_logs (org_id, created_at);

CREATE UNIQUE INDEX users_sid ON users (sid);

CREATE UNIQUE INDEX organizations_sid ON organizations (sid);

CREATE UNIQUE INDEX projects_sid ON projects (sid);

CREATE INDEX org_groups_group ON org_groups (group_id);

CREATE INDEX sync_key_groups_group ON sync_key_groups (group_id);

CREATE INDEX upstreams_by_sync_rev ON upstreams (sync_rev);

CREATE INDEX sync_tombstones_by_rev ON sync_tombstones (group_id, rev);

CREATE INDEX group_subscriptions_due ON group_subscriptions (next_run_at);

CREATE INDEX billing_holds_expiry ON billing_holds(expires_at);

CREATE INDEX billing_holds_account ON billing_holds(account_id);

CREATE INDEX billing_holds_member ON billing_holds(member_id);

CREATE INDEX billing_holds_project ON billing_holds(project_id);

CREATE INDEX billing_holds_api_key ON billing_holds(api_key_id);

CREATE INDEX upstream_slot_leases_by_upstream ON upstream_slot_leases(upstream_id, expires_at);

CREATE INDEX upstream_slot_leases_by_expiry ON upstream_slot_leases(expires_at);

CREATE INDEX relay_idempotency_expiry ON relay_idempotency(expires_at);

CREATE UNIQUE INDEX request_logs_operation ON request_logs(operation_id);

CREATE INDEX relay_reconciliation_age ON relay_reconciliation(recovered_at);

CREATE INDEX settlements_age ON settlements(applied_at);

CREATE UNIQUE INDEX upstream_keys_one_per_upstream ON upstream_keys (upstream_id);

CREATE VIEW effective_org_admins AS
    SELECT org_id, identity_id, created_at, 0 AS inherited FROM org_admins
    UNION ALL
    SELECT o.id, m.identity_id, greatest(o.created_at, m.created_at), 1
      FROM organizations o
      JOIN users u ON u.id = o.founding_team_id AND u.org_id = o.id AND u.enabled
      JOIN members m ON m.account_id = u.id AND m.enabled AND m.role = 'owner'
     WHERE NOT EXISTS (SELECT 1 FROM org_admins a
                        WHERE a.org_id = o.id AND a.identity_id = m.identity_id);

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

INSERT INTO sync_counter (`only`, rev) VALUES (1, 0);

INSERT INTO runtime_versions (`only`) VALUES (1);

INSERT INTO collaboration_ids (kind, last_id) VALUES ('organization', 0), ('project', 0);

CREATE TRIGGER api_keys_no_all_insert BEFORE INSERT ON api_keys FOR EACH ROW
BEGIN
    IF NEW.scope = 'all' THEN
        SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'an API key must be limited to groups';
    END IF;
END;

CREATE TRIGGER api_keys_no_all_update BEFORE UPDATE ON api_keys FOR EACH ROW
BEGIN
    IF (NOT (OLD.scope <=> NEW.scope)) AND (NEW.scope = 'all') THEN
        SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'an API key must be limited to groups';
    END IF;
END;

CREATE TRIGGER api_keys_billed_insert BEFORE INSERT ON api_keys FOR EACH ROW
BEGIN
    IF NEW.user_id IS NULL
  OR EXISTS (SELECT 1 FROM users WHERE id = NEW.user_id AND platform = TRUE) THEN
        SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'an API key must be billed to an account';
    END IF;
END;

CREATE TRIGGER api_keys_billed_update BEFORE UPDATE ON api_keys FOR EACH ROW
BEGIN
    IF (NOT (OLD.user_id <=> NEW.user_id)) AND (NEW.user_id IS NULL
  OR EXISTS (SELECT 1 FROM users WHERE id = NEW.user_id AND platform = TRUE)) THEN
        SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'an API key must be billed to an account';
    END IF;
END;

CREATE TRIGGER identities_take_admin_account BEFORE DELETE ON identities FOR EACH ROW
BEGIN
    DELETE FROM users
        WHERE admin_id = OLD.id
          AND platform = FALSE
          AND NOT EXISTS (SELECT 1 FROM api_keys k WHERE k.user_id = users.id)
          AND balance = 0
          AND spent = 0;
END;

CREATE TRIGGER api_keys_sid BEFORE INSERT ON api_keys FOR EACH ROW
BEGIN
    IF NEW.sid IS NULL THEN
        SET NEW.sid = concat('key_', lower(hex(random_bytes(5))));
    END IF;
END;

CREATE TRIGGER upstreams_sid BEFORE INSERT ON upstreams FOR EACH ROW
BEGIN
    IF NEW.sid IS NULL THEN
        SET NEW.sid = concat('up_', lower(hex(random_bytes(5))));
    END IF;
END;

CREATE TRIGGER groups_sid BEFORE INSERT ON `groups` FOR EACH ROW
BEGIN
    IF NEW.sid IS NULL THEN
        SET NEW.sid = concat('grp_', lower(hex(random_bytes(5))));
    END IF;
END;

CREATE TRIGGER group_model_order_leaves_with_member AFTER DELETE ON group_members FOR EACH ROW
BEGIN
    DELETE FROM group_model_order
        WHERE group_id = OLD.group_id AND upstream_id = OLD.upstream_id;
END;

CREATE TRIGGER users_org_is_a_teams BEFORE UPDATE ON users FOR EACH ROW
BEGIN
    IF (NOT (OLD.org_id <=> NEW.org_id)) AND (NEW.org_id IS NOT NULL AND (NEW.kind <> 'team' OR NEW.platform = TRUE)) THEN
        SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'only a team account can be in an organization';
    END IF;
END;

CREATE TRIGGER users_org_leaves_projects AFTER UPDATE ON users FOR EACH ROW
BEGIN
    IF (NOT (OLD.org_id <=> NEW.org_id)) AND (NOT (OLD.org_id <=> NEW.org_id)) THEN
        DELETE FROM project_teams
            WHERE account_id = NEW.id
              AND project_id IN (SELECT id FROM projects WHERE NOT (org_id <=> NEW.org_id));
    END IF;
END;

CREATE TRIGGER users_sid BEFORE INSERT ON users FOR EACH ROW
BEGIN
    IF NEW.sid IS NULL THEN
        SET NEW.sid = concat('acc_', lower(hex(random_bytes(5))));
    END IF;
END;

CREATE TRIGGER organizations_sid BEFORE INSERT ON organizations FOR EACH ROW
BEGIN
    IF NEW.sid IS NULL THEN
        SET NEW.sid = concat('org_', lower(hex(random_bytes(5))));
    END IF;
END;

CREATE TRIGGER projects_sid BEFORE INSERT ON projects FOR EACH ROW
BEGIN
    IF NEW.sid IS NULL THEN
        SET NEW.sid = concat('prj_', lower(hex(random_bytes(5))));
    END IF;
END;

CREATE TRIGGER sync_keys_sid BEFORE INSERT ON sync_keys FOR EACH ROW
BEGIN
    IF NEW.sid IS NULL THEN
        SET NEW.sid = concat('syn_', lower(hex(random_bytes(5))));
    END IF;
END;

CREATE TRIGGER suppliers_sid BEFORE INSERT ON suppliers FOR EACH ROW
BEGIN
    IF NEW.sid IS NULL THEN
        SET NEW.sid = concat('sup_', lower(hex(random_bytes(5))));
    END IF;
END;

CREATE TRIGGER sync_rev_upstream_insert BEFORE INSERT ON upstreams FOR EACH ROW
BEGIN
    UPDATE sync_counter SET rev = rev + 1;
    SET NEW.sync_rev = (SELECT rev FROM sync_counter);
END;

CREATE TRIGGER sync_rev_upstream_update BEFORE UPDATE ON upstreams FOR EACH ROW
BEGIN
    IF (NOT (OLD.name <=> NEW.name) OR NOT (OLD.protocol <=> NEW.protocol) OR NOT (OLD.provider <=> NEW.provider) OR NOT (OLD.base_url <=> NEW.base_url) OR NOT (OLD.proxy <=> NEW.proxy) OR NOT (OLD.enabled <=> NEW.enabled) OR NOT (OLD.settings <=> NEW.settings)) AND (NOT (OLD.name <=> NEW.name)
  OR NOT (OLD.protocol <=> NEW.protocol)
  OR NOT (OLD.provider <=> NEW.provider)
  OR NOT (OLD.base_url <=> NEW.base_url)
  OR NOT (OLD.proxy <=> NEW.proxy)
  OR NOT (OLD.enabled <=> NEW.enabled)
  OR NOT (OLD.settings <=> NEW.settings)) THEN
        UPDATE sync_counter SET rev = rev + 1;
        SET NEW.sync_rev = (SELECT rev FROM sync_counter);
    END IF;
END;

CREATE TRIGGER sync_rev_models_insert AFTER INSERT ON upstream_models FOR EACH ROW
BEGIN
    UPDATE sync_counter SET rev = rev + 1;
        UPDATE upstreams SET sync_rev = (SELECT rev FROM sync_counter) WHERE id = NEW.upstream_id;
END;

CREATE TRIGGER sync_rev_models_delete AFTER DELETE ON upstream_models FOR EACH ROW
BEGIN
    UPDATE sync_counter SET rev = rev + 1;
        UPDATE upstreams SET sync_rev = (SELECT rev FROM sync_counter) WHERE id = OLD.upstream_id;
END;

CREATE TRIGGER sync_rev_keys_insert AFTER INSERT ON upstream_keys FOR EACH ROW
BEGIN
    UPDATE sync_counter SET rev = rev + 1;
        UPDATE upstreams SET sync_rev = (SELECT rev FROM sync_counter) WHERE id = NEW.upstream_id;
END;

CREATE TRIGGER sync_rev_keys_update AFTER UPDATE ON upstream_keys FOR EACH ROW
BEGIN
    IF NOT (OLD.secret <=> NEW.secret) OR NOT (OLD.enabled <=> NEW.enabled) OR NOT (OLD.upstream_id <=> NEW.upstream_id) THEN
        UPDATE sync_counter SET rev = rev + 1;
            UPDATE upstreams SET sync_rev = (SELECT rev FROM sync_counter) WHERE id = NEW.upstream_id;
            UPDATE sync_counter SET rev = rev + 1 WHERE NOT (OLD.upstream_id <=> NEW.upstream_id);
            UPDATE upstreams SET sync_rev = (SELECT rev FROM sync_counter)
            WHERE id = OLD.upstream_id AND NOT (OLD.upstream_id <=> NEW.upstream_id);
    END IF;
END;

CREATE TRIGGER sync_rev_keys_delete AFTER DELETE ON upstream_keys FOR EACH ROW
BEGIN
    UPDATE sync_counter SET rev = rev + 1;
        UPDATE upstreams SET sync_rev = (SELECT rev FROM sync_counter) WHERE id = OLD.upstream_id;
END;

CREATE TRIGGER sync_rev_member_insert AFTER INSERT ON group_members FOR EACH ROW
BEGIN
    UPDATE sync_counter SET rev = rev + 1;
        UPDATE upstreams SET sync_rev = (SELECT rev FROM sync_counter) WHERE id = NEW.upstream_id;
        DELETE FROM sync_tombstones
        WHERE group_id = NEW.group_id
          AND upstream_uid = (SELECT uid FROM upstreams WHERE id = NEW.upstream_id);
END;

CREATE TRIGGER sync_tombstone_member_delete AFTER DELETE ON group_members FOR EACH ROW
BEGIN
    IF EXISTS (SELECT 1 FROM upstreams WHERE id = OLD.upstream_id)
 AND EXISTS (SELECT 1 FROM `groups` WHERE id = OLD.group_id) THEN
        UPDATE sync_counter SET rev = rev + 1;
            INSERT INTO sync_tombstones (group_id, upstream_uid, rev)
            SELECT OLD.group_id, uid, (SELECT rev FROM sync_counter)
            FROM upstreams WHERE id = OLD.upstream_id
            ON DUPLICATE KEY UPDATE rev = (SELECT rev FROM sync_counter), at = UNIX_TIMESTAMP();
    END IF;
END;

CREATE TRIGGER sync_tombstone_upstream_delete BEFORE DELETE ON upstreams FOR EACH ROW
BEGIN
    UPDATE sync_counter SET rev = rev + 1;
        INSERT INTO sync_tombstones (group_id, upstream_uid, rev)
        SELECT group_id, OLD.uid, (SELECT rev FROM sync_counter)
        FROM group_members WHERE upstream_id = OLD.id
        ON DUPLICATE KEY UPDATE rev = (SELECT rev FROM sync_counter), at = UNIX_TIMESTAMP();
END;

CREATE TRIGGER sync_tombstones_leave_with_group AFTER DELETE ON `groups` FOR EACH ROW
BEGIN
    DELETE FROM sync_tombstones WHERE group_id = OLD.id;
END;

CREATE TRIGGER supplier_skips_on_delete AFTER DELETE ON upstreams FOR EACH ROW
BEGIN
    IF OLD.origin_supplier_id IS NOT NULL THEN
        INSERT IGNORE INTO supplier_skips (supplier_id, upstream_uid)
            VALUES (OLD.origin_supplier_id, OLD.uid);
    END IF;
END;

CREATE TRIGGER subscription_removed_on_leave AFTER DELETE ON group_members FOR EACH ROW
BEGIN
    INSERT IGNORE INTO subscription_removed (subscription_id, upstream_id)
        SELECT s.id, OLD.upstream_id
        FROM group_subscriptions s JOIN upstreams u ON u.id = OLD.upstream_id
        WHERE s.group_id = OLD.group_id AND s.supplier_id = u.origin_supplier_id;
END;

CREATE TRIGGER subscription_removed_on_join AFTER INSERT ON group_members FOR EACH ROW
BEGIN
    DELETE FROM subscription_removed
        WHERE upstream_id = NEW.upstream_id
          AND subscription_id IN (SELECT id FROM group_subscriptions WHERE group_id = NEW.group_id);
END;

CREATE TRIGGER runtime_api_key_insert AFTER INSERT ON api_keys FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_api_key_delete AFTER DELETE ON api_keys FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_api_key_update AFTER UPDATE ON api_keys FOR EACH ROW
BEGIN
    IF NOT (OLD.token_hash <=> NEW.token_hash) OR NOT (OLD.enabled <=> NEW.enabled) OR NOT (OLD.expires_at <=> NEW.expires_at) OR NOT (OLD.user_id <=> NEW.user_id) OR NOT (OLD.project_id <=> NEW.project_id) OR NOT (OLD.rpm_limit <=> NEW.rpm_limit) OR NOT (OLD.tpm_limit <=> NEW.tpm_limit) THEN
        UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
    END IF;
END;

CREATE TRIGGER runtime_api_key_group_insert AFTER INSERT ON api_key_groups FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_api_key_group_delete AFTER DELETE ON api_key_groups FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_account_limits AFTER UPDATE ON users FOR EACH ROW
BEGIN
    IF NOT (OLD.rpm_limit <=> NEW.rpm_limit) OR NOT (OLD.tpm_limit <=> NEW.tpm_limit) THEN
        UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
    END IF;
END;

CREATE TRIGGER runtime_project_limits AFTER UPDATE ON projects FOR EACH ROW
BEGIN
    IF NOT (OLD.rpm_limit <=> NEW.rpm_limit) OR NOT (OLD.tpm_limit <=> NEW.tpm_limit) THEN
        UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
    END IF;
END;

CREATE TRIGGER runtime_project_model_insert AFTER INSERT ON project_models FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_project_model_delete AFTER DELETE ON project_models FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_project_model_limit_insert AFTER INSERT ON project_model_limits FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_project_model_limit_update AFTER UPDATE ON project_model_limits FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_project_model_limit_delete AFTER DELETE ON project_model_limits FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_upstream_cost AFTER UPDATE ON upstreams FOR EACH ROW
BEGIN
    IF NOT (OLD.cost_ratio_ppm <=> NEW.cost_ratio_ppm) THEN
        UPDATE runtime_versions SET routing_config = routing_config + 1 WHERE `only` = 1;
    END IF;
END;

CREATE TRIGGER runtime_group_member_place AFTER UPDATE ON group_members FOR EACH ROW
BEGIN
    IF NOT (OLD.priority <=> NEW.priority) OR NOT (OLD.weight <=> NEW.weight) THEN
        UPDATE runtime_versions SET routing_config = routing_config + 1 WHERE `only` = 1;
    END IF;
END;

CREATE TRIGGER runtime_group_delete AFTER DELETE ON `groups` FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET routing_config = routing_config + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_model_order_insert AFTER INSERT ON group_model_order FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET routing_config = routing_config + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_model_order_update AFTER UPDATE ON group_model_order FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET routing_config = routing_config + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_model_order_delete AFTER DELETE ON group_model_order FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET routing_config = routing_config + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_model_disabled_insert AFTER INSERT ON group_disabled_models FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET routing_config = routing_config + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_model_disabled_delete AFTER DELETE ON group_disabled_models FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET routing_config = routing_config + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_platform_insert AFTER INSERT ON platform_settings FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_platform_update AFTER UPDATE ON platform_settings FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_platform_delete AFTER DELETE ON platform_settings FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_price_insert AFTER INSERT ON model_prices FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_price_update AFTER UPDATE ON model_prices FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_price_delete AFTER DELETE ON model_prices FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_price_tier_insert AFTER INSERT ON model_price_tiers FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_price_tier_update AFTER UPDATE ON model_price_tiers FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_price_tier_delete AFTER DELETE ON model_price_tiers FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_service_tier_insert AFTER INSERT ON model_service_tiers FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_service_tier_update AFTER UPDATE ON model_service_tiers FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_service_tier_delete AFTER DELETE ON model_service_tiers FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_group_ratio AFTER UPDATE ON `groups` FOR EACH ROW
BEGIN
    IF NOT (OLD.price_ratio <=> NEW.price_ratio) THEN
        UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
    END IF;
END;

CREATE TRIGGER runtime_account_ratio_insert AFTER INSERT ON account_groups FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_account_ratio_update AFTER UPDATE ON account_groups FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_account_ratio_delete AFTER DELETE ON account_groups FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_org_ratio_insert AFTER INSERT ON org_groups FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_org_ratio_update AFTER UPDATE ON org_groups FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_org_ratio_delete AFTER DELETE ON org_groups FOR EACH ROW
BEGIN
    UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
END;

CREATE TRIGGER runtime_account_org_change AFTER UPDATE ON users FOR EACH ROW
BEGIN
    IF (NOT (OLD.org_id <=> NEW.org_id)) AND (NOT (OLD.org_id <=> NEW.org_id)) THEN
        UPDATE runtime_versions SET auth = auth + 1 WHERE `only` = 1;
    END IF;
END;

INSERT INTO users (name, role, billing, platform) VALUES ('platform', 'admin', 'postpaid', TRUE);

-- fastllm-migration: 0002_relay_reconciliation_quarantine.sql
CREATE TABLE relay_reconciliation_quarantine (
    operation_id VARCHAR(128) PRIMARY KEY,
    account_id BIGINT NOT NULL,
    member_id BIGINT,
    project_id BIGINT,
    api_key_id BIGINT,
    amount BIGINT,
    expires_at BIGINT NOT NULL,
    upstream_attempt TEXT NOT NULL,
    decode_error TEXT NOT NULL,
    quarantined_at BIGINT NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

-- fastllm-migration: 0003_request_spend_hourly.sql
CREATE TABLE request_spend_hourly (
    hour BIGINT NOT NULL,
    user_id BIGINT NOT NULL,
    model VARCHAR(255) NOT NULL,
    api_key_id BIGINT NOT NULL,
    member_id BIGINT NOT NULL,
    project_id BIGINT NOT NULL,
    org_id BIGINT NOT NULL,
    requests BIGINT NOT NULL,
    failed BIGINT NOT NULL,
    cost BIGINT NOT NULL,
    input_tokens BIGINT NOT NULL,
    output_tokens BIGINT NOT NULL,
    PRIMARY KEY (hour, user_id, model, api_key_id, member_id, project_id, org_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE INDEX request_spend_hourly_account ON request_spend_hourly (user_id, hour);
CREATE INDEX request_spend_hourly_org ON request_spend_hourly (org_id, hour);

-- A recovery placeholder may outlive its raw log. Keep its rollup key
-- alongside the existing reconciliation metadata.
ALTER TABLE relay_reconciliation ADD COLUMN spend_api_key_id BIGINT NOT NULL DEFAULT 0;
ALTER TABLE relay_reconciliation ADD COLUMN spend_member_id BIGINT NOT NULL DEFAULT 0;
ALTER TABLE relay_reconciliation ADD COLUMN spend_project_id BIGINT NOT NULL DEFAULT 0;
ALTER TABLE relay_reconciliation ADD COLUMN spend_org_id BIGINT NOT NULL DEFAULT 0;

UPDATE relay_reconciliation r
JOIN request_logs l ON l.operation_id = r.operation_id
SET r.spend_api_key_id = COALESCE(l.api_key_id, 0),
    r.spend_member_id = COALESCE(l.member_id, 0),
    r.spend_project_id = COALESCE(l.project_id, 0),
    r.spend_org_id = COALESCE(l.org_id, 0);

-- Retained logs supply the detailed dimensions. Subtract their contribution
-- from the old hourly aggregates to recover history without double counting.
INSERT INTO request_spend_hourly (
    hour, user_id, model, api_key_id, member_id, project_id, org_id,
    requests, failed, cost, input_tokens, output_tokens
)
WITH detailed AS (
    SELECT (created_at - ((created_at % 3600000 + 3600000) % 3600000)) DIV 1000 AS hour,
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

-- fastllm-migration: 0004_log_segments.sql
CREATE TABLE log_segments (
    starts_at BIGINT NOT NULL PRIMARY KEY,
    ends_at BIGINT NOT NULL,
    table_name VARCHAR(64) NOT NULL UNIQUE,
    database_name VARCHAR(64) NOT NULL DEFAULT 'main',
    schema_version INTEGER NOT NULL DEFAULT 1,
    CHECK (ends_at - starts_at = 604800000)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

-- fastllm-migration: 0005_request_log_backfill.sql
CREATE TABLE request_log_backfill (
    singleton INTEGER NOT NULL PRIMARY KEY CHECK (singleton = 1),
    last_id BIGINT,
    copied_rows BIGINT NOT NULL DEFAULT 0
) ENGINE=InnoDB;

INSERT INTO request_log_backfill (singleton) VALUES (1);

-- fastllm-migration: 0006_request_log_layout.sql
CREATE TABLE request_log_layout (
    singleton INTEGER NOT NULL PRIMARY KEY CHECK (singleton = 1),
    weekly_enabled BOOLEAN NOT NULL DEFAULT FALSE,
    last_id BIGINT NOT NULL DEFAULT 0
) ENGINE=InnoDB;

INSERT INTO request_log_layout (singleton) VALUES (1);

-- fastllm-migration: 0007_request_log_retention.sql
CREATE TABLE request_log_retention (
    singleton INTEGER NOT NULL PRIMARY KEY CHECK (singleton = 1),
    retired_before BIGINT
) ENGINE=InnoDB;

INSERT INTO request_log_retention (singleton) VALUES (1);

-- fastllm-migration: 0008_request_log_outbox.sql
ALTER TABLE relay_reconciliation ADD COLUMN outbox_log_id BIGINT;

CREATE TABLE request_log_outbox (
    event_id VARCHAR(36) NOT NULL PRIMARY KEY,
    operation_id VARCHAR(128) NOT NULL,
    event_version BIGINT NOT NULL CHECK (event_version IN (1, 2)),
    schema_version BIGINT NOT NULL,
    log_id BIGINT NOT NULL,
    payload LONGTEXT NOT NULL,
    created_at BIGINT NOT NULL,
    available_at BIGINT NOT NULL,
    lease_token VARCHAR(36),
    attempts BIGINT NOT NULL DEFAULT 0,
    last_error TEXT,
    UNIQUE (operation_id, event_version)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE INDEX request_log_outbox_ready ON request_log_outbox (available_at, event_id);

-- fastllm-migration: 0009_request_log_delivery.sql
CREATE TABLE request_log_delivery_identity (
    singleton INTEGER NOT NULL PRIMARY KEY CHECK (singleton = 1),
    database_id VARCHAR(36)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

INSERT INTO request_log_delivery_identity (singleton) VALUES (1);

CREATE TABLE request_log_applied_events (
    operation_id VARCHAR(128) NOT NULL PRIMARY KEY,
    source_database_id VARCHAR(36) NOT NULL,
    log_id BIGINT NOT NULL UNIQUE,
    event_version BIGINT NOT NULL CHECK (event_version IN (0, 1, 2)),
    event_id VARCHAR(36) UNIQUE,
    recovery_payload LONGTEXT,
    CHECK ((event_version = 0 AND event_id IS NULL AND recovery_payload IS NULL)
        OR (event_version = 1 AND event_id IS NOT NULL AND recovery_payload IS NOT NULL)
        OR (event_version = 2 AND event_id IS NOT NULL AND recovery_payload IS NULL))
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

-- fastllm-migration: 0010_request_log_delivery_binding.sql
ALTER TABLE request_log_delivery_identity ADD COLUMN peer_database_id VARCHAR(36);
ALTER TABLE request_log_delivery_identity ADD COLUMN delivery_role VARCHAR(6)
    CHECK (delivery_role IN ('source', 'target'));

-- fastllm-migration: 0011_request_log_outbox_capacity.sql
CREATE TABLE request_log_outbox_capacity (
    singleton INTEGER NOT NULL PRIMARY KEY CHECK (singleton = 1),
    slot_limit BIGINT NOT NULL CHECK (slot_limit >= 2),
    slots_used BIGINT NOT NULL CHECK (slots_used >= 0)
) ENGINE=InnoDB;

CREATE TABLE request_log_outbox_reservations (
    operation_id VARCHAR(128) NOT NULL PRIMARY KEY,
    slots BIGINT NOT NULL CHECK (slots IN (1, 2))
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

INSERT INTO request_log_outbox_reservations (operation_id, slots)
SELECT operation_id, 1 FROM relay_reconciliation WHERE outbox_log_id IS NOT NULL;

INSERT INTO request_log_outbox_capacity (singleton, slot_limit, slots_used)
SELECT 1, 100000,
    (SELECT COUNT(*) FROM request_log_outbox) +
    (SELECT COUNT(*) FROM request_log_outbox_reservations);

-- fastllm-migration: 0012_request_log_history_import.sql
CREATE TABLE request_log_history_import (
    singleton INTEGER NOT NULL PRIMARY KEY CHECK (singleton = 1),
    source_last_id BIGINT NOT NULL,
    source_retired_before BIGINT,
    verified BOOLEAN NOT NULL DEFAULT FALSE
) ENGINE=InnoDB;

-- fastllm-migration: 0013_request_log_imported_recoveries.sql
ALTER TABLE request_log_history_import ADD COLUMN delivery_enabled BOOLEAN NOT NULL DEFAULT FALSE;
UPDATE request_log_history_import SET verified = FALSE;

CREATE TABLE request_log_imported_recoveries (
    operation_id VARCHAR(128) NOT NULL PRIMARY KEY,
    hour BIGINT NOT NULL,
    model VARCHAR(255) NOT NULL,
    user_id BIGINT NOT NULL,
    log_id BIGINT
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

-- fastllm-migration: 0014_request_log_cutover.sql
ALTER TABLE request_log_delivery_identity ADD COLUMN outbox_active BOOLEAN NOT NULL DEFAULT FALSE;

CREATE TABLE request_spend_edges (
    created_at BIGINT NOT NULL,
    operation_id VARCHAR(128),
    user_id BIGINT NOT NULL,
    member_id BIGINT NOT NULL,
    model VARCHAR(255) NOT NULL,
    project_id BIGINT NOT NULL,
    org_id BIGINT NOT NULL,
    failed BIGINT NOT NULL,
    cost BIGINT NOT NULL,
    input_tokens BIGINT NOT NULL,
    output_tokens BIGINT NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE INDEX request_spend_edges_by_time ON request_spend_edges (created_at);
CREATE UNIQUE INDEX request_spend_edges_operation ON request_spend_edges (operation_id);

-- fastllm-migration: 0015_request_log_outbox_monitoring.sql
ALTER TABLE request_log_outbox ADD COLUMN payload_bytes BIGINT
    GENERATED ALWAYS AS (octet_length(payload)) STORED;
ALTER TABLE request_log_outbox ADD COLUMN last_failed_at BIGINT;

CREATE INDEX request_log_outbox_created ON request_log_outbox (created_at, event_id, payload_bytes);

-- fastllm-migration: 0016_request_log_hourly_refresh.sql
ALTER TABLE request_log_delivery_identity
    ADD COLUMN hourly_refresh_until BIGINT NOT NULL DEFAULT 0;

-- fastllm-migration: 0017_retrieval_protocols.sql
ALTER TABLE upstreams
    DROP CHECK upstreams_chk_2,
    ADD CONSTRAINT upstreams_protocol_check CHECK (protocol IN ('openai_chat', 'openai_responses', 'anthropic', 'gemini', 'openai_embeddings', 'rerank'));

-- fastllm-migration: 0018_wallet.sql
CREATE TABLE balance_entries (
    sequence BIGINT AUTO_INCREMENT PRIMARY KEY,
    id VARCHAR(36) NOT NULL UNIQUE,
    account_id BIGINT NOT NULL,
    source VARCHAR(32) NOT NULL,
    amount BIGINT NOT NULL,
    balance_after BIGINT NOT NULL,
    created_at BIGINT NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE INDEX balance_entries_by_account ON balance_entries (account_id, sequence);

CREATE TABLE redeem_codes (
    id VARCHAR(36) PRIMARY KEY NOT NULL,
    code_hash VARCHAR(64) NOT NULL UNIQUE,
    hint VARCHAR(32) NOT NULL,
    amount BIGINT NOT NULL CHECK (amount > 0),
    created_at BIGINT NOT NULL,
    expires_at BIGINT,
    revoked_at BIGINT,
    redeemed_at BIGINT,
    redeemed_by BIGINT
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE INDEX redeem_codes_by_created_at ON redeem_codes (created_at, id);

-- fastllm-migration: 0019_payment_orders.sql
CREATE TABLE payment_orders (
    id VARCHAR(36) PRIMARY KEY NOT NULL,
    request_id VARCHAR(36) NOT NULL,
    account_id BIGINT NOT NULL,
    amount_cents BIGINT NOT NULL CHECK (amount_cents BETWEEN 50 AND 99999999),
    currency VARCHAR(3) NOT NULL CHECK (currency = 'usd'),
    status VARCHAR(16) NOT NULL CHECK (status IN ('pending', 'credited', 'expired')),
    stripe_session VARCHAR(255) UNIQUE,
    checkout_url TEXT,
    created_at BIGINT NOT NULL,
    expires_at BIGINT NOT NULL,
    credited_at BIGINT,
    UNIQUE (account_id, request_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE INDEX payment_orders_by_account ON payment_orders (account_id, created_at, id);

-- fastllm-migration: 0020_top_up_packages.sql
CREATE TABLE top_up_packages (
    id VARCHAR(36) PRIMARY KEY NOT NULL,
    name VARCHAR(80) NOT NULL,
    price_cents BIGINT NOT NULL CHECK (price_cents BETWEEN 50 AND 99999999),
    credit_amount BIGINT NOT NULL CHECK (credit_amount BETWEEN 1 AND 9007199254740991),
    enabled BOOLEAN NOT NULL,
    revision BIGINT NOT NULL DEFAULT 1
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

ALTER TABLE payment_orders
    ADD COLUMN package_id VARCHAR(36),
    ADD COLUMN package_revision BIGINT,
    ADD COLUMN package_name VARCHAR(80),
    ADD COLUMN credit_amount BIGINT CHECK (credit_amount > 0);

-- fastllm-migration: 0021_timed_usage_credit.sql
ALTER TABLE top_up_packages ADD COLUMN valid_days BIGINT, ADD COLUMN wallet_fallback BOOLEAN;
ALTER TABLE payment_orders ADD COLUMN valid_days BIGINT, ADD COLUMN wallet_fallback BOOLEAN;

CREATE TABLE usage_passes (
    id VARCHAR(36) PRIMARY KEY NOT NULL,
    account_id BIGINT NOT NULL,
    name VARCHAR(80) NOT NULL,
    credit_amount BIGINT NOT NULL CHECK (credit_amount > 0),
    remaining BIGINT NOT NULL CHECK (remaining >= 0),
    wallet_fallback BOOLEAN NOT NULL,
    expires_at BIGINT NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;
CREATE INDEX usage_passes_account ON usage_passes (account_id, expires_at);
CREATE INDEX usage_passes_expiry ON usage_passes (expires_at);

CREATE TABLE usage_pass_holds (
    request_id VARCHAR(80) PRIMARY KEY NOT NULL,
    pass_id VARCHAR(36) NOT NULL,
    amount BIGINT NOT NULL CHECK (amount >= 0),
    wallet_fallback BOOLEAN NOT NULL,
    created_at BIGINT NOT NULL
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;
CREATE INDEX usage_pass_holds_pass ON usage_pass_holds (pass_id, request_id);
CREATE INDEX usage_pass_holds_created ON usage_pass_holds (created_at);

-- fastllm-migration: 0022_usage_windows_and_subscriptions.sql
ALTER TABLE top_up_packages ADD COLUMN quota_reset VARCHAR(8), ADD COLUMN auto_renew BOOLEAN;
ALTER TABLE payment_orders ADD COLUMN quota_reset VARCHAR(8), ADD COLUMN auto_renew BOOLEAN;
ALTER TABLE usage_passes ADD COLUMN starts_at BIGINT NOT NULL DEFAULT 0, ADD COLUMN quota_reset VARCHAR(8);
ALTER TABLE usage_pass_holds ADD COLUMN window_start BIGINT NOT NULL DEFAULT 0;

CREATE TABLE usage_pass_windows (
    pass_id VARCHAR(36) NOT NULL,
    window_start BIGINT NOT NULL,
    remaining BIGINT NOT NULL CHECK (remaining >= 0),
    PRIMARY KEY (pass_id, window_start)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

CREATE TABLE wallet_subscriptions (
    order_id VARCHAR(36) PRIMARY KEY NOT NULL,
    account_id BIGINT NOT NULL,
    stripe_id VARCHAR(255) NOT NULL UNIQUE,
    status VARCHAR(32) NOT NULL,
    cancel_at_period_end BOOLEAN NOT NULL,
    paid_through BIGINT NOT NULL DEFAULT 0,
    failed_since BIGINT
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;
CREATE INDEX wallet_subscriptions_account ON wallet_subscriptions (account_id, order_id);

CREATE TABLE wallet_subscription_invoices (
    stripe_invoice VARCHAR(255) PRIMARY KEY NOT NULL,
    stripe_subscription VARCHAR(255) NOT NULL,
    pass_id VARCHAR(36) NOT NULL UNIQUE,
    period_start BIGINT NOT NULL,
    period_end BIGINT NOT NULL,
    UNIQUE (stripe_subscription, period_start)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;

-- fastllm-migration: 0023_payment_provider_and_reconciliation.sql
ALTER TABLE payment_orders
    ADD COLUMN provider VARCHAR(32) NOT NULL DEFAULT 'stripe',
    ADD COLUMN provider_reference VARCHAR(255),
    ADD COLUMN reconcile_after BIGINT NOT NULL DEFAULT 0,
    ADD UNIQUE INDEX payment_orders_provider_reference (provider, provider_reference),
    ADD INDEX payment_orders_reconcile (provider, status, reconcile_after, id);

-- fastllm-migration: 0024_wallet_refunds.sql
CREATE TABLE wallet_refunds (
    order_id VARCHAR(36) PRIMARY KEY NOT NULL,
    payment_intent VARCHAR(255) NOT NULL UNIQUE,
    provider_reference VARCHAR(255) UNIQUE,
    status VARCHAR(16) NOT NULL CHECK (status IN ('pending', 'succeeded', 'failed')),
    created_at BIGINT NOT NULL,
    reconcile_after BIGINT NOT NULL DEFAULT 0
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin;
CREATE INDEX wallet_refunds_reconcile ON wallet_refunds (status, reconcile_after, order_id);

-- fastllm-migration: 0025_epay_cny_checkout.sql
ALTER TABLE top_up_packages ADD COLUMN price_cny_cents BIGINT CHECK (price_cny_cents BETWEEN 1 AND 99999999);
ALTER TABLE payment_orders
    ADD COLUMN charge_cny_cents BIGINT CHECK (charge_cny_cents BETWEEN 1 AND 99999999),
    ADD COLUMN payment_method VARCHAR(16) NOT NULL DEFAULT 'stripe',
    ADD COLUMN provider_merchant VARCHAR(128);

-- fastllm-migration: 0026_payment_operations.sql
ALTER TABLE payment_orders ADD COLUMN confirmed_at BIGINT;
ALTER TABLE wallet_refunds ADD COLUMN submitted_at BIGINT;
ALTER TABLE wallet_refunds ADD COLUMN resolved_at BIGINT;
ALTER TABLE wallet_refunds ADD COLUMN resolution_evidence VARCHAR(240);
ALTER TABLE wallet_subscription_invoices ADD COLUMN paid_at BIGINT;
CREATE INDEX payment_orders_operations ON payment_orders (created_at, id);
CREATE INDEX payment_orders_confirmed ON payment_orders (confirmed_at);
CREATE INDEX wallet_refunds_resolved ON wallet_refunds (resolved_at);
CREATE INDEX wallet_subscription_invoices_paid ON wallet_subscription_invoices (paid_at);

-- fastllm-migration: 0027_price_catalog.sql
CREATE TABLE price_catalog_versions (
    version VARCHAR(64) PRIMARY KEY,
    source_date VARCHAR(10) NOT NULL,
    etag VARCHAR(512)
);
CREATE TABLE price_catalog_models (
    version VARCHAR(64) NOT NULL,
    model VARCHAR(255) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NOT NULL,
    entry MEDIUMTEXT NOT NULL,
    PRIMARY KEY (version, model),
    FOREIGN KEY (version) REFERENCES price_catalog_versions(version) ON DELETE CASCADE
);
CREATE TABLE price_catalog_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    generation INTEGER NOT NULL DEFAULT 0,
    active_version VARCHAR(64),
    previous_version VARCHAR(64),
    FOREIGN KEY (active_version) REFERENCES price_catalog_versions(version),
    FOREIGN KEY (previous_version) REFERENCES price_catalog_versions(version)
);
INSERT INTO price_catalog_state (id) VALUES (1);

-- fastllm-migration: 0028_image_token_prices.sql
ALTER TABLE model_prices ADD COLUMN input_image BIGINT CHECK (input_image >= 0);
ALTER TABLE model_prices ADD COLUMN output_image BIGINT CHECK (output_image >= 0);
ALTER TABLE model_prices ADD COLUMN cache_read_image BIGINT CHECK (cache_read_image >= 0);
ALTER TABLE model_price_tiers ADD COLUMN input_image BIGINT CHECK (input_image >= 0);
ALTER TABLE model_price_tiers ADD COLUMN output_image BIGINT CHECK (output_image >= 0);
ALTER TABLE model_price_tiers ADD COLUMN cache_read_image BIGINT CHECK (cache_read_image >= 0);
ALTER TABLE model_service_tiers ADD COLUMN input_image BIGINT CHECK (input_image >= 0);
ALTER TABLE model_service_tiers ADD COLUMN output_image BIGINT CHECK (output_image >= 0);
ALTER TABLE model_service_tiers ADD COLUMN cache_read_image BIGINT CHECK (cache_read_image >= 0);

-- fastllm-migration: 0029_price_catalog_sync.sql
ALTER TABLE price_catalog_state ADD COLUMN synced_generation BIGINT NOT NULL DEFAULT 0;
ALTER TABLE price_catalog_state ADD COLUMN synced_at BIGINT NOT NULL DEFAULT 0;
ALTER TABLE price_catalog_state ADD COLUMN synced_etag VARCHAR(512);
ALTER TABLE price_catalog_state ADD COLUMN synced_publication MEDIUMTEXT;

-- fastllm-migration: 0030_web_fetch_logs.sql
ALTER TABLE request_logs ADD COLUMN web_fetches BIGINT NOT NULL DEFAULT 0;
ALTER TABLE request_logs ADD COLUMN client_web_fetches BIGINT NOT NULL DEFAULT 0;
ALTER TABLE request_logs ADD COLUMN client_agent TEXT;

-- fastllm-migration: 0031_request_log_currency.sql
ALTER TABLE request_logs ADD COLUMN original_charge TEXT;

-- fastllm-migration: 0032_group_settings.sql
ALTER TABLE `groups` ADD COLUMN settings TEXT NOT NULL DEFAULT ('{}') CHECK (json_valid(settings) AND json_type(settings) = 'OBJECT');

-- fastllm-migration: 0033_request_log_approvals.sql
ALTER TABLE request_logs ADD COLUMN approval_id TEXT;
CREATE TABLE request_log_approvals (
    id VARCHAR(36) PRIMARY KEY,
    created_at BIGINT NOT NULL,
    summary TEXT NOT NULL
);
CREATE INDEX request_log_approvals_by_created ON request_log_approvals (created_at, id);

-- fastllm-migration: 0034_request_log_user_agent.sql
ALTER TABLE request_logs ADD COLUMN user_agent TEXT;
ALTER TABLE request_logs ADD COLUMN client_hint TEXT;

-- fastllm-migration: 0035_request_log_route.sql
ALTER TABLE request_logs ADD COLUMN route_groups TEXT;
ALTER TABLE request_logs ADD COLUMN route_trace TEXT;
