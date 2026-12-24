/** One upstream's row in the upstream list, and the cells it is drawn with: groups, failover level and traffic share. */

import { useState } from "react"
import { useMutation } from "@tanstack/react-query"
import {
  Eye,
  Layers,
  MoreHorizontal,
  Pencil,
  Power,
  Trash2,
} from "lucide-react"
import { useTranslation } from "react-i18next"
import {
  Line,
  LineChart,
  Tooltip as ChartTooltip,
  XAxis,
  YAxis,
} from "recharts"
import { toast } from "sonner"

import { setUpstreamEnabled } from "@/api/upstreams"
import type { Upstream, Group } from "@/api/types"
import { useCanWrite } from "@/app/can"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { Switch } from "@/components/ui/switch"
import { TableCell, TableRow } from "@/components/ui/table"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { VendorIcon } from "@/components/vendor-icon"
import { CopyText } from "@/components/copy-text"
import { GroupTag } from "@/components/group-tag"
import { errorText } from "@/i18n/errors"
import { duration, percent, ratio } from "@/lib/format"
import { hostOf } from "@/lib/vendors"
import { onlyBelow, showFrom, stickyEnd } from "@/components/responsive"
import { cn } from "@/lib/utils"
import { TagList } from "@/components/tag-editor"
import { DOT, type Health, TONE } from "./health"
import { RankBadge } from "./rank-mark"
import { tierOf } from "@/routes/groups/tiers"
import { ModelsCell } from "./models-cell"
import { GroupModelsTag } from "@/routes/groups/group-models"

function UpstreamActivity({ usage }: { usage: Upstream["usage"] }) {
  const { t, i18n } = useTranslation()
  const requests = t("upstreams.requests", { count: usage.requests })
  const label = `${t("upstreams.col.usage")} · ${requests}`
  if (usage.requests === 0) {
    return (
      <div
        className="relative mx-auto h-7 w-28"
        role="img"
        aria-label={label}
        title={requests}
      >
        <span className="absolute inset-x-0.5 bottom-[3px] h-px bg-muted-foreground/40" />
      </div>
    )
  }

  const failureRate = t("upstreams.failRate", {
    rate: percent(usage.failed, usage.requests),
  })
  const latency =
    usage.avg_first_byte_ms === null
      ? undefined
      : t("upstreams.ttfb", { ms: duration(usage.avg_first_byte_ms) })
  if (!usage.hourly?.length) {
    return <span className="text-sm tabular-nums">{requests}</span>
  }
  const points = usage.hourly.map(([hour, count]) => ({ hour, count }))
  const hourFormat = new Intl.DateTimeFormat(i18n.language, {
    dateStyle: "short",
    timeStyle: "short",
  })

  return (
    <div
      className="mx-auto w-fit"
      title={[requests, failureRate, latency].filter(Boolean).join(" · ")}
    >
      <LineChart
        width={112}
        height={28}
        data={points}
        margin={{ top: 3, right: 2, bottom: 3, left: 2 }}
        aria-label={label}
      >
        <XAxis hide dataKey="hour" />
        <YAxis hide domain={[0, "dataMax"]} />
        <Line
          type="linear"
          dataKey="count"
          stroke="var(--color-success)"
          strokeWidth={1.5}
          dot={false}
          activeDot={{ r: 2.5 }}
          isAnimationActive={false}
        />
        <ChartTooltip
          contentStyle={{
            borderRadius: 6,
            padding: "4px 8px",
            background: "var(--popover)",
            color: "var(--popover-foreground)",
            borderColor: "var(--border)",
          }}
          wrapperStyle={{ zIndex: 10, fontSize: 12, pointerEvents: "none" }}
          labelFormatter={(hour) => hourFormat.format(Number(hour))}
          formatter={(count) => [
            t("upstreams.requests", { count: Number(count) }),
            "",
          ]}
          separator=""
        />
      </LineChart>
    </div>
  )
}

/** An upstream in the list, with its health judged once. */
export type Row = { upstream: Upstream; health: Health }

/** Where an upstream sits in failover: its rank in the group shown (or
 * its best among its groups; `null` in none), and its place in each. */
/** Where an upstream sits for the one group and one model chosen. */
export type Order = {
  /** 0 for level 1, 1 for level 2, ...; `null` when it does not serve the
   * model there. */
  rank: number | null
  /** Its weight in that order, which splits its level's traffic;
   * `null` when it has no place there. */
  weight: number | null
  /** Live upstreams in its level, itself included. */
  peers: number
}

export function UpstreamRow({
  row: { upstream: c, health },
  order,
  groups,
  now,
  share,
  showCostRatio,
  onOpen,
  onEdit,
  onDelete,
}: {
  row: Row
  order: Order | null
  /** The groups the upstream is in. */
  groups: Group[]
  now: number
  share: number | null
  showCostRatio: boolean
  onOpen: (c: Upstream) => void
  onEdit: (c: Upstream) => void
  onDelete: (c: Upstream) => void
}) {
  const { t } = useTranslation()
  const canWrite = useCanWrite("upstreams")
  const toggle = useMutation({
    mutationFn: (enabled: boolean) => setUpstreamEnabled(c.id, enabled),
    onSuccess: (saved) => {
      toast.success(
        t(
          saved.enabled ? "upstreams.enabledToast" : "upstreams.disabledToast",
          {
            name: saved.name,
          }
        )
      )
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  const u = c.usage
  const muted = health === "disabled"

  return (
    <TableRow
      className={cn("cursor-pointer", muted && "text-muted-foreground")}
      onClick={() => onOpen(c)}
    >
      <TableCell>
        <div className="flex items-center gap-3">
          <VendorIcon
            name={c.name}
            provider={c.provider}
            baseUrl={c.base_url}
            className={cn(muted && "opacity-50")}
          />
          <div className="flex min-w-0 flex-col">
            <span
              className={cn(
                "flex items-center gap-1.5 truncate font-medium",
                !muted && "text-foreground"
              )}
            >
              {/* The hidden Status column's dot. */}
              <span
                aria-hidden="true"
                className={cn(
                  "size-1.5 shrink-0 rounded-full",
                  DOT[TONE[health]],
                  onlyBelow("sm")
                )}
              />
              {c.name}
            </span>
            <span className="truncate font-mono text-xs text-muted-foreground">
              {hostOf(c.base_url) ?? c.base_url}
            </span>
            {c.tags.length > 0 && (
              <span className="mt-1">
                <TagList tags={c.tags} />
              </span>
            )}
            {/* What the hidden Order and Models columns say. */}
            <span
              className={cn(
                "mt-1 flex items-center gap-1.5 text-xs text-muted-foreground",
                onlyBelow("md")
              )}
            >
              {order && <OrderBadge order={order} muted={muted} />}
              {order && share !== null && order.peers > 1 && (
                <span className="tabular-nums">{percent(share, 1)}</span>
              )}
              {t("upstreams.modelCount", { count: c.models.length })}
            </span>
          </div>
        </div>
      </TableCell>
      <TableCell className={showFrom("sm")}>
        <span className="inline-flex items-center gap-1.5 text-sm">
          <span
            aria-hidden="true"
            className={cn("size-1.5 rounded-full", DOT[TONE[health]])}
          />
          {t(`upstreams.status.${health}`)}
        </span>
      </TableCell>
      <TableCell className={showFrom("md")}>
        <ModelsCell upstream={c} health={health} now={now} />
      </TableCell>
      <TableCell
        onClick={(e) => e.stopPropagation()}
        className={showFrom("lg")}
      >
        <GroupsCell upstream={c} groups={groups} />
      </TableCell>
      {showCostRatio && (
        <TableCell className="px-3 text-center @4xl/main:px-4">
          {c.cost_ratio_ppm === undefined ? (
            <span className="text-sm text-muted-foreground">—</span>
          ) : (
            <Badge variant="secondary" className="tabular-nums">
              {ratio(c.cost_ratio_ppm, 6)}
            </Badge>
          )}
        </TableCell>
      )}
      {order && (
        <TableCell className={showFrom("md")}>
          <OrderCell order={order} share={share} muted={muted} />
        </TableCell>
      )}
      <TableCell className={cn("w-0 px-4 text-center", showFrom("lg"))}>
        <UpstreamActivity usage={u} />
      </TableCell>
      <TableCell
        onClick={(e) => e.stopPropagation()}
        className={cn("w-0 px-4 text-center", showFrom("sm"))}
      >
        <Switch
          checked={c.enabled}
          disabled={toggle.isPending || !canWrite}
          onCheckedChange={(on) => toggle.mutate(on)}
          aria-label={t(c.enabled ? "upstreams.disable" : "upstreams.enable")}
        />
      </TableCell>
      <TableCell onClick={(e) => e.stopPropagation()} className={stickyEnd}>
        {/* Details for everyone; changes for those who may make them. */}
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button
              variant="ghost"
              size="icon-sm"
              aria-label={t("upstreams.actions")}
            >
              <MoreHorizontal />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end">
            <DropdownMenuGroup>
              <DropdownMenuItem onSelect={() => onOpen(c)}>
                <Eye />
                {t("common.details")}
              </DropdownMenuItem>
              {canWrite && (
                <>
                  <DropdownMenuItem onSelect={() => onEdit(c)}>
                    <Pencil />
                    {t("upstreams.edit")}
                  </DropdownMenuItem>
                  {/* The switch's column is hidden on narrow screens. */}
                  <DropdownMenuItem
                    className={onlyBelow("sm")}
                    disabled={toggle.isPending}
                    onSelect={() => toggle.mutate(!c.enabled)}
                  >
                    <Power />
                    {t(c.enabled ? "upstreams.disable" : "upstreams.enable")}
                  </DropdownMenuItem>
                </>
              )}
            </DropdownMenuGroup>
            {canWrite && (
              <>
                <DropdownMenuSeparator />
                <DropdownMenuGroup>
                  <DropdownMenuItem
                    variant="destructive"
                    onSelect={() => onDelete(c)}
                  >
                    <Trash2 />
                    {t("common.delete")}
                  </DropdownMenuItem>
                </DropdownMenuGroup>
              </>
            )}
          </DropdownMenuContent>
        </DropdownMenu>
      </TableCell>
    </TableRow>
  )
}

/**
 * The upstream's groups: the first as a coloured tag, the rest as "+N".
 * Clicking opens every group with its price multiplier. An upstream in no
 * group is reachable only by API keys without groups, which may use every
 * upstream; that is what "No group" means here.
 */
function GroupsCell({
  upstream,
  groups,
}: {
  upstream: Upstream
  groups: Group[]
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  if (groups.length === 0)
    return (
      <Tooltip>
        <TooltipTrigger asChild>
          <span className="text-sm text-muted-foreground">
            {t("upstreams.filter.noGroup")}
          </span>
        </TooltipTrigger>
        <TooltipContent className="max-w-xs">
          {t("upstreams.noGroupHint")}
        </TooltipContent>
      </Tooltip>
    )
  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <button
          type="button"
          className="inline-flex h-6 items-center gap-1 rounded-md bg-muted px-1.5 text-xs font-medium tabular-nums hover:bg-muted/70 focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none"
          aria-label={t("upstreams.groupsOpen", {
            name: upstream.name,
            count: groups.length,
          })}
          onClick={(e) => e.stopPropagation()}
        >
          <Layers className="size-3.5 shrink-0 text-muted-foreground" />
          <span className="text-muted-foreground">×</span>
          {groups.length}
        </button>
      </PopoverTrigger>
      <PopoverContent
        align="start"
        className="w-72 gap-0 p-1"
        onClick={(e) => e.stopPropagation()}
      >
        <p className="px-2 pt-1.5 pb-1 text-xs text-muted-foreground">
          {t("upstreams.groupsTitle", { name: upstream.name })}
        </p>
        {/* Names to look at and copy; the group pages are a step away
            in the groups list, not a jump from here. */}
        <ul className="flex max-h-72 flex-col overflow-y-auto">
          {groups.map((g) => (
            <li
              key={g.id}
              className="group flex items-center gap-1.5 rounded-sm px-2 py-1.5 hover:bg-muted"
            >
              <span className="flex min-w-0 items-center gap-1">
                <GroupTag id={g.id} name={g.name} />
                <CopyText text={g.name} label={t("upstreams.copyGroup")} />
              </span>
              <GroupModelsTag id={g.id} name={g.name} apart hideTag />
            </li>
          ))}
        </ul>
      </PopoverContent>
    </Popover>
  )
}

/**
 * Where the upstream sits for the one group and one model chosen:
 * "Primary", "Fallback 1", ... in that model's order.
 */
export function OrderBadge({ order, muted }: { order: Order; muted: boolean }) {
  const { t } = useTranslation()
  if (order.rank === null)
    return <span className="text-sm text-muted-foreground">—</span>
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <RankBadge rank={order.rank} muted={muted} />
      </TooltipTrigger>
      <TooltipContent>
        {order.rank === 0
          ? t("upstreams.rankFirstHint")
          : t("upstreams.rankLaterHint")}
      </TooltipContent>
    </Tooltip>
  )
}

/**
 * Where the upstream sits for the one group and one model chosen, read
 * at a glance: its level ("Primary", "Fallback 1", ...) and, beside it,
 * its share of that level's traffic with the weight behind it, as a bar.
 * An upstream alone in its level takes all of it.
 */
function OrderCell({
  order,
  share,
  muted,
}: {
  order: Order
  share: number | null
  muted: boolean
}) {
  const { t } = useTranslation()
  if (order.rank === null)
    return <span className="text-sm text-muted-foreground">—</span>
  return (
    <div className="flex w-44 flex-col gap-1.5">
      <span className="flex items-center gap-2">
        <OrderBadge order={order} muted={muted} />
        <span className="text-sm tabular-nums">
          {share === null
            ? t("upstreams.noTraffic")
            : order.peers <= 1
              ? t("upstreams.shareAll")
              : percent(share, 1)}
        </span>
        {order.weight !== null && order.peers > 1 && (
          <span className="text-xs text-muted-foreground tabular-nums">
            {t(`groups.tier.${tierOf(String(order.weight)).tier}`)}
          </span>
        )}
      </span>
      {order.peers > 1 && (
        <div className="h-1 overflow-hidden rounded-full bg-muted">
          <div
            className="h-full rounded-full bg-primary"
            style={{ width: `${(share ?? 0) * 100}%` }}
          />
        </div>
      )}
    </div>
  )
}
