import { useMemo, useState } from "react"
import { ChevronDown, Plus } from "lucide-react"
import { useTranslation } from "react-i18next"

import type { Upstream, Group } from "@/api/types"
import { GroupTile } from "@/components/group-tag"
import { RatioBadge } from "@/components/ratio-badge"
import { Checkbox } from "@/components/ui/checkbox"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { cn } from "@/lib/utils"
import { levelLabel } from "./health"
import { isLive } from "./health"
import { membersOf } from "./order"
import { RankBadge, RankIcon } from "./rank-mark"

/** One group's row in the form: whether the upstream is in it, and its
 * place there as typed. */
export type GroupPlace = {
  id: number
  on: boolean
  priority: string
  weight: string
}

const INT = /^-?\d+$/

/**
 * The groups the upstream is in. Here it only joins or leaves a group; the
 * order (who is tried first, who backs up, how a level splits traffic)
 * is the group's, edited on the group's page, where it can also differ
 * per model. Beside each group, the level the upstream sits at there. A
 * group joined here picks its level: one of the group's, or a new one
 * after them, the first by default; after saving, the form offers to go
 * and set the rest of the order on the groups joined.
 */
export function GroupsField({
  groups,
  upstreams,
  self,
  live,
  value,
  onChange,
}: {
  groups: Group[]
  /** Every upstream, for the other members of each group. */
  upstreams: Upstream[]
  /** The upstream being edited, left out of "others". */
  self?: number
  /** Whether the upstream takes traffic as configured. */
  live: boolean
  value: GroupPlace[]
  onChange: (next: GroupPlace[]) => void
}) {
  const { t } = useTranslation()
  const others = useMemo(
    () => upstreams.filter((c) => c.id !== self),
    [upstreams, self]
  )
  const set = (id: number, patch: Partial<GroupPlace>) =>
    onChange(value.map((g) => (g.id === id ? { ...g, ...patch } : g)))
  // Many groups get a search, by name or description.
  const [q, setQ] = useState("")
  const needle = q.trim().toLowerCase()
  const shown = needle
    ? groups.filter(
        (g) =>
          g.name.toLowerCase().includes(needle) ||
          (g.description?.toLowerCase().includes(needle) ?? false)
      )
    : groups
  const chosen = value.filter((v) => v.on).length
  // Groups the upstream was in before this edit: their order is set on
  // the group. Only one joined now gets a level picked here.
  const was = useMemo(
    () =>
      new Set(
        upstreams.find((c) => c.id === self)?.groups.map((g) => g.id) ?? []
      ),
    [upstreams, self]
  )

  return (
    <div className="flex flex-col gap-2">
      {groups.length > SEARCH_FROM && (
        <div className="flex items-center gap-3">
          <Input
            type="search"
            value={q}
            onChange={(e) => setQ(e.target.value)}
            placeholder={t("upstreams.form.findGroup")}
            aria-label={t("upstreams.form.findGroup")}
            className="sm:max-w-xs"
          />
          <span className="text-sm text-muted-foreground tabular-nums">
            {t("upstreams.form.groupsChosen", {
              count: chosen,
              total: groups.length,
            })}
          </span>
        </div>
      )}
      {shown.length === 0 ? (
        <p className="rounded-md border bg-card px-3 py-3 text-sm text-muted-foreground">
          {t("filter.noMatch")}
        </p>
      ) : (
        <ul className="flex flex-col divide-y rounded-panel border bg-card">
          {shown.map((g) => {
            const row = value.find((v) => v.id === g.id)
            if (!row) return null
            const p = INT.test(row.priority.trim())
              ? Number(row.priority)
              : null
            const members = membersOf(others, g.id).filter((m) =>
              isLive(m.upstream)
            )
            // Levels as they will be once this upstream is saved here.
            const order = [
              ...new Set([
                ...members.map((m) => m.place.priority),
                ...(p !== null ? [p] : []),
              ]),
            ].sort((a, b) => b - a)
            const rank = p === null ? null : order.indexOf(p)
            // A group joined now: its levels, and a new one after them.
            const taken = [
              ...new Set(members.map((m) => m.place.priority)),
            ].sort((a, b) => b - a)
            const levels = taken.map((priority) => ({
              priority,
              peers: members.filter((m) => m.place.priority === priority)
                .length,
            }))
            const joining = !was.has(g.id)
            const id = `ch-group-${g.id}`
            return (
              <li key={g.id} className="flex flex-col gap-1.5 px-3 py-3">
                <div className="flex items-center gap-3">
                  <Checkbox
                    id={id}
                    checked={row.on}
                    onCheckedChange={(on) => set(g.id, { on: on === true })}
                  />
                  <GroupTile id={g.id} name={g.name} size="sm" />
                  <Label htmlFor={id} className="min-w-0 flex-1 font-medium">
                    <span className="truncate">{g.name}</span>
                  </Label>
                  <RatioBadge ppm={g.price_ratio} />
                  {row.on && joining ? (
                    <LevelPicker
                      group={g.name}
                      levels={levels}
                      row={row}
                      muted={!live}
                      onChange={(patch) => set(g.id, patch)}
                    />
                  ) : (
                    row.on &&
                    rank !== null && <RankBadge rank={rank} muted={!live} />
                  )}
                </div>
              </li>
            )
          })}
        </ul>
      )}
    </div>
  )
}

/** More groups than this get a search. */
const SEARCH_FROM = 6

/** One of a group's levels: its priority and how many live upstreams
 * are at it. */
type Level = { priority: number; peers: number }

/**
 * The level the upstream takes in a group it joins, shown as the level's
 * badge: one of the group's levels, or a new one after the last. Levels
 * only grow at the end (1, 2, 3, ...); reordering them is the group's.
 */
function LevelPicker({
  group,
  levels,
  row,
  muted,
  onChange,
}: {
  group: string
  levels: Level[]
  row: GroupPlace
  muted: boolean
  onChange: (patch: Partial<GroupPlace>) => void
}) {
  const { t } = useTranslation()
  // The new level's priority: one below the last level's.
  const next = levels.length ? levels[levels.length - 1].priority - 1 : 0
  const at = levels.findIndex((l) => String(l.priority) === row.priority)
  const made = at < 0
  const rank = made ? levels.length : at
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        aria-label={t("upstreams.form.levelIn", { group })}
        className={cn(
          "inline-flex h-6 items-center gap-1.5 rounded-md pr-1.5 pl-1 text-xs font-medium whitespace-nowrap outline-none focus-visible:ring-3 focus-visible:ring-ring/50",
          muted
            ? "text-muted-foreground hover:bg-muted"
            : rank === 0
              ? "tone-info ring-1 ring-inset"
              : "bg-muted text-foreground hover:bg-muted/70"
        )}
      >
        <RankIcon rank={rank} muted={muted} />
        {levelLabel(t, rank)}
        {made && levels.length > 0 && (
          <span className="rounded-sm bg-background/70 px-1 text-[10px] font-normal">
            {t("upstreams.form.levelNewTag")}
          </span>
        )}
        <ChevronDown className="size-3 opacity-60" aria-hidden />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-52">
        <DropdownMenuRadioGroup
          value={made ? String(next) : row.priority}
          onValueChange={(priority) => onChange({ priority })}
        >
          {levels.map((l, i) => (
            <DropdownMenuRadioItem
              key={l.priority}
              value={String(l.priority)}
              className="py-1.5"
            >
              <RankIcon rank={i} />
              <span className="flex flex-col">
                <span>{levelLabel(t, i)}</span>
                <span className="text-xs text-muted-foreground">
                  {t("upstreams.form.levelPeers", { count: l.peers })}
                </span>
              </span>
            </DropdownMenuRadioItem>
          ))}
          <DropdownMenuRadioItem value={String(next)} className="py-1.5">
            {levels.length > 0 ? (
              <Plus
                className="mx-0.5 size-3 text-muted-foreground"
                aria-hidden
              />
            ) : (
              <RankIcon rank={0} />
            )}
            <span className="flex flex-col">
              <span>
                {levels.length > 0
                  ? t("upstreams.form.levelAdd", { n: levels.length + 1 })
                  : levelLabel(t, 0)}
              </span>
              <span className="text-xs text-muted-foreground">
                {levels.length > 0
                  ? t("upstreams.form.levelAddHint")
                  : t("upstreams.form.levelEmpty")}
              </span>
            </span>
          </DropdownMenuRadioItem>
        </DropdownMenuRadioGroup>
      </DropdownMenuContent>
    </DropdownMenu>
  )
}
