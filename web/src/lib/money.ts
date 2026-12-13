/** Dollar amounts as typed in forms, and their micro-USD value. */

/** 0, 12, 12.5: at most 6 decimals, no sign. */
export const MONEY = /^\d+(\.\d{1,6})?$/

/** Dollars as typed to micro-USD, without going through a float. */
export function micro(dollars: string): number {
  const [whole, frac = ""] = dollars.trim().split(".")
  return Number(whole) * 1_000_000 + Number(frac.padEnd(6, "0"))
}

/** micro-USD as typed dollars, for an input's starting value. */
export function dollars(micro: number | null | undefined): string {
  return micro === null || micro === undefined ? "" : String(micro / 1_000_000)
}
