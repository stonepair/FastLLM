/**
 * How the audit log names and colours things: an action's tone and icon,
 * an object type's icon, and each object type's fields by their console
 * label, with values formatted as the console shows them (money in
 * dollars, groups and accounts by name).
 */

import { useMemo } from "react"
import { useQuery } from "@tanstack/react-query"
import {
  CircleDollarSign,
  Coins,
  Copy,
  History,
  IdCard,
  KeyRound,
  KeySquare,
  Layers,
  LogIn,
  LogOut,
  Mail,
  MailX,
  Pencil,
  Plus,
  Power,
  PowerOff,
  RefreshCw,
  Server,
  Settings2,
  ShieldAlert,
  Trash2,
  Upload,
  UserPlus,
  UserRound,
  UserMinus,
  type LucideIcon,
} from "lucide-react"
import { useTranslation } from "react-i18next"

import { usersQuery } from "@/api/accounts"
import { groupsQuery } from "@/api/groups"
import { usd, ratio } from "@/lib/format"
import { type FieldLabels } from "@/components/audit-timeline"
import { UPSTREAM_FIELDS } from "@/routes/upstreams/upstream-history"

/** What the log is about, as `object_type`. */
export const TYPES = [
  "upstream",
  "group",
  "api_key",
  "user",
  "member",
  "price",
  "price_catalog",
  "access_token",
  "session",
  "settings",
] as const
export type ObjectType = (typeof TYPES)[number]

/** Every action the gateway records, by object type. */
export const ACTIONS: Record<ObjectType, string[]> = {
  upstream: ["create", "update", "enable", "disable", "delete"],
  group: ["create", "update", "delete"],
  api_key: ["create", "update", "reveal", "regenerate", "delete"],
  user: [
    "create",
    "signup",
    "update",
    "upgrade",
    "balance",
    "invite",
    "invite_revoke",
    "join",
    "delete",
  ],
  member: ["create", "update", "password", "leave", "delete"],
  price: ["set", "import", "delete"],
  price_catalog: ["apply", "rollback"],
  access_token: ["create", "delete"],
  session: [
    "login",
    "login_failed",
    "logout",
    "token_reused",
    "revoke",
    "revoke_others",
  ],
  settings: ["update"],
}

export const TYPE_ICON: Record<ObjectType, LucideIcon> = {
  upstream: Server,
  group: Layers,
  api_key: KeyRound,
  user: IdCard,
  member: UserRound,
  price: CircleDollarSign,
  price_catalog: Layers,
  access_token: KeySquare,
  session: LogIn,
  settings: Settings2,
}

/** Kinds of action, each with its own colour. */
export type Tone =
  "create" | "update" | "delete" | "off" | "sensitive" | "alert" | "session"

export const TONE: Record<Tone, string> = {
  create: "tone-success",
  update: "tone-info",
  delete: "tone-danger",
  off: "tone-neutral",
  sensitive: "tone-warning",
  alert: "tone-danger",
  session: "tone-c7",
}

/** An action's tone and icon, from its verb. */
export function actionStyle(action: string): { tone: Tone; icon: LucideIcon } {
  const verb = action.slice(action.indexOf(".") + 1)
  switch (action) {
    case "session.login_failed":
    case "session.token_reused":
      return { tone: "alert", icon: ShieldAlert }
    case "session.login":
      return { tone: "session", icon: LogIn }
    case "session.logout":
    case "session.revoke":
    case "session.revoke_others":
      return { tone: "session", icon: LogOut }
    case "user.balance":
      return { tone: "sensitive", icon: Coins }
    case "api_key.reveal":
      return { tone: "sensitive", icon: Copy }
    case "api_key.regenerate":
      return { tone: "sensitive", icon: RefreshCw }
    case "member.password":
      return { tone: "sensitive", icon: KeyRound }
    case "user.invite":
      return { tone: "create", icon: Mail }
    case "user.invite_revoke":
      return { tone: "off", icon: MailX }
    case "user.join":
    case "user.signup":
      return { tone: "create", icon: UserPlus }
    case "member.leave":
      return { tone: "off", icon: UserMinus }
    case "price.import":
      return { tone: "update", icon: Upload }
    case "price_catalog.apply":
      return { tone: "update", icon: RefreshCw }
    case "price_catalog.rollback":
      return { tone: "update", icon: History }
  }
  switch (verb) {
    case "create":
      return { tone: "create", icon: Plus }
    case "delete":
      return { tone: "delete", icon: Trash2 }
    case "enable":
      return { tone: "create", icon: Power }
    case "disable":
      return { tone: "off", icon: PowerOff }
    default:
      return { tone: "update", icon: Pencil }
  }
}

/** Field labels per object type (translation keys). */
const LABELS: Record<ObjectType, Record<string, string>> = {
  upstream: UPSTREAM_FIELDS.labels,
  // Settings by their key, at every level.
  settings: {
    signup: "settings.platform.signup",
    builtin_prices: "settings.platform.builtinPrices",
    time_zone: "settings.platform.timeZone",
    billing_reserve: "settings.platform.reserve",
    billing_default_max_tokens: "settings.platform.defaultMaxTokens",
    billing_max_output_tokens: "settings.platform.maxOutputTokens",
    billing_max_input_tokens: "settings.platform.maxInputTokens",
    log_retention_days: "settings.platform.logRetention",
    audit_retention_days: "settings.platform.auditRetention",
    default_api_key_groups: "settings.account.apiKeyGroups",
    default_invite_role: "settings.account.inviteRole",
    language: "shell.language",
    theme: "shell.theme",
  },
  group: {
    name: "groups.form.name",
    description: "groups.form.descriptionLabel",
    upstreams: "groups.form.sectionUpstreams",
    api_keys: "groups.form.sectionApiKeys",
    price_ratio: "groups.form.ratio",
    visibility: "groups.form.sectionAccess",
    accounts: "groups.col.accounts",
    orgs: "groupSettings.grantOrgs",
  },
  api_key: {
    name: "apiKeys.form.name",
    enabled: "apiKeys.form.enabled",
    expires_at: "apiKeys.form.expiry",
    groups: "apiKeys.form.sectionAccess",
    user_id: "apiKeys.form.owner",
    spend_limit: "apiKeys.form.spendLimit",
    rpm_limit: "apiKeys.form.rpmLimit",
    tpm_limit: "apiKeys.form.tpmLimit",
    period: "accounts.form.period",
    period_quota: "accounts.form.periodQuota",
    hint: "apiKeys.form.key",
  },
  user: {
    name: "accounts.form.name",
    remark: "accounts.form.remark",
    enabled: "accounts.form.enabled",
    billing: "accounts.form.sectionBilling",
    balance: "accounts.col.balance",
    quota: "accounts.form.totalQuota",
    period: "accounts.form.period",
    period_quota: "accounts.form.periodQuota",
    alert_at: "accounts.form.alertAt",
    rpm_limit: "accounts.form.rpmLimit",
    tpm_limit: "accounts.form.tpmLimit",
    groups: "accounts.form.sectionGroups",
    kind: "accounts.form.kind",
    member_limit: "accounts.form.memberLimit",
    tags: "tags.title",
  },
  member: {
    username: "members.form.username",
    display_name: "members.form.displayName",
    role: "members.form.role",
    enabled: "accounts.form.enabled",
    password: "members.form.password",
    quota: "accounts.form.totalQuota",
    period: "accounts.form.period",
    period_quota: "accounts.form.periodQuota",
  },
  price: {
    model: "prices.col.model",
    input: "prices.col.input",
    output: "prices.col.output",
    cache_read: "prices.col.cacheRead",
    cache_write: "prices.col.cacheWrite",
    cache_write_long: "prices.form.cacheWriteLong",
    per_request: "prices.form.perRequest",
    tiers: "audit.field.tiers",
    service_tiers: "audit.field.serviceTiers",
    fast_ratio: "audit.field.fastRatio",
    input_audio: "audit.field.inputAudio",
    output_audio: "audit.field.outputAudio",
  },
  access_token: { name: "apiKeys.form.name" },
  price_catalog: {
    version: "prices.catalog.version",
    date: "prices.catalog.date",
  },
  session: { username: "members.form.username" },
}

/** Money fields in micro-USD, by object type. */
const MONEY: Partial<Record<ObjectType, Set<string>>> = {
  api_key: new Set(["spend_limit", "period_quota", "spent"]),
  user: new Set(["balance", "quota", "period_quota"]),
  member: new Set(["quota", "period_quota"]),
  price: new Set([
    "input",
    "output",
    "cache_read",
    "cache_write",
    "cache_write_long",
    "per_request",
    "input_audio",
    "output_audio",
  ]),
}

/**
 * The labels and value formatting of each object type's fields, for the
 * audit list and the entry drawer.
 */
export function useAuditFields(): (type: string) => FieldLabels {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const groups = useQuery(groupsQuery)
  const users = useQuery(usersQuery)
  return useMemo(() => {
    const groupName = new Map((groups.data ?? []).map((g) => [g.id, g.name]))
    const userName = new Map((users.data ?? []).map((u) => [u.id, u.name]))
    const names = (v: unknown, of: Map<number, string>) =>
      Array.isArray(v)
        ? v.length === 0
          ? "—"
          : v.map((id) => of.get(Number(id)) ?? `#${id}`).join("、")
        : undefined
    const make = (kind: ObjectType): FieldLabels => {
      const money = MONEY[kind]
      const fields: FieldLabels = {
        labels: LABELS[kind] ?? {},
        format: (field, v) => {
          if (money?.has(field) && typeof v === "number") return usd(v, lang)
          if (field === "groups") return names(v, groupName)
          if (
            kind === "group" &&
            field === "price_ratio" &&
            typeof v === "number"
          )
            return ratio(v)
          if (
            kind === "price" &&
            field === "fast_ratio" &&
            typeof v === "number"
          )
            return ratio(v)
          if (kind === "group" && field === "visibility")
            return t(
              `groups.visibility.${v === "public" ? "public" : "private"}`
            )
          // Each `{id, price_ratio}`: a ratio of its own shown after.
          if (kind === "group" && field === "accounts" && Array.isArray(v))
            return v.length === 0
              ? "—"
              : v
                  .map((a: { id?: number; price_ratio?: number | null }) => {
                    const n = userName.get(Number(a.id)) ?? `#${a.id}`
                    return a.price_ratio == null
                      ? n
                      : `${n} (${ratio(a.price_ratio)})`
                  })
                  .join("、")
          if (field === "user_id")
            return v === null ? "—" : (userName.get(v as number) ?? `#${v}`)
          if (field === "expires_at")
            return v === null
              ? t("apiKeys.form.expiryNever")
              : typeof v === "number"
                ? new Date(v * 1000).toLocaleDateString("sv-SE")
                : undefined
          if (field === "billing" && typeof v === "string")
            return v === "postpaid"
              ? t("accounts.postpaid")
              : t("accounts.prepaid")
          if (field === "period")
            return typeof v === "string"
              ? t(`accounts.periodName.${v as "day"}`, { defaultValue: v })
              : t("accounts.form.periodNone")
          if (field === "alert_at" && typeof v === "number") return `${v}%`
          if (field === "kind" && typeof v === "string")
            return t(`invites.kind.${v as "team"}`, { defaultValue: v })
          if (field === "role" && typeof v === "string")
            return t(`members.role.${v as "owner"}`, {
              defaultValue: t(`accountMembers.role.${v as "owner"}`, {
                defaultValue: v,
              }),
            })
          if (field === "password") return t("audit.passwordChanged")
          return undefined
        },
      }
      return fields
    }
    const byType = Object.fromEntries(TYPES.map((k) => [k, make(k)])) as Record<
      ObjectType,
      FieldLabels
    >
    const none: FieldLabels = { labels: {} }
    return (type: string) => byType[type as ObjectType] ?? none
  }, [groups.data, users.data, t, lang])
}

/** A field's label, or its API name when it has none. */
export function fieldLabel(
  t: (k: "upstreams.form.name") => string,
  fields: FieldLabels,
  field: string
): string {
  const key = fields.labels[field]
  return key ? t(key as "upstreams.form.name") : field
}
