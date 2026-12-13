import { useTranslation } from "react-i18next"

import { cn } from "@/lib/utils"
import { levelLabel } from "./health"

/**
 * A level's mark: a disc with the level's number (1 for the level tried
 * first), darker the earlier it is, so the order of use reads at a
 * glance next to "Level 1", "Level 2".
 */
export function RankIcon({
  rank,
  muted,
  className,
}: {
  /** 0 for the first level. */
  rank: number
  /** A level only disabled upstreams use. */
  muted?: boolean
  className?: string
}) {
  // One SVG, so the disc and its number share a centre. The number sits
  // on its baseline, half a cap height below the centre: text placed by
  // its box ("central") sits by the font's ascent and descent and lands
  // visibly high.
  return (
    <svg
      viewBox="0 0 16 16"
      aria-hidden="true"
      className={cn("size-4 shrink-0", className)}
    >
      <circle
        cx="8"
        cy="8"
        r="8"
        className={
          muted
            ? "fill-muted-foreground/35"
            : rank === 0
              ? "fill-info"
              : rank === 1
                ? "fill-foreground/80"
                : "fill-muted-foreground/70"
        }
      />
      <text
        x="8"
        y={8 + CAP / 2}
        textAnchor="middle"
        className={cn(
          "font-sans font-semibold tabular-nums",
          rank === 0 && !muted ? "fill-info-foreground" : "fill-background"
        )}
        style={{ fontSize: SIZE }}
      >
        {rank + 1}
      </text>
    </svg>
  )
}

/** The number's size, and the height of a figure at that size (Geist's
 * figures are 0.71 em tall). */
const SIZE = 10
const CAP = SIZE * 0.71

/** The mark and its name: "① Level 1", "② Level 2". */
export function RankBadge({
  rank,
  muted,
  className,
}: {
  rank: number
  muted?: boolean
  className?: string
}) {
  const { t } = useTranslation()
  return (
    <span
      className={cn(
        "inline-flex h-6 items-center gap-1.5 rounded-md pr-2 pl-1 text-xs font-medium whitespace-nowrap",
        muted
          ? "text-muted-foreground"
          : rank === 0
            ? "tone-info ring-1 ring-inset"
            : "bg-muted text-foreground",
        className
      )}
    >
      <RankIcon rank={rank} muted={muted} />
      {levelLabel(t, rank)}
    </span>
  )
}
