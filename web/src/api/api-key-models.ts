import type { ProtocolName } from "./types"

export type ConversationProtocol = Exclude<
  ProtocolName,
  "openai_embeddings" | "rerank"
>
export type ApiKeyModels = Partial<Record<ConversationProtocol, string[]>>

export function preferredModel(
  models: readonly string[] | undefined,
  preferred?: string
) {
  return preferred && models?.includes(preferred) ? preferred : models?.[0]
}
