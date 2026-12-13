import type { ComponentProps } from "react"

import { cn } from "@/lib/utils"

/**
 * An upstream group as a coloured, rounded tag. Each group keeps the same
 * colour everywhere (picked from its id), so the same group is
 * recognised at a glance across the upstream list, the groups page and
 * dialogs. Group tags are the only decorative colour in the console;
 * the accent and status colours keep their meaning elsewhere.
 *
 * The hues are spaced around the wheel and drawn as a light tint with
 * strong text, readable in both themes.
 */
const HUES = [
  "tone-c1",
  "tone-c2",
  "tone-c3",
  "tone-c4",
  "tone-c5",
  "tone-c6",
  "tone-c7",
  "tone-c8",
] as const

/** The tag classes for group `id`. */
export function groupTone(id: number): string {
  return HUES[(((id - 1) % HUES.length) + HUES.length) % HUES.length]
}

/**
 * A group's tag. With `models`, the count of models the group gives sits
 * at its end, in a small pill of its own; `onModels` makes the pill a
 * button (it stops the click, so the tag can sit inside a link, a
 * toggle or a row).
 */
export function GroupTag({
  id,
  name,
  models,
  onModels,
  modelsLabel,
  className,
  ...props
}: {
  id: number
  name: string
  /** How many models the group gives; shown at the end when given. */
  models?: number
  onModels?: () => void
  /** The pill's accessible name, e.g. "team: 12 models". */
  modelsLabel?: string
} & Omit<ComponentProps<"span">, "id">) {
  const count =
    models === undefined ? null : onModels ? (
      <span
        role="button"
        tabIndex={0}
        aria-label={modelsLabel}
        title={modelsLabel}
        onClick={(e) => {
          e.preventDefault()
          e.stopPropagation()
          onModels()
        }}
        onPointerDown={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if (e.key !== "Enter" && e.key !== " ") return
          e.preventDefault()
          e.stopPropagation()
          onModels()
        }}
        className="-mr-1 ml-1 inline-flex h-4 min-w-4 shrink-0 cursor-pointer items-center justify-center rounded-sm bg-current/15 px-1 text-[10px] leading-none tabular-nums hover:bg-current/25 focus-visible:ring-2 focus-visible:ring-current/40 focus-visible:outline-none"
      >
        {models}
      </span>
    ) : (
      <span
        title={modelsLabel}
        className="-mr-1 ml-1 inline-flex h-4 min-w-4 shrink-0 items-center justify-center rounded-sm bg-current/15 px-1 text-[10px] leading-none tabular-nums"
      >
        {models}
      </span>
    )
  return (
    <span
      className={cn(
        "inline-flex h-6 min-w-0 items-center rounded-md px-2 text-xs font-medium ring-1 ring-inset",
        models === undefined ? "max-w-32" : "max-w-40",
        groupTone(id),
        className
      )}
      title={name}
      {...props}
    >
      <span className="truncate">{name}</span>
      {count}
    </span>
  )
}

/**
 * A group's logo: a tile in the group's colour with the first character
 * of its name, at the size of the other list tiles (vendors, account
 * kinds). Generated, so every group has one without configuring it.
 */
export function GroupTile({
  id,
  name,
  size = "md",
  className,
}: {
  id: number
  name: string
  size?: "sm" | "md"
  className?: string
}) {
  // The first character as the reader sees it: a CJK character, or a
  // letter upper-cased; an emoji stays whole.
  const first = [...name.trim()][0] ?? "?"
  return (
    <span
      aria-hidden="true"
      className={cn(
        "flex shrink-0 items-center justify-center font-semibold ring-1 select-none ring-inset",
        size === "md"
          ? "size-8 rounded-md text-sm"
          : "size-5 rounded-sm text-[10px]",
        groupTone(id),
        className
      )}
    >
      {first.toLocaleUpperCase()}
    </span>
  )
}

/**
 * The tile for "in no group": the shape of a group's tile, but dashed
 * and empty, so it reads as the absence of a group rather than one more
 * group with a colour of its own.
 */
export function NoGroupTile({
  size = "md",
  className,
}: {
  size?: "sm" | "md"
  className?: string
}) {
  return (
    <span
      aria-hidden="true"
      className={cn(
        "flex shrink-0 items-center justify-center border border-dashed border-muted-foreground/50 text-muted-foreground",
        size === "md" ? "size-8 rounded-md" : "size-5 rounded-sm",
        className
      )}
    >
      <span
        className={cn(
          "rounded-full bg-current",
          size === "md" ? "h-0.5 w-3" : "h-px w-2"
        )}
      />
    </span>
  )
}
