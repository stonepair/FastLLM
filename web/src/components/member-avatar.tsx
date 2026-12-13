import { groupTone } from "@/components/group-tag"
import { cn } from "@/lib/utils"

/**
 * A person's avatar: the first character of their name on a tint picked
 * from their id, so the same admin keeps the same colour on every page
 * (the admin list, the audit log).
 */
export function MemberAvatar({
  id,
  name,
  muted,
  className,
}: {
  id: number
  name: string
  /** Greyed out, for a disabled member. */
  muted?: boolean
  className?: string
}) {
  const first = [...name.trim()][0] ?? "?"
  return (
    <span
      aria-hidden="true"
      className={cn(
        "flex size-8 shrink-0 items-center justify-center rounded-full text-sm font-semibold ring-1 select-none ring-inset",
        muted ? "bg-muted text-muted-foreground ring-border" : groupTone(id),
        className
      )}
    >
      {first.toLocaleUpperCase()}
    </span>
  )
}
