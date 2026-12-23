import type { ProtocolName, ProviderName } from "@/api/types"
import { officialConversation } from "@/lib/official-conversation"
import { urlFor, type Preset } from "@/lib/presets"

const PATHS: Record<ProtocolName, string> = {
  openai_chat: "/chat/completions",
  openai_responses: "/responses",
  openai_embeddings: "/embeddings",
  rerank: "/rerank",
  anthropic: "/messages",
  gemini: "/models/{model}:generateContent",
}

type Endpoint = {
  baseUrl: string
  protocol: ProtocolName
  provider: ProviderName
  model?: string
  vertexKey?: string
}

/** Mirrors the backend's exact allowlist; custom gateways keep their paths. */
function moonshotRoot(base: string): string | undefined {
  return base.match(
    /^(https:\/\/api\.moonshot\.(?:cn|ai))(?:\/v1|\/anthropic(?:\/v1)?)?$/
  )?.[1]
}

function deepseekRoot(base: string): string | undefined {
  return base.match(
    /^(https:\/\/api\.deepseek\.com)(?:\/v1|\/anthropic(?:\/v1)?)?$/
  )?.[1]
}

function vertexProject(key: string) {
  if (!key.startsWith("{")) return undefined
  try {
    const { project_id } = JSON.parse(key) as { project_id?: unknown }
    return typeof project_id === "string" && project_id.trim()
      ? project_id
      : undefined
  } catch {
    return undefined
  }
}

function vertexEndpoint(
  base: string,
  path: string,
  hostname: string,
  protocol: ProtocolName,
  model: string,
  key: string
): string | undefined {
  // Vertex resolves project and location from the base URL first.
  const projectInPath = path.match(/\/projects\/([^/]+)/)?.[1]
  const locationInPath = path.match(/\/locations\/([^/]+)/)?.[1]
  const suffixStart = path.search(/\/v1(?:beta1)?|\/projects/)
  const root =
    suffixStart < 0
      ? base
      : base.slice(0, base.length - path.length + suffixStart)

  if (protocol === "gemini" && !projectInPath && key && !key.startsWith("{")) {
    return `${root}/v1/publishers/google/models/${model}:generateContent`
  }

  const project = projectInPath ?? vertexProject(key) ?? "{project}"
  const location =
    locationInPath ??
    (hostname === "aiplatform.googleapis.com"
      ? "global"
      : (hostname.match(/^(.+)-aiplatform\.googleapis\.com$/)?.[1] ??
        hostname.match(/^aiplatform\.(.+)\.rep\.googleapis\.com$/)?.[1] ??
        "{location}"))
  const scope = `${root}/v1/projects/${project}/locations/${location}`

  switch (protocol) {
    case "gemini":
      return `${scope}/publishers/google/models/${model}:generateContent`
    case "anthropic":
      return `${scope}/publishers/anthropic/models/${model}:rawPredict`
    case "openai_chat":
      return `${scope}/endpoints/openapi/chat/completions`
    default:
      return undefined
  }
}

/** Previews the non-streaming request. Keep path rules in sync with
 * crates/providers/src/upstream, including already-versioned base URLs. */
export function upstreamEndpoint({
  baseUrl,
  protocol,
  provider,
  model = "{model}",
  vertexKey = "",
}: Endpoint): string | undefined {
  const base = baseUrl.trim().replace(/\/+$/, "")
  if (!/^https?:\/\/[^/?#\s]+(?:\/[^?#\s]*)?$/.test(base)) return undefined
  let parsed: URL
  try {
    parsed = new URL(base)
  } catch {
    return undefined
  }
  if (parsed.username || parsed.password) return undefined

  const path = base.slice(base.indexOf("://") + 3).match(/\/.*$/)?.[0] ?? ""
  const route = PATHS[protocol].replace("{model}", () => model)

  if (provider === "azure" || provider === "bedrock") {
    if (
      protocol !== "openai_chat" &&
      protocol !== "openai_responses" &&
      protocol !== "anthropic"
    ) {
      return undefined
    }
    const root =
      provider === "azure"
        ? base.replace(/\/(?:openai|anthropic)(?:\/v1)?$/, "")
        : base.replace(/\/(?:(?:openai|anthropic)(?:\/v1)?|v1)$/, "")
    if (protocol === "anthropic") return `${root}/anthropic/v1${route}`
    if (provider === "bedrock") {
      if (base.endsWith("/v1")) return base + route
      if (parsed.hostname.split(".").includes("bedrock-mantle")) {
        return `${root}/v1${route}`
      }
    }
    return `${root}/openai/v1${route}`
  }

  if (provider === "vertex") {
    return vertexEndpoint(
      base,
      path,
      parsed.hostname,
      protocol,
      model,
      vertexKey.trim()
    )
  }

  const nativeRoot =
    provider === "deepseek"
      ? deepseekRoot(base)
      : provider === "generic"
        ? moonshotRoot(base)
        : undefined
  if (nativeRoot) {
    switch (protocol) {
      case "openai_chat":
        return `${nativeRoot}/v1/chat/completions`
      case "openai_responses":
        return `${nativeRoot}/v1/responses`
      case "anthropic":
        return `${nativeRoot}/anthropic/v1/messages`
    }
  }

  const wireBase =
    provider === "generic"
      ? officialConversation(base)?.bases[protocol]
      : undefined
  const versioned = /\/v\d+(?:(?:alpha|beta)\d*)?$/.test(wireBase ?? path)
  const version = protocol === "gemini" ? "/v1beta" : "/v1"
  return (wireBase ?? base) + (versioned ? "" : version) + route
}

/** The native upstream URLs this configuration can actually use. */
export function upstreamEndpoints(
  config: Endpoint & { allowConversion: boolean }
): { protocol: ProtocolName; url: string }[] {
  const endpoint = upstreamEndpoint(config)
  if (!endpoint) return []
  const endpoints = [{ protocol: config.protocol, url: endpoint }]
  const base = config.baseUrl.trim().replace(/\/+$/, "")
  const nativeRoot =
    config.provider === "deepseek"
      ? deepseekRoot(base)
      : config.provider === "generic"
        ? moonshotRoot(base)
        : undefined
  const official =
    config.provider === "generic"
      ? officialConversation(config.baseUrl)
      : undefined
  const conversationProtocols = [
    "openai_chat",
    "openai_responses",
    "anthropic",
  ] as const
  if (
    config.allowConversion &&
    conversationProtocols.some((p) => p === config.protocol) &&
    (nativeRoot || official?.bases[config.protocol])
  ) {
    for (const protocol of conversationProtocols) {
      if (
        protocol !== config.protocol &&
        (nativeRoot || official?.bases[protocol])
      ) {
        const url = upstreamEndpoint({ ...config, protocol })
        if (url) endpoints.push({ protocol, url })
      }
    }
  }
  return endpoints
}

/** Includes documented vendor endpoints alongside the active channel routes. */
export function upstreamEndpointDetails(
  config: Parameters<typeof upstreamEndpoints>[0],
  preset?: Preset
) {
  const endpoints = upstreamEndpoints(config)
  if (!endpoints.length || !preset || preset.provider !== config.provider)
    return endpoints

  for (const protocol of Object.keys(PATHS) as ProtocolName[]) {
    if (endpoints.some((endpoint) => endpoint.protocol === protocol)) continue
    const presetBase = urlFor(preset, protocol)
    if (!presetBase) continue

    const baseUrl =
      preset.selfHosted || preset.cloud || presetBase === preset.baseUrl
        ? config.baseUrl
        : presetBase
    const url = upstreamEndpoint({ ...config, baseUrl, protocol })
    if (url) endpoints.push({ protocol, url })
  }
  return endpoints
}
