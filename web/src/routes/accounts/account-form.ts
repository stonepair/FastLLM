/**
 * The account form's model: what it validates, the values it starts
 * from, and the update it sends. No React here, so it can be tested.
 */

import { z } from "zod"

import type { UpdateUserRequest, User } from "@/api/types"
import { filledTags } from "@/components/tag-editor"
import { dollars, micro } from "@/lib/money"
import {
  optionalMoney,
  periodField,
  periodHasQuota,
  periodQuotaError,
} from "@/lib/quota-form"

const wholeOrEmpty = z
  .string()
  .trim()
  .refine((v) => v === "" || /^[1-9]\d*$/.test(v), "accounts.form.limitInvalid")

export const schema = (creating: boolean) =>
  z
    .object({
      name: z.string().trim().min(1, "accounts.form.nameRequired"),
      kind: z.enum(["personal", "team"]),
      /** A new account's owner: a new login, made with it. */
      ownerUsername: z.string().trim(),
      ownerPassword: z.string(),
      remark: z.string(),
      billing: z.enum(["prepaid", "postpaid"]),
      balance: optionalMoney,
      period: periodField,
      periodQuota: optionalMoney,
      quota: optionalMoney,
      alertAt: z
        .string()
        .trim()
        .refine(
          (v) => /^\d+$/.test(v) && Number(v) >= 1 && Number(v) <= 100,
          "accounts.form.alertInvalid"
        ),
      rpmLimit: wholeOrEmpty,
      tpmLimit: wholeOrEmpty,
      memberLimit: wholeOrEmpty,
      enabled: z.boolean(),
      groups: z.array(z.string()),
      tags: z.array(z.object({ key: z.string(), value: z.string() })),
      /** A team's organization, by id; "" for none. */
      org: z.string(),
    })
    .refine(periodHasQuota, periodQuotaError)
    .refine((v) => !creating || v.ownerUsername !== "", {
      path: ["ownerUsername"],
      message: "auth.usernameRequired",
    })
    .refine(
      (v) =>
        !creating ||
        (v.ownerPassword.length >= 8 && v.ownerPassword.length <= 256),
      { path: ["ownerPassword"], message: "auth.passwordInvalid" }
    )

/** The account form's values. */
export type Values = z.infer<ReturnType<typeof schema>>

export function defaults(u?: User): Values {
  return {
    name: u?.name ?? "",
    kind: u?.kind === "team" ? "team" : "personal",
    ownerUsername: "",
    ownerPassword: "",
    remark: u?.remark ?? "",
    billing: u?.billing === "postpaid" ? "postpaid" : "prepaid",
    balance: "",
    period: (u?.period as Values["period"] | null) ?? "none",
    periodQuota: dollars(u?.period_quota),
    quota: dollars(u?.quota),
    alertAt: String(u?.alert_at ?? 80),
    rpmLimit: u?.rpm_limit ? String(u.rpm_limit) : "",
    tpmLimit: u?.tpm_limit ? String(u.tpm_limit) : "",
    memberLimit: u?.member_limit ? String(u.member_limit) : "",
    enabled: u?.enabled ?? true,
    groups: (u?.groups ?? []).map(String),
    tags: u?.tags ?? [],
    org: u?.org ? String(u.org.id) : "",
  }
}

/**
 * What switching `account` to `to` does with its balance, which is one
 * running account (paid in minus spent) whatever the billing:
 * - `blocked`: to prepaid with nothing left. Requests are refused until
 *   the balance is above zero; `owed` is what that takes.
 * - `credit`: to postpaid with money left. It is kept, and the next
 *   requests use it first.
 * - `none`: no switch, or nothing to say.
 */
export type BillingSwitch =
  | { kind: "none" }
  | { kind: "blocked"; owed: number }
  | { kind: "credit"; left: number }

export function billingSwitch(
  account: Pick<User, "billing" | "balance"> | undefined,
  to: "prepaid" | "postpaid"
): BillingSwitch {
  if (!account || account.billing === to) return { kind: "none" }
  if (to === "prepaid" && account.balance <= 0)
    return { kind: "blocked", owed: Math.max(0, -account.balance) }
  if (to === "postpaid" && account.balance > 0)
    return { kind: "credit", left: account.balance }
  return { kind: "none" }
}

/** `/users/new` and `/users/$id`: an account. */

/** The settings an account takes from the form. `account` is the one
 * being edited, if any: only a personal account can become a team. */
export function toUpdate(v: Values, account?: User): UpdateUserRequest {
  return {
    name: v.name.trim(),
    billing: v.billing,
    remark: v.remark.trim() || null,
    quota: v.quota === "" ? null : micro(v.quota),
    period_quota:
      v.period === "none"
        ? null
        : { period: v.period, quota: micro(v.periodQuota) },
    alert_at: Number(v.alertAt),
    rpm_limit: v.rpmLimit === "" ? null : Number(v.rpmLimit),
    tpm_limit: v.tpmLimit === "" ? null : Number(v.tpmLimit),
    // One person's account has no seats to cap.
    ...(v.kind === "team" && {
      member_limit: v.memberLimit === "" ? null : Number(v.memberLimit),
    }),
    enabled: v.enabled,
    groups: v.groups.map(Number),
    tags: filledTags(v.tags),
    // A team's organization, when it changed: it moves, or leaves.
    ...(v.kind === "team" &&
      account &&
      String(account.org?.id ?? "") !== v.org && {
        org_id: v.org === "" ? null : Number(v.org),
      }),
    // Switching billing may pay in at once, in the same save: the server
    // settles first, then changes the billing and the balance together.
    ...(account &&
      account.billing !== v.billing &&
      v.balance !== "" &&
      micro(v.balance) > 0 && { add_balance: micro(v.balance) }),
  }
}
