const ALPHABET = "abcdefghijklmnopqrstuvwxyz0123456789"

/**
 * A name for a new upstream: the vendor's id and four random letters or
 * digits, like `openai-k3f9`. Tries again while `taken` has it.
 */
export function randomName(
  prefix: string,
  taken: ReadonlySet<string> = new Set()
): string {
  for (;;) {
    const bytes = crypto.getRandomValues(new Uint8Array(4))
    const tail = Array.from(bytes, (b) => ALPHABET[b % ALPHABET.length]).join(
      ""
    )
    const name = `${prefix}-${tail}`
    if (!taken.has(name)) return name
  }
}
