import { User, Users } from "lucide-react"
import { useTranslation } from "react-i18next"

import type { TFunction } from "i18next"

import { cn } from "@/lib/utils"

/** "3 people", or "3 / 10 people" when capped. */
function peopleText(
  t: TFunction,
  members: number,
  limit: number | null | undefined
): string {
  return limit == null
    ? t("accountSwitch.people", { count: members })
    : t("accountSwitch.peopleOf", { count: members, limit })
}

export type AccountKind = "personal" | "team"

const kindOf = (k: string): AccountKind => (k === "team" ? "team" : "personal")

/**
 * One person or a group: the mark of a personal or team account, the
 * same wherever an account is shown. A team carries the accent; a
 * personal account stays quiet.
 */
export function AccountKindIcon({
  kind,
  className,
}: {
  kind: string
  className?: string
}) {
  const { t } = useTranslation()
  const k = kindOf(kind)
  const Icon = k === "team" ? Users : User
  return (
    <Icon
      role="img"
      aria-label={t(`accountSwitch.kind.${k}`)}
      className={cn(
        "size-4 shrink-0",
        k === "team" ? "text-primary" : "text-muted-foreground",
        className
      )}
    />
  )
}

/** The account's kind as a small labelled badge; a team's says how many
 * people are in it when `members` is given. */
export function AccountKindBadge({
  kind,
  members,
  limit,
}: {
  kind: string
  members?: number
  /** The most members it may have, if capped. */
  limit?: number | null
}) {
  const { t } = useTranslation()
  const k = kindOf(kind)
  return (
    <span
      className={cn(
        "inline-flex items-center gap-1 rounded-md border px-1.5 py-0.5 text-xs font-medium",
        k === "team"
          ? "border-0 tone-info ring-1 ring-inset"
          : "text-muted-foreground"
      )}
    >
      <AccountKindIcon kind={k} className="size-3.5 text-current" />
      {t(`accountSwitch.kind.${k}`)}
      {k === "team" && members !== undefined && (
        <span className="font-normal opacity-80">
          · {peopleText(t, members, limit)}
        </span>
      )}
    </span>
  )
}

/** "3 people", in small muted type, for a team only. */
export function MemberCount({
  kind,
  members,
  limit,
  className,
}: {
  kind: string
  members: number
  /** The most members it may have, if capped. */
  limit?: number | null
  className?: string
}) {
  const { t } = useTranslation()
  if (kindOf(kind) !== "team") return null
  const full = limit != null && members >= limit
  return (
    <span
      className={cn(
        "text-xs font-normal tabular-nums",
        full ? "text-warning" : "text-muted-foreground",
        className
      )}
    >
      {peopleText(t, members, limit)}
    </span>
  )
}

/**
 * A square tile with the kind's mark, where an avatar would go (the
 * account menu).
 */
export function AccountKindTile({ kind }: { kind: string }) {
  const k = kindOf(kind)
  return (
    <span
      className={cn(
        "flex size-8 shrink-0 items-center justify-center rounded-md",
        k === "team" ? "bg-primary/10" : "bg-muted"
      )}
    >
      <AccountKindIcon kind={k} />
    </span>
  )
}
