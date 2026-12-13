/**
 * Rules of the member and invitation forms: the roles a customer
 * account gives, what each form validates, and an invitation's link.
 */

import { z } from "zod"

import {
  optionalMoney,
  periodField,
  periodHasQuota,
  periodQuotaError,
} from "@/lib/quota-form"

/** The member form: a login (new or existing), a role and a quota. */
export const memberSchema = (creating: boolean) =>
  z
    .object({
      username: z.string().trim().min(1, "members.form.usernameRequired"),
      displayName: z.string(),
      /** Empty: add an existing login. */
      password: z
        .string()
        .refine(
          (v) => v === "" || (v.length >= 8 && v.length <= 256),
          "auth.passwordInvalid"
        ),
      role: z.enum(["owner", "admin", "member", "viewer"]),
      period: periodField,
      periodQuota: optionalMoney,
      quota: optionalMoney,
    })
    .refine((v) => !creating || v.username !== "", {
      path: ["username"],
      message: "members.form.usernameRequired",
    })
    .refine(periodHasQuota, periodQuotaError)

/** The member form's values. */
export type MemberValues = z.infer<ReturnType<typeof memberSchema>>

/** The invitation form: the role and quota the invited person gets. */
export const inviteSchema = z
  .object({
    role: z.enum(["owner", "admin", "member", "viewer"]),
    period: periodField,
    periodQuota: optionalMoney,
    quota: optionalMoney,
  })
  .refine(periodHasQuota, periodQuotaError)

/** The invitation form's values. */
export type InviteValues = z.infer<typeof inviteSchema>

/** The link `code` opens. */
export const inviteLink = (code: string) =>
  `${window.location.origin}/invite/${encodeURIComponent(code)}`
