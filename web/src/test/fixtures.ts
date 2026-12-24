/**
 * Sample admin API objects for tests: each builder fills every field
 * with a plain, working value and takes the ones a test cares about.
 */

import type {
  ApiKey,
  Upstream,
  Group,
  UpstreamKey,
  UpstreamRuntime,
} from "@/api/types"

export function apiKey(over: Partial<ApiKey> = {}): ApiKey {
  return {
    id: 1,
    sid: `key_${String(over.id ?? 1).padStart(10, "0")}`,
    name: "ci",
    hint: "sk-fastllm-abc...wxyz",
    enabled: true,
    expires_at: null,
    created_at: 0,
    last_used_at: null,
    copyable: true,
    groups: [1],
    user_id: 1,
    member_id: null,
    project_id: null,
    spend_limit: null,
    spent: 0,
    rpm_limit: null,
    tpm_limit: null,
    rate_now: { requests: 0, tokens: 0 },
    period: null,
    period_quota: null,
    period_spent: 0,
    period_ends_at: null,
    usage: {
      requests: 0,
      failed: 0,
      cost: 0,
      input_tokens: 0,
      output_tokens: 0,
    },
    ...over,
  }
}

export function key(over: Partial<UpstreamKey> = {}): UpstreamKey {
  return { id: 1, hint: "…a1B2", ...over }
}

export function runtime(over: Partial<UpstreamRuntime> = {}): UpstreamRuntime {
  return {
    serving: true,
    cooling_until: null,
    missing_models: [],
    in_flight: 0,
    sessions: 0,
    tripped: false,
    ...over,
  }
}

export function upstream(over: Partial<Upstream> = {}): Upstream {
  return {
    id: 1,
    uid: "00000000-0000-0000-0000-000000000001",
    sid: `up_${String(over.id ?? 1).padStart(10, "0")}`,
    name: "main",
    protocol: "openai_chat",
    provider: "generic",
    base_url: "https://api.openai.com",
    proxy: null,
    origin_supplier_id: null,
    origin_gone_at: null,
    enabled: true,
    remark: null,
    models: [{ model: "gpt-4o" }],
    key: key(),
    groups: [],
    tags: [],
    max_concurrency: null,
    max_sessions: null,
    first_byte_timeout_secs: null,
    allow_conversion: true,
    test_model: null,
    released: {},
    listing: {
      checked_at: null,
      listed: 0,
      delisted: [],
      new_models: [],
      ignored: [],
      kept: [],
    },
    created_at: 0,
    updated_at: 0,
    runtime: runtime(),
    usage: {
      requests: 0,
      failed: 0,
      hourly: [],
      avg_first_byte_ms: null,
      last_used_at: null,
    },
    model_health: [],
    ...over,
  }
}

export function group(over: Partial<Group> = {}): Group {
  return {
    id: 1,
    uid: "00000000-0000-0000-0000-0000000000g1",
    sid: `grp_${String(over.id ?? 1).padStart(10, "0")}`,
    name: "team",
    description: null,
    created_at: 0,
    upstreams: [],
    model_orders: [],
    api_keys: [],
    visibility: "private",
    accounts: [],
    orgs: [],
    price_ratio: 1_000_000,
    disabled_models: [],
    claude_approval_available: false,
    claude_approval: { mode: "off" },
    usage: { requests: 0, failed: 0, cost: 0 },
    ...over,
  }
}
