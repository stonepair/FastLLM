/**
 * An account's balance, read the same way everywhere. It is one running
 * account, paid in minus spent, whatever the billing: prepaid spends it
 * down and is refused at zero; postpaid runs negative (owed) until paid,
 * and a positive one is credit its next requests use first.
 */

import type { TFunction } from "i18next"

import { usd } from "@/lib/format"

/** How a balance reads for `billing`: "$12.30" when prepaid; for
 * postpaid "owed $12.30", "credit $12.30" or "$0". */
export function balanceText(
  t: TFunction,
  balance: number,
  billing: string,
  lang: string
): string {
  if (billing === "prepaid") return usd(balance, lang)
  if (balance < 0) return t("balance.owed", { amount: usd(-balance, lang) })
  if (balance > 0) return t("balance.credit", { amount: usd(balance, lang) })
  return usd(0, lang)
}

/** Whether the balance needs a look: a prepaid one spent, or a postpaid
 * one owing. */
export function balanceAlarming(balance: number, billing: string): boolean {
  return billing === "prepaid" ? balance <= 0 : balance < 0
}
