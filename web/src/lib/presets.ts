/**
 * Upstream providers the upstream form can fill in: the protocol to speak
 * and the base URL to use. Only vendors whose API sits at the standard
 * protocol path under one base URL are listed (the gateway appends
 * `/v1/chat/completions`, `/v1/messages`, ...); others are entered by
 * hand as "custom".
 */

import type { ProtocolName, ProviderName } from "@/api/types"

export type Preset = {
  /** A vendor id from lib/vendors.ts, for the logo and name. */
  vendor: string
  /** The protocol a new upstream starts with. */
  protocol: ProtocolName
  baseUrl: string
  /**
   * The vendor's other protocols, each with the base URL that reaches it
   * (the same as `baseUrl` when one root serves several). Only what the
   * vendor documents; see `supports`.
   */
  also?: Partial<Record<ProtocolName, string>>
  provider: ProviderName
  /**
   * An inference server run on one's own machines: `baseUrl` is only its
   * usual local address, to be changed to where it really runs.
   */
  selfHosted?: boolean
  /**
   * A cloud platform: `baseUrl` is a template (one's own resource,
   * region), and the provider, not the URL, says which preset it is.
   */
  cloud?: boolean
}

/**
 * Self-hosted inference servers first: all three serve the OpenAI Chat
 * API (`vllm serve`, SGLang's server, `trtllm-serve`), so an upstream to one
 * speaks OpenAI Chat to wherever it runs. Then hosted vendors.
 *
 * `also` lists the other protocols each vendor's own docs describe, as of
 * 2026-11-27. Left out on purpose:
 * - Anthropic's OpenAI Chat endpoint: "not a long-term or production-ready
 *   solution" in its docs.
 * - Gemini's OpenAI Chat endpoint (`/v1beta/openai`): beta, and a path the
 *   gateway's `/v1` rule cannot produce.
 * - xAI's Anthropic endpoint: fully deprecated. Its Chat Completions is
 *   deprecated too, so new xAI upstreams start on Responses.
 * - Qwen's Responses API: documented only on per-workspace hosts.
 * - SGLang's Responses API: in its code, not in its docs.
 */
export const PRESETS: Preset[] = [
  {
    vendor: "vllm",
    protocol: "openai_chat",
    baseUrl: "http://localhost:8000",
    provider: "generic",
    selfHosted: true,
    also: {
      openai_responses: "http://localhost:8000",
      anthropic: "http://localhost:8000",
    },
  },
  {
    vendor: "sglang",
    protocol: "openai_chat",
    baseUrl: "http://localhost:30000",
    provider: "generic",
    selfHosted: true,
    also: {
      anthropic: "http://localhost:30000",
    },
  },
  {
    vendor: "tensorrt-llm",
    protocol: "openai_chat",
    baseUrl: "http://localhost:8000",
    provider: "generic",
    selfHosted: true,
    also: {
      openai_responses: "http://localhost:8000",
    },
  },
  {
    vendor: "openai",
    protocol: "openai_chat",
    baseUrl: "https://api.openai.com",
    provider: "generic",
    also: {
      openai_responses: "https://api.openai.com",
      openai_embeddings: "https://api.openai.com",
    },
  },
  {
    vendor: "anthropic",
    protocol: "anthropic",
    baseUrl: "https://api.anthropic.com",
    provider: "generic",
  },
  {
    vendor: "gemini",
    protocol: "gemini",
    baseUrl: "https://generativelanguage.googleapis.com",
    provider: "generic",
  },
  // Cloud platforms: the gateway builds their paths and signs requests
  // (see `fastllm_providers::upstream`).
  {
    vendor: "azure",
    protocol: "openai_responses",
    baseUrl: "https://YOUR-RESOURCE.openai.azure.com",
    provider: "azure",
    cloud: true,
    also: {
      openai_chat: "https://YOUR-RESOURCE.openai.azure.com",
      anthropic: "https://YOUR-RESOURCE.openai.azure.com",
    },
  },
  {
    vendor: "bedrock",
    protocol: "anthropic",
    baseUrl: "https://bedrock-runtime.us-east-1.amazonaws.com",
    provider: "bedrock",
    cloud: true,
    also: {
      openai_chat: "https://bedrock-runtime.us-east-1.amazonaws.com",
      openai_responses: "https://bedrock-runtime.us-east-1.amazonaws.com",
    },
  },
  {
    vendor: "vertex",
    protocol: "gemini",
    baseUrl: "https://aiplatform.googleapis.com",
    provider: "vertex",
    cloud: true,
    also: {
      anthropic: "https://aiplatform.googleapis.com",
      openai_chat: "https://aiplatform.googleapis.com",
    },
  },
  {
    vendor: "deepseek",
    protocol: "openai_chat",
    baseUrl: "https://api.deepseek.com",
    provider: "deepseek",
    also: {
      openai_responses: "https://api.deepseek.com",
      anthropic: "https://api.deepseek.com/anthropic",
    },
  },
  {
    vendor: "openrouter",
    protocol: "openai_chat",
    baseUrl: "https://openrouter.ai/api",
    provider: "generic",
    also: {
      openai_responses: "https://openrouter.ai/api",
      anthropic: "https://openrouter.ai/api",
    },
  },
  {
    vendor: "xai",
    protocol: "openai_responses",
    baseUrl: "https://api.x.ai",
    provider: "generic",
    also: {
      openai_chat: "https://api.x.ai",
    },
  },
  {
    vendor: "mistral",
    protocol: "openai_chat",
    baseUrl: "https://api.mistral.ai",
    provider: "generic",
    also: {
      openai_responses: "https://api.mistral.ai",
    },
  },
  {
    vendor: "groq",
    protocol: "openai_chat",
    baseUrl: "https://api.groq.com/openai",
    provider: "generic",
    also: {
      openai_responses: "https://api.groq.com/openai",
    },
  },
  {
    vendor: "qwen",
    protocol: "openai_chat",
    baseUrl: "https://dashscope.aliyuncs.com/compatible-mode",
    provider: "generic",
    also: {
      anthropic: "https://dashscope.aliyuncs.com/apps/anthropic",
    },
  },
  {
    vendor: "moonshot",
    protocol: "openai_chat",
    baseUrl: "https://api.moonshot.cn",
    provider: "generic",
    also: {
      openai_responses: "https://api.moonshot.cn",
      anthropic: "https://api.moonshot.cn/anthropic",
    },
  },
  {
    vendor: "siliconcloud",
    protocol: "openai_chat",
    baseUrl: "https://api.siliconflow.cn",
    provider: "generic",
    also: {
      anthropic: "https://api.siliconflow.cn",
    },
  },
]

/** Display names of the wire protocols; not translated. */
export const PROTOCOLS: Record<ProtocolName, string> = {
  openai_embeddings: "OpenAI Embeddings",
  rerank: "Rerank",
  openai_chat: "OpenAI Chat",
  openai_responses: "OpenAI Responses",
  anthropic: "Anthropic",
  gemini: "Gemini",
}

/** Display names of the vendor adaptations; not translated. `generic`
 * is left out: it is "none", which is. */
export const PROVIDERS: Record<Exclude<ProviderName, "generic">, string> = {
  deepseek: "DeepSeek",
  fastllm: "FastLLM",
  azure: "Azure",
  bedrock: "Amazon Bedrock",
  vertex: "Vertex AI",
}

/** A new upstream starts as vLLM's, the first of the presets. */
export const DEFAULT_PRESET: Preset =
  PRESETS.find((p) => p.vendor === "vllm") ?? PRESETS[0]

/** Whether `p` speaks `protocol`. */
export function supports(p: Preset, protocol: ProtocolName): boolean {
  return protocol === p.protocol || p.also?.[protocol] !== undefined
}

/** The base URL that reaches `p` over `protocol`. */
export function urlFor(p: Preset, protocol: ProtocolName): string | undefined {
  return protocol === p.protocol ? p.baseUrl : p.also?.[protocol]
}

/**
 * The preset an upstream matches: a cloud platform's by its provider, a
 * hosted vendor's by its protocol and URL. Self-hosted presets match no
 * URL: theirs is only a starting point, and two servers may share it.
 */
export function presetOf(
  protocol: ProtocolName,
  baseUrl: string,
  provider?: ProviderName
): Preset | undefined {
  const cloud = PRESETS.find((p) => p.cloud && p.provider === provider)
  if (cloud) return cloud
  const url = baseUrl.trim().replace(/\/+$/, "")
  return PRESETS.find(
    (p) => !p.selfHosted && !p.cloud && urlFor(p, protocol) === url
  )
}
