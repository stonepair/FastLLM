import { useState } from "react"
import { useMutation } from "@tanstack/react-query"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { updateGroup } from "@/api/groups"
import type { Upstream, Group } from "@/api/types"
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover"
import { Spinner } from "@/components/ui/spinner"
import { errorText } from "@/i18n/errors"
import { cn } from "@/lib/utils"
import { levelLabel } from "@/routes/upstreams/health"
import { RankBadge, RankIcon } from "@/routes/upstreams/rank-mark"
import { placeChange } from "./model-order"
import { TIERS, WEIGHT, tierOf, type Tier } from "./tiers"

/** A tier as a badge, like the level's: how much of its level's
 * traffic the upstream takes. */
export function TierBadge({ tier, muted }: { tier: Tier; muted?: boolean }) {
  const { t } = useTranslation()
  return (
    <span
      className={cn(
        "inline-flex h-6 items-center rounded-md px-2 text-xs font-medium whitespace-nowrap",
        muted
          ? "text-muted-foreground"
          : tier === "main"
            ? "tone-success ring-1 ring-inset"
            : tier === "standby"
              ? "text-muted-foreground ring-1 ring-border ring-inset"
              : "bg-muted text-foreground"
      )}
    >
      {t(`groups.tier.${tier}`)}
    </span>
  )
}

/**
 * An upstream's level and tier in the group's order, as badges; for those
 * who may change it, a click opens a picker that moves it there at once:
 * to another level (or a new last one), at another tier. It changes the
 * order the card shows: the model's own when it has one, else the
 * group's.
 */
export function PlaceBadges({
  group: g,
  upstreams,
  model,
  upstream: c,
  place,
  levels,
  rank,
  muted,
  canWrite,
}: {
  group: Group
  upstreams: Upstream[]
  /** The model whose order the card shows; `null` for the group's. */
  model: string | null
  upstream: Upstream
  place: { priority: number; weight: number }
  /** The order's priorities, first level first. */
  levels: number[]
  rank: number
  muted: boolean
  canWrite: boolean
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const tier = tierOf(String(place.weight)).tier
  const move = useMutation({
    mutationFn: (to: { priority: number; weight: number }) =>
      updateGroup(g.id, placeChange(g, upstreams, model, c.id, to)),
    onSuccess: () => setOpen(false),
    onError: (e) => toast.error(errorText(t, e)),
  })
  const badges = (
    <span className="flex items-center gap-1">
      <RankBadge rank={rank} muted={muted} />
      <TierBadge tier={tier} muted={muted} />
    </span>
  )
  if (!canWrite) return badges
  // A new level after the last: one below its priority.
  const last = levels.length ? levels[levels.length - 1] : place.priority
  const options = [
    ...levels.map((p, i) => ({ priority: p, rank: i, fresh: false })),
    { priority: last - 1, rank: levels.length, fresh: true },
  ]
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <button
          type="button"
          aria-label={t("groupDetail.changePlace", { name: c.name })}
          className="rounded-md hover:brightness-95 focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none"
          // The row's own click opens the upstream's models.
          onClick={(e) => e.stopPropagation()}
        >
          {badges}
        </button>
      </PopoverTrigger>
      <PopoverContent
        align="start"
        className="w-64 gap-3"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex flex-col gap-1">
          <span className="text-xs font-medium text-muted-foreground">
            {t("groupDetail.placeLevel")}
          </span>
          {options.map((o) => {
            const here = o.priority === place.priority
            return (
              <button
                key={o.priority}
                type="button"
                disabled={move.isPending || here}
                onClick={() =>
                  move.mutate({ priority: o.priority, weight: place.weight })
                }
                className={cn(
                  "flex items-center gap-2 rounded-md px-2 py-1.5 text-left text-sm hover:bg-muted disabled:cursor-default",
                  here && "bg-muted font-medium"
                )}
              >
                <RankIcon rank={o.rank} />
                {levelLabel(t, o.rank)}
                {o.fresh && (
                  <span className="text-xs text-muted-foreground">
                    {t("groupDetail.newLevel")}
                  </span>
                )}
              </button>
            )
          })}
        </div>
        <div className="flex flex-col gap-1">
          <span className="text-xs font-medium text-muted-foreground">
            {t("groupDetail.placeTier")}
          </span>
          {TIERS.map((x) => {
            const here = x === tier
            return (
              <button
                key={x}
                type="button"
                disabled={move.isPending || here}
                onClick={() =>
                  move.mutate({ priority: place.priority, weight: WEIGHT[x] })
                }
                className={cn(
                  "flex flex-col rounded-md px-2 py-1.5 text-left hover:bg-muted disabled:cursor-default",
                  here && "bg-muted"
                )}
              >
                <span className={cn("text-sm", here && "font-medium")}>
                  {t(`groups.tier.${x}`)}
                </span>
                <span className="text-xs text-muted-foreground">
                  {t(`groups.tierHint.${x}`)}
                </span>
              </button>
            )
          })}
        </div>
        {move.isPending && (
          <span className="flex items-center gap-2 text-xs text-muted-foreground">
            <Spinner className="size-3" />
            {t("common.saving")}
          </span>
        )}
      </PopoverContent>
    </Popover>
  )
}
