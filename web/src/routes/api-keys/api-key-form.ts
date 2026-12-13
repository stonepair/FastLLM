/**
 * The API key form's model: what it validates, its starting values, and
 * when a chosen expiry ends. No React here, so it can be tested.
 */

import { z } from "zod"

import type { ApiKey } from "@/api/types"
import { MONEY, micro } from "@/lib/money"

/** Expiry choices, in days from today. */
export const EXPIRY_DAYS = [7, 30, 90, 365] as const

export const schema = z
  .object({
    name: z.string().trim().min(1, "apiKeys.form.nameRequired"),
    expiry: z.string(),
    expiryDate: z.string(),
    groups: z.array(z.string()),
    /** The credit limit: a preset in dollars, "custom" for `spendLimit`
     * as typed, or "none". */
    limit: z.string(),
    spendLimit: z
      .string()
      .trim()
      .refine(
        (v) => v === "" || MONEY.test(v),
        "apiKeys.form.spendLimitInvalid"
      ),
    /** When the limit starts again: "never" (a total over the API key's
     * life), or a period. */
    reset: z.enum(["never", "day", "week", "month"]),
    rpmLimit: z
      .string()
      .trim()
      .refine(
        (v) => v === "" || /^[1-9]\d*$/.test(v),
        "apiKeys.form.rpmInvalid"
      ),
    tpmLimit: z
      .string()
      .trim()
      .refine(
        (v) => v === "" || /^[1-9]\d*$/.test(v),
        "apiKeys.form.tpmInvalid"
      ),
    enabled: z.boolean(),
  })
  .refine((v) => v.limit !== "custom" || v.spendLimit !== "", {
    path: ["spendLimit"],
    message: "apiKeys.form.spendLimitRequired",
  })
  .refine((v) => v.groups.length > 0, {
    path: ["groups"],
    message: "apiKeys.form.groupsRequired",
  })
  .refine(
    (v) =>
      v.expiry !== "custom" ||
      (v.expiryDate !== "" && endOfDay(v.expiryDate) > Date.now() / 1000),
    { path: ["expiryDate"], message: "apiKeys.form.expiryPast" }
  )

/** The API key form's values. */
export type Values = z.infer<typeof schema>

/** Credit limit presets, in dollars. */
export const LIMITS = ["5", "10", "20", "50", "100", "500"] as const

/** The chosen credit limit in micro-USD; `null` for none. */
export function limitOf(v: Values): number | null {
  if (v.limit === "none") return null
  return micro(v.limit === "custom" ? v.spendLimit : v.limit)
}

/** What the form sends for the credit limit: a lifetime cap, or a quota
 * per period, never both. */
export function limitsOf(v: Values): {
  spend_limit: number | null
  period_quota: { period: "day" | "week" | "month"; quota: number } | null
} {
  const amount = limitOf(v)
  if (amount === null || v.reset === "never")
    return { spend_limit: amount, period_quota: null }
  return { spend_limit: null, period_quota: { period: v.reset, quota: amount } }
}

/** The last second of local day `yyyy-mm-dd`, in Unix seconds. */
export function endOfDay(date: string): number {
  return Math.floor(new Date(`${date}T23:59:59`).getTime() / 1000)
}

/** `yyyy-mm-dd` of Unix seconds, in local time. */
export function dayOf(secs: number): string {
  const d = new Date(secs * 1000)
  const p = (n: number) => String(n).padStart(2, "0")
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`
}

/** The chosen expiry as Unix seconds; `undefined` keeps the current one. */
export function expiryOf(v: Values): number | null | undefined {
  if (v.expiry === "keep") return undefined
  if (v.expiry === "never") return null
  if (v.expiry === "custom") return endOfDay(v.expiryDate)
  return Math.floor(Date.now() / 1000) + Number(v.expiry) * 86_400
}

export function defaults(tk?: ApiKey): Values {
  return {
    name: tk?.name ?? "",
    expiry: tk ? (tk.expires_at === null ? "never" : "keep") : "never",
    expiryDate: tk?.expires_at ? dayOf(tk.expires_at) : "",
    groups: (tk?.groups ?? []).map(String),
    ...limitDefaults(tk),
    rpmLimit: tk?.rpm_limit ? String(tk.rpm_limit) : "",
    tpmLimit: tk?.tpm_limit ? String(tk.tpm_limit) : "",
    enabled: tk?.enabled ?? true,
  }
}

/** The credit limit fields for `tk`: its quota per period if it has one,
 * else its lifetime cap; a preset when the amount is one. */
function limitDefaults(
  tk?: ApiKey
): Pick<Values, "limit" | "spendLimit" | "reset"> {
  const periodic =
    tk?.period !== null && tk?.period !== undefined && tk.period_quota !== null
  const amount = periodic ? tk!.period_quota : (tk?.spend_limit ?? null)
  const reset = periodic ? (tk!.period as Values["reset"]) : "never"
  if (amount === null || amount === undefined)
    return { limit: "none", spendLimit: "", reset }
  const dollars = String(amount / 1_000_000)
  return (LIMITS as readonly string[]).includes(dollars)
    ? { limit: dollars, spendLimit: "", reset }
    : { limit: "custom", spendLimit: dollars, reset }
}
