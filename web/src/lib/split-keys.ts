/**
 * Splits pasted upstream keys, as the server's
 * `fastllm_providers::upstream::split_keys` does: whitespace or commas
 * between plain keys, while a JSON object (a Google service account key
 * file, with its spaces and newlines) stays one key.
 */
export function splitKeys(text: string): string[] {
  const keys: string[] = []
  let plain = ""
  const flush = () => {
    keys.push(...plain.split(/[\s,]+/).filter(Boolean))
    plain = ""
  }
  let i = 0
  while (i < text.length) {
    const c = text[i]
    if (c !== "{") {
      plain += c
      i++
      continue
    }
    flush()
    const start = i
    let depth = 0
    let inString = false
    let escaped = false
    for (; i < text.length; i++) {
      const ch = text[i]
      if (inString) {
        if (escaped) escaped = false
        else if (ch === "\\") escaped = true
        else if (ch === '"') inString = false
      } else if (ch === '"') inString = true
      else if (ch === "{") depth++
      else if (ch === "}" && --depth === 0) {
        i++
        break
      }
    }
    keys.push(text.slice(start, i))
  }
  flush()
  return keys
}
