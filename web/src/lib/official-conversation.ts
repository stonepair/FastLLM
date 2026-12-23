import type { ProtocolName } from "@/api/types"

type OfficialConversation = {
  vendor: "zhipu" | "minimax"
  bases: Partial<Record<ProtocolName, string>>
}

/** Mirrors the gateway's exact HTTPS endpoint matching. */
export function officialConversation(
  baseUrl: string
): OfficialConversation | undefined {
  const base = baseUrl.trim().replace(/\/+$/, "")
  const zhipu =
    /^(https:\/\/(?:open\.bigmodel\.cn|api\.z\.ai))(\/api\/(?:paas\/v4|coding\/paas\/v4|v1|anthropic(?:\/v1)?))$/.exec(
      base
    )
  if (zhipu) {
    const [, root, path] = zhipu
    return {
      vendor: "zhipu",
      bases: {
        // The Messages and Responses URLs are shared across key types.
        openai_chat: path.endsWith("/paas/v4") ? base : undefined,
        openai_responses: `${root}/api/v1`,
        anthropic: `${root}/api/anthropic`,
      },
    }
  }
  const minimax =
    /^(https:\/\/(?:api\.minimax\.(?:cn|io)|api-us\.minimax\.io))\/(?:v1|anthropic(?:\/v1)?)$/.exec(
      base
    )
  if (!minimax) return undefined
  const [, root] = minimax
  return {
    vendor: "minimax",
    bases: {
      openai_chat: `${root}/v1`,
      openai_responses: `${root}/v1`,
      anthropic: `${root}/anthropic`,
    },
  }
}
