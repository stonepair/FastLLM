/**
 * Form rules shared by every form that sets a spending quota (accounts,
 * members, invitations, portal API keys): the periods, an optional dollar
 * amount, and "a period needs an amount".
 */

import { z } from "zod"

import { MONEY } from "./money"

/** Quota periods, as the API names them. */
export const PERIODS = ["day", "week", "month"] as const

/** A form's period choice: one of {@link PERIODS}, or none. */
export const periodField = z.enum(["none", ...PERIODS])

/** An optional dollar amount, as typed: empty, or at most six decimals. */
export const optionalMoney = z
  .string()
  .trim()
  .refine((v) => v === "" || MONEY.test(v), "accounts.form.amountInvalid")

/** Whether a chosen period has its amount filled in. */
export const periodHasQuota = (v: { period: string; periodQuota: string }) =>
  v.period === "none" || v.periodQuota !== ""

/** Where {@link periodHasQuota}'s error goes, and what it says. */
export const periodQuotaError = {
  path: ["periodQuota"],
  message: "accounts.form.periodQuotaRequired",
}
