import { useState } from "react"
import { ArrowDown, ArrowUp, ListEnd, Search } from "lucide-react"
import { useTranslation } from "react-i18next"

import type { Upstream } from "@/api/types"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
import { Input } from "@/components/ui/input"
import { Slider } from "@/components/ui/slider"
import { VendorIcon } from "@/components/vendor-icon"
import { percent } from "@/lib/format"
import { cn } from "@/lib/utils"
import { hostOf } from "@/lib/vendors"
import { isLive } from "@/routes/upstreams/health"
import { RankBadge } from "@/routes/upstreams/rank-mark"
import {
  fromLevels,
  levelShares,
  moveLevel,
  splitBelow,
  toLevels,
} from "./levels"
import type { Typed } from "./model-order"
import {
  SLIDER,
  TIERS,
  type Tier,
  setTier,
  tally,
  tierOf,
  tierShares,
} from "./tiers"

/** Levels with more upstreams than this fold their standard ones away. */
const FOLD_AT = 8

/**
 * An order as levels: the upstreams tried first, then each fallback.
 * Within a level, traffic is split by tier (main, standard, light,
 * standby), never typed as a number; see `./tiers`. Upstreams move
 * between levels with the arrows, or split off into a new level below;
 * priorities are worked out on save (`./levels`).
 *
 * Built for levels of any size: each shows a tally of its tiers, and a
 * large one lists only the upstreams not at standard until asked, with a
 * search and ticks to set a tier or move many at once.
 *
 * `showShares` (only for one model, where a level's upstreams are known)
 * adds each upstream's share and each tier's share of the level; without
 * it levels read "Level 1", "Level 2".
 */
export function OrderEditor({
  upstreams,
  value,
  onChange,
  invalid,
  readOnly = false,
  showShares = true,
}: {
  upstreams: Upstream[]
  value: Typed[]
  onChange: (next: Typed[]) => void
  invalid: boolean
  /** Shows the order and what it means, without controls. */
  readOnly?: boolean
  /** Shows shares of each level's traffic. */
  showShares?: boolean
}) {
  const { t } = useTranslation()
  const byId = new Map(upstreams.map((c) => [c.id, c]))
  const known = value.filter((m) => byId.has(m.id))
  const levels = toLevels(known)
  const [picked, setPicked] = useState<Set<number>>(new Set())
  const save = (next: Typed[][]) => onChange(fromLevels(next))
  const tier = (ids: Set<number>, to: Tier) => {
    onChange(setTier(value, ids, to))
    setPicked(new Set())
  }
  const move = (ids: Set<number>, by: -1 | 1) => {
    let next = levels
    for (const id of ids) next = moveLevel(next, id, by)
    save(next)
    setPicked(new Set())
  }

  if (known.length === 0)
    return (
      <p className="text-sm text-muted-foreground">
        {t("groups.form.orderEmpty")}
      </p>
    )
  return (
    <div className="flex flex-col gap-3">
      {!readOnly && picked.size > 0 && (
        <div className="sticky top-2 z-10 flex flex-wrap items-center gap-2 rounded-md border bg-background/95 px-3 py-2 shadow-sm backdrop-blur">
          <span className="text-sm font-medium tabular-nums">
            {t("groups.form.picked", { count: picked.size })}
          </span>
          <span className="text-sm text-muted-foreground">
            {t("groups.form.setTier")}
          </span>
          {TIERS.map((x) => (
            <Button
              key={x}
              type="button"
              size="sm"
              variant="outline"
              onClick={() => tier(picked, x)}
            >
              {t(`groups.tier.${x}`)}
            </Button>
          ))}
          <span className="mx-1 h-4 w-px bg-border" aria-hidden />
          <Button
            type="button"
            size="sm"
            variant="outline"
            onClick={() => move(picked, -1)}
          >
            <ArrowUp data-icon="inline-start" />
            {t("groups.form.moveUpMany")}
          </Button>
          <Button
            type="button"
            size="sm"
            variant="outline"
            onClick={() => move(picked, 1)}
          >
            <ArrowDown data-icon="inline-start" />
            {t("groups.form.moveDownMany")}
          </Button>
          <Button
            type="button"
            size="sm"
            variant="ghost"
            className="ml-auto"
            onClick={() => setPicked(new Set())}
          >
            {t("groups.form.unpick")}
          </Button>
        </div>
      )}
      <ol className="flex flex-col gap-3">
        {levels.map((level, i) => (
          <Level
            key={level.map((m) => m.id).join("-")}
            index={i}
            count={levels.length}
            level={level}
            byId={byId}
            invalid={invalid}
            readOnly={readOnly}
            showShares={showShares}
            picked={picked}
            onPick={(ids, on) =>
              setPicked((p) => {
                const n = new Set(p)
                for (const id of ids) {
                  if (on) n.add(id)
                  else n.delete(id)
                }
                return n
              })
            }
            onTier={(id, to) => tier(new Set([id]), to)}
            onEven={() => tier(new Set(level.map((m) => m.id)), "standard")}
            onMove={(id, by) => save(moveLevel(levels, id, by))}
            onSplit={(id) => save(splitBelow(levels, id))}
          />
        ))}
      </ol>
    </div>
  )
}

/** One level: its rank, a tally of its tiers, and its upstreams. */
function Level({
  index: i,
  count,
  level,
  byId,
  invalid,
  readOnly,
  showShares,
  picked,
  onPick,
  onTier,
  onEven,
  onMove,
  onSplit,
}: {
  index: number
  count: number
  level: Typed[]
  byId: Map<number, Upstream>
  invalid: boolean
  readOnly: boolean
  showShares: boolean
  picked: Set<number>
  onPick: (ids: number[], on: boolean) => void
  onTier: (id: number, tier: Tier) => void
  onEven: () => void
  onMove: (id: number, by: -1 | 1) => void
  onSplit: (id: number) => void
}) {
  const { t } = useTranslation()
  const [q, setQ] = useState("")
  const [all, setAll] = useState(false)
  const liveIn = level.filter((m) => isLive(byId.get(m.id)!))
  const shares = levelShares(liveIn)
  const counts = tally(level.map((m) => m.weight))
  const perTier = showShares ? tierShares(liveIn.map((m) => m.weight)) : null
  const big = level.length > FOLD_AT
  const f = q.trim().toLowerCase()
  const hits = level.filter((m) => {
    if (!f) return true
    const c = byId.get(m.id)!
    return (
      c.name.toLowerCase().includes(f) ||
      c.base_url.toLowerCase().includes(f) ||
      c.tags.some((x) => `${x.key}:${x.value}`.toLowerCase().includes(f))
    )
  })
  // A big level lists the exceptions (not at standard) until asked; a
  // search shows every match.
  const shown =
    big && !all && !f
      ? hits.filter((m) => {
          const r = tierOf(m.weight)
          return r.custom || r.tier !== "standard"
        })
      : hits
  const folded = hits.length - shown.length
  const allPicked = hits.length > 0 && hits.every((m) => picked.has(m.id))

  return (
    <li
      className={cn(
        "rounded-panel border bg-card",
        invalid && "border-destructive"
      )}
    >
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2 border-b px-3 py-2">
        {!readOnly && (
          <Checkbox
            aria-label={t("groups.form.pickLevel", { n: i + 1 })}
            checked={allPicked}
            onCheckedChange={(on) =>
              onPick(
                hits.map((m) => m.id),
                on === true
              )
            }
          />
        )}
        <RankBadge rank={i} muted={liveIn.length === 0} />
        <span className="text-xs text-muted-foreground">
          {t("groups.form.levelCount", { count: level.length })}
          {level.length > 1 &&
            ` · ${TIERS.filter((x) => counts.by[x] > 0)
              .map(
                (x) =>
                  `${t(`groups.tier.${x}`)} ${counts.by[x]}${
                    perTier && perTier[x].all > 0
                      ? ` (${percent(perTier[x].all, 1)})`
                      : ""
                  }`
              )
              .concat(
                counts.custom > 0
                  ? [`${t("groups.tier.custom")} ${counts.custom}`]
                  : []
              )
              .join(" · ")}`}
        </span>
        {!readOnly && level.length > 1 && (
          <Button
            type="button"
            size="sm"
            variant="ghost"
            className="ml-auto h-7"
            onClick={onEven}
          >
            {t("groups.form.evenSplit")}
          </Button>
        )}
      </div>
      {big && (
        <div className="flex flex-wrap items-center gap-2 border-b px-3 py-2">
          <div className="relative w-full sm:w-64">
            <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
            <Input
              className="h-8 pl-8"
              placeholder={t("groups.form.findInLevel")}
              aria-label={t("groups.form.findInLevel")}
              value={q}
              onChange={(e) => setQ(e.target.value)}
            />
          </div>
        </div>
      )}
      <ul className="divide-y">
        {shown.map((m) => (
          <Member
            key={m.id}
            member={m}
            upstream={byId.get(m.id)!}
            share={shares.get(m.id) ?? null}
            alone={liveIn.length <= 1}
            showShares={showShares}
            readOnly={readOnly}
            picked={picked.has(m.id)}
            onPick={(on) => onPick([m.id], on)}
            onTier={(x) => onTier(m.id, x)}
            canUp={!(i === 0 && level.length === 1)}
            canDown={!(i === count - 1 && level.length === 1)}
            canSplit={level.length > 1}
            onMove={(by) => onMove(m.id, by)}
            onSplit={() => onSplit(m.id)}
          />
        ))}
        {shown.length === 0 && (
          <li className="px-3 py-2.5 text-sm text-muted-foreground">
            {t("filter.noMatch")}
          </li>
        )}
      </ul>
      {big && !f && (all || folded > 0) && (
        <button
          type="button"
          className="w-full border-t px-3 py-2 text-left text-sm text-muted-foreground hover:bg-muted/50"
          onClick={() => setAll(!all)}
        >
          {all
            ? t("groups.form.foldStandard")
            : t("groups.form.moreStandard", { count: folded })}
        </button>
      )}
    </li>
  )
}

/** One upstream in a level: its tier, and its share when known. */
function Member({
  member: m,
  upstream: c,
  share,
  alone,
  showShares,
  readOnly,
  picked,
  onPick,
  onTier,
  canUp,
  canDown,
  canSplit,
  onMove,
  onSplit,
}: {
  member: Typed
  upstream: Upstream
  share: number | null
  alone: boolean
  showShares: boolean
  readOnly: boolean
  picked: boolean
  onPick: (on: boolean) => void
  onTier: (tier: Tier) => void
  canUp: boolean
  canDown: boolean
  canSplit: boolean
  onMove: (by: -1 | 1) => void
  onSplit: () => void
}) {
  const { t } = useTranslation()
  const on = isLive(c)
  const now = tierOf(m.weight)
  return (
    <li
      className={cn(
        "flex flex-wrap items-center gap-x-4 gap-y-2 px-3 py-2.5",
        picked && "bg-primary/5"
      )}
    >
      {!readOnly && (
        <Checkbox
          aria-label={t("groups.form.pickOne", { name: c.name })}
          checked={picked}
          onCheckedChange={(v) => onPick(v === true)}
        />
      )}
      <VendorIcon
        name={c.name}
        provider={c.provider}
        baseUrl={c.base_url}
        size="sm"
        className={cn(!on && "opacity-40")}
      />
      <span className="flex min-w-0 flex-1 basis-32 flex-col">
        <span
          className={cn(
            "truncate text-sm font-medium",
            !on && "text-muted-foreground"
          )}
        >
          {c.name}
        </span>
        <span className="truncate text-xs text-muted-foreground tabular-nums">
          {!on
            ? t("upstreams.placementOff")
            : showShares
              ? share === null
                ? t("upstreams.noTraffic")
                : alone
                  ? t("upstreams.form.shareAlone")
                  : t("upstreams.trafficShare", { share: percent(share, 1) })
              : (hostOf(c.base_url) ?? c.base_url)}
        </span>
      </span>
      {readOnly ? (
        <Badge variant="secondary">
          {t(`groups.tier.${now.tier}`)}
          {now.custom && ` (${t("groups.tier.custom")})`}
        </Badge>
      ) : (
        <>
          {!alone && (
            <TierSlider
              name={c.name}
              tier={now.tier}
              custom={now.custom}
              onTier={onTier}
            />
          )}
          <span className="flex items-center gap-1">
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              aria-label={t("groups.form.moveUp", { name: c.name })}
              disabled={!canUp}
              onClick={() => onMove(-1)}
            >
              <ArrowUp />
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              aria-label={t("groups.form.moveDown", { name: c.name })}
              disabled={!canDown}
              onClick={() => onMove(1)}
            >
              <ArrowDown />
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              aria-label={t("groups.form.splitBelow", { name: c.name })}
              title={t("groups.form.splitBelow", { name: c.name })}
              disabled={!canSplit}
              onClick={onSplit}
            >
              <ListEnd />
            </Button>
          </span>
        </>
      )}
    </li>
  )
}

/**
 * An upstream's tier as a four-stop slider, from standby (none of the
 * level's traffic) to main (twice the standard): drag or click a stop,
 * or use the arrow keys. A custom weight sits at its nearest tier,
 * dashed, until moved.
 */
function TierSlider({
  name,
  tier,
  custom,
  onTier,
}: {
  name: string
  tier: Tier
  custom: boolean
  onTier: (tier: Tier) => void
}) {
  const { t } = useTranslation()
  const at = SLIDER.indexOf(tier)
  return (
    <div className="flex w-56 items-center gap-3">
      <Slider
        min={0}
        max={SLIDER.length - 1}
        step={1}
        value={[at]}
        onValueChange={([v]) => {
          const next = SLIDER[v]
          if (next && (next !== tier || custom)) onTier(next)
        }}
        aria-label={t("groups.form.tierOf", { name })}
        aria-valuetext={t(`groups.tier.${tier}`)}
        className={cn("flex-1", custom && "opacity-70")}
      />
      <span
        className={cn(
          "w-14 shrink-0 text-xs",
          tier === "standby" ? "text-muted-foreground" : "font-medium"
        )}
        title={t(`groups.tierHint.${tier}`)}
      >
        {t(`groups.tier.${tier}`)}
        {custom && "*"}
      </span>
    </div>
  )
}
