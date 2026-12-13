import { useMemo, useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { ListPlus, Plus, Search, Waypoints, X } from "lucide-react"
import { useNavigate } from "@tanstack/react-router"
import { useTranslation } from "react-i18next"

import { upstreamsQuery } from "@/api/upstreams"
import { groupsQuery } from "@/api/groups"
import { meQuery } from "@/api/session"
import type { Upstream, Group } from "@/api/types"
import { useCanWrite } from "@/app/can"
import { PageHeader } from "@/components/page-header"
import { Pager, usePages } from "@/components/pager"
import { QueryError } from "@/components/query-error"
import { Button } from "@/components/ui/button"
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from "@/components/ui/empty"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { VendorIcon } from "@/components/vendor-icon"
import { PROTOCOLS } from "@/lib/presets"
import {
  VENDORS,
  vendorById as vendorsById,
  vendorOfModel,
} from "@/lib/vendors"
import { showFrom, stickyEnd } from "@/components/responsive"
import { cn } from "@/lib/utils"
import {
  FilterButton,
  FilterPanel,
  FilterRoot,
  useFilterPanel,
  type FilterOption,
  type FilterSection,
} from "@/components/filter-panel"
import {
  type UpstreamFilters,
  orderScope,
  FILTER_KEYS,
  activeCount,
  matches,
  tagValues,
  vendorKey,
} from "./filters"
import { DOT, bucketOf, healthOf, isLive } from "./health"
import { failoverOrder, modelOrder, ranksForModel, shares } from "./order"
import { GroupTile, NoGroupTile } from "@/components/group-tag"
import { type Order, type Row, UpstreamRow } from "./upstream-row"
import { DeleteUpstreamDialog } from "./delete-upstream-dialog"

const COLUMNS = 9

/**
 * Rows in the failover order of one model in one group (`order`), as
 * the relay walks it; otherwise by name.
 */
function ordered(
  rows: Row[],
  order: ReturnType<typeof modelOrder> | null
): Row[] {
  if (order === null)
    return [...rows].sort((a, b) =>
      a.upstream.name.localeCompare(b.upstream.name)
    )
  const pos = new Map(
    failoverOrder(order.members).map((m, i) => [m.upstream.id, i])
  )
  return rows
    .filter((r) => pos.has(r.upstream.id))
    .sort((a, b) => pos.get(a.upstream.id)! - pos.get(b.upstream.id)!)
}

/** Whose protocol each is, for its logo in the filters. */
const PROTOCOL_VENDOR: Record<keyof typeof PROTOCOLS, string> = {
  openai_chat: "openai",
  openai_responses: "openai",
  openai_embeddings: "openai",
  rerank: "openai",
  anthropic: "anthropic",
  gemini: "gemini",
}

/** The dot each status filter wears, as in the list. */
const BUCKET_TONE = {
  healthy: "success",
  issues: "warning",
  disabled: "muted",
} as const

/** How many of `upstreams` have each value of `key`. */
function tally(upstreams: Upstream[], key: (c: Upstream) => string[]) {
  const n = new Map<string, number>()
  for (const c of upstreams)
    for (const k of key(c)) n.set(k, (n.get(k) ?? 0) + 1)
  return n
}

export function UpstreamsPage({
  filters,
  onFilters,
}: {
  filters: UpstreamFilters
  /** Replaces the filters (in the URL). */
  onFilters: (next: UpstreamFilters) => void
}) {
  const { t } = useTranslation()
  const canWrite = useCanWrite("upstreams")
  const showCostRatio = useQuery(meQuery).data?.platform_role === "owner"
  const upstreams = useQuery(upstreamsQuery)
  const groups = useQuery(groupsQuery)
  const navigate = useNavigate()
  const open = (c: Upstream) =>
    void navigate({ to: "/upstreams/$id", params: { id: c.sid } })
  const edit = (c: Upstream) =>
    void navigate({
      to: "/upstreams/$id",
      params: { id: c.sid },
      search: { edit: "1" },
    })
  const [deleting, setDeleting] = useState<Upstream | null>(null)
  // Health is judged against the time the data arrived, so a render
  // does not depend on the clock.
  const now = upstreams.dataUpdatedAt
  const all = useMemo(() => upstreams.data ?? [], [upstreams.data])
  const groupById = useMemo(
    () => new Map((groups.data ?? []).map((g) => [g.id, g])),
    [groups.data]
  )
  // The order shown, filtered and sorted by: a request is ordered among
  // a group's upstreams serving its model, so only with one group and one
  // model chosen is it known who goes first, who backs up and how a
  // level splits traffic. That model's own order when it has one
  // (upstreams without a place last), else the group's.
  // With no group chosen, the one group the listed upstreams are in, if
  // they are all in just one: choosing it would show the same, so its
  // order shows as soon as a model is chosen.
  const ctx = useMemo(() => ({ now }), [now])
  const only = useMemo(() => {
    const ids = new Set(
      all
        .filter((c) => matches(c, filters, ctx))
        .flatMap((c) => c.groups.map((g) => g.id))
    )
    return ids.size === 1 ? [...ids][0] : null
  }, [all, filters, ctx])
  const scope = useMemo(() => orderScope(filters, only), [filters, only])
  const forModel = useMemo(() => {
    const g = scope === null ? undefined : groupById.get(scope.group)
    return g && scope ? modelOrder(all, g, scope.model) : null
  }, [all, scope, groupById])
  // Each upstream's level for that model, by upstream id.
  const ranks = useMemo(() => {
    const g = scope === null ? undefined : groupById.get(scope.group)
    return g && scope ? ranksForModel(all, g, scope.model) : null
  }, [all, scope, groupById])
  const modelShares = useMemo(
    () => (forModel ? shares(forModel.members) : null),
    [forModel]
  )

  // Each upstream's place in the order shown, and how many live upstreams
  // share its level.
  const places = useMemo(() => {
    const out = new Map<number, { weight: number | null; peers: number }>()
    if (!forModel) return out
    const live = forModel.members.filter((m) => isLive(m.upstream))
    for (const m of forModel.members)
      out.set(m.upstream.id, {
        weight: m.unordered ? null : m.place.weight,
        peers: live.filter((x) => x.place.priority === m.place.priority).length,
      })
    return out
  }, [forModel])
  const orderOf = (c: Upstream): Order => ({
    rank: ranks?.get(c.id) ?? null,
    weight: places.get(c.id)?.weight ?? null,
    peers: places.get(c.id)?.peers ?? 0,
  })
  const shareOf = (c: Upstream): number | null =>
    modelShares ? (modelShares.get(c.id) ?? null) : null

  const shown = useMemo(
    () =>
      all
        .filter((c) => matches(c, filters, ctx))
        .map((c) => ({ upstream: c, health: healthOf(c, now) })),
    [all, filters, ctx, now]
  )
  // Sorted before paging, so pages follow on from one another: in the
  // order shown, else by name.
  const sorted = useMemo(() => ordered(shown, forModel), [shown, forModel])
  const page = usePages(sorted, "upstreams")

  // Each dimension counts the upstreams left by the *other* filters, so the
  // numbers say what choosing a value would show.
  const facets = useMemo(() => {
    const pool = (k: (typeof FILTER_KEYS)[number]) =>
      all.filter((c) => matches(c, filters, ctx, k))
    const models = tally(pool("model"), (c) => c.models.map((m) => m.model))
    const vendors = tally(pool("vendor"), (c) => [vendorKey(c)])
    const protocols = tally(pool("protocol"), (c) => [c.protocol])
    const statuses = tally(pool("status"), (c) => [bucketOf(healthOf(c, now))])
    const grouped = tally(pool("group"), (c) =>
      c.groups.length ? c.groups.map((g) => String(g.id)) : ["none"]
    )
    const tagged = tally(pool("tag"), tagValues)
    // Every tag in use, `key:value`, labelled as typed (the first spelling
    // of a key wins), by key then value.
    const everyTag = new Map<string, string>()
    for (const c of all)
      for (const tag of c.tags) {
        const v = tagValues({ ...c, tags: [tag] })[0]
        if (!everyTag.has(v)) everyTag.set(v, `${tag.key}: ${tag.value}`)
      }
    const vendorById = new Map(VENDORS.map((v) => [v.id, v]))
    const logo = (vendor: (typeof VENDORS)[number] | undefined) =>
      vendor ? (
        <VendorIcon
          name={vendor.name}
          vendor={vendor}
          size="sm"
          className="border-0 bg-transparent"
        />
      ) : undefined
    // Every value that exists at all is listed, with 0 when filtered out,
    // so options do not jump around as filters change.
    const everyModel = [
      ...new Set(all.flatMap((c) => c.models.map((m) => m.model))),
    ].sort()
    const everyVendor = [...new Set(all.map(vendorKey))]
    const everyProtocol = [...new Set(all.map((c) => c.protocol))]
    return {
      // Each model with its maker's logo, grouped by maker.
      model: everyModel
        .map((m) => ({ m, vendor: vendorOfModel(m) }))
        .sort(
          (a, b) =>
            // Unknown makers last.
            Number(!a.vendor) - Number(!b.vendor) ||
            (a.vendor?.name ?? "").localeCompare(b.vendor?.name ?? "") ||
            a.m.localeCompare(b.m)
        )
        .map(({ m, vendor }) => ({
          value: m,
          label: m,
          icon: logo(vendor),
          count: models.get(m) ?? 0,
        })),
      vendor: everyVendor
        .map((v) => {
          const vendor = vendorById.get(v)
          return {
            value: v,
            label: vendor?.name ?? t("upstreams.filter.otherVendor"),
            icon: logo(vendor),
            count: vendors.get(v) ?? 0,
          }
        })
        .sort((a, b) => b.count - a.count || a.label.localeCompare(b.label)),
      protocol: everyProtocol.map((p) => ({
        value: p,
        label: PROTOCOLS[p],
        // The protocol's own vendor: OpenAI's, Anthropic's, Google's.
        icon: logo(vendorsById.get(PROTOCOL_VENDOR[p])),
        count: protocols.get(p) ?? 0,
      })),
      status: (["healthy", "issues", "disabled"] as const).map((s) => ({
        value: s,
        label: t(`upstreams.filter.status.${s}`),
        icon: (
          <span
            aria-hidden="true"
            className={cn("size-1.5 rounded-full", DOT[BUCKET_TONE[s]])}
          />
        ),
        count: statuses.get(s) ?? 0,
      })),
      group: [
        ...(groups.data ?? []).map((g) => ({
          value: String(g.id),
          label: g.name,
          icon: <GroupTile id={g.id} name={g.name} size="sm" />,
          count: grouped.get(String(g.id)) ?? 0,
        })),
        {
          value: "none",
          label: t("upstreams.filter.noGroup"),
          icon: <NoGroupTile size="sm" />,
          count: grouped.get("none") ?? 0,
        },
      ],
      tag: [...everyTag]
        .sort(([a], [b]) => a.localeCompare(b))
        .map(([value, label]) => ({
          value,
          label,
          count: tagged.get(value) ?? 0,
        })),
    }
  }, [all, filters, ctx, now, groups.data, t])

  const set = <K extends (typeof FILTER_KEYS)[number]>(
    key: K,
    values: Set<string>
  ) =>
    onFilters({
      ...filters,
      [key]: values.size ? [...values] : undefined,
    })
  const selected = (key: (typeof FILTER_KEYS)[number]) =>
    new Set((filters[key] ?? []).map(String))
  const active = activeCount(filters)
  // Seven dimensions, models alone often dozens: folded until asked for.
  const [filtersOpen, setFiltersOpen] = useFilterPanel("upstreams", "hidden")
  const section = (
    key: (typeof FILTER_KEYS)[number],
    title: string,
    options: FilterOption[],
    fold?: boolean
  ): FilterSection => ({
    key,
    title,
    options,
    selected: selected(key),
    onChange: (v) => set(key, v),
    fold,
  })
  const sections: FilterSection[] = [
    section("vendor", t("upstreams.filter.vendor"), facets.vendor),
    section("model", t("upstreams.filter.model"), facets.model),
    section("status", t("upstreams.filter.statusTitle"), facets.status, false),
    section("protocol", t("upstreams.filter.protocol"), facets.protocol, false),
    ...((groups.data?.length ?? 0) > 0
      ? [section("group", t("upstreams.filter.group"), facets.group)]
      : []),
    ...(facets.tag.length > 0
      ? [section("tag", t("upstreams.filter.tag"), facets.tag)]
      : []),
  ]

  const create = (
    <>
      <Button
        variant="outline"
        onClick={() =>
          void navigate({ to: "/upstreams/new", search: { batch: true } })
        }
      >
        <ListPlus data-icon="inline-start" />
        {t("upstreams.createBatch")}
      </Button>
      <Button onClick={() => void navigate({ to: "/upstreams/new" })}>
        <Plus data-icon="inline-start" />
        {t("upstreams.create")}
      </Button>
    </>
  )

  return (
    <div className="flex flex-col gap-6">
      <PageHeader
        title={t("nav.upstreams")}
        description={t("upstreams.description")}
        actions={all.length > 0 && canWrite && create}
      />

      {upstreams.error ? (
        <QueryError error={upstreams.error} retry={upstreams.refetch} />
      ) : upstreams.isPending ? (
        <div className="flex flex-col gap-2">
          {[0, 1, 2].map((i) => (
            <Skeleton key={i} className="h-14 w-full" />
          ))}
        </div>
      ) : all.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <Waypoints />
            </EmptyMedia>
            <EmptyTitle>{t("upstreams.emptyTitle")}</EmptyTitle>
            <EmptyDescription>
              {t("upstreams.emptyDescription")}
            </EmptyDescription>
          </EmptyHeader>
          <EmptyContent>{canWrite && create}</EmptyContent>
        </Empty>
      ) : (
        <div className="flex flex-col gap-3">
          <FilterRoot
            open={filtersOpen}
            onOpenChange={setFiltersOpen}
            className="flex flex-col gap-3"
          >
            <div className="flex flex-wrap items-center gap-2">
              <div className="relative w-full sm:w-64">
                <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
                <Input
                  className="h-8 pl-8"
                  placeholder={t("upstreams.searchPlaceholder")}
                  aria-label={t("common.search")}
                  value={filters.q ?? ""}
                  onChange={(e) =>
                    onFilters({ ...filters, q: e.target.value || undefined })
                  }
                />
              </div>
              <FilterButton sections={sections} />
              {(active > 0 || filters.q) && (
                <Button variant="ghost" onClick={() => onFilters({})}>
                  <X data-icon="inline-start" />
                  {t("upstreams.filter.clearAll")}
                </Button>
              )}
              <span className="ml-auto text-sm text-muted-foreground tabular-nums">
                {active > 0 || filters.q
                  ? t("upstreams.filter.showing", {
                      shown: shown.length,
                      total: all.length,
                    })
                  : t("upstreams.filter.total", { total: all.length })}
              </span>
            </div>
            <FilterPanel sections={sections} />
          </FilterRoot>

          {shown.length > 0 && (scope !== null || only !== null) && (
            <p className="text-sm text-muted-foreground">
              {scope
                ? t("upstreams.filter.modelRoute", {
                    model: scope.model,
                    group: groupById.get(scope.group)?.name ?? "",
                  })
                : t("upstreams.filter.orderHintModel")}
            </p>
          )}

          <div className="rounded-md border bg-card" {...page.frame}>
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>{t("upstreams.col.upstream")}</TableHead>
                  <TableHead className={showFrom("sm")}>
                    {t("upstreams.col.status")}
                  </TableHead>
                  <TableHead className={showFrom("md")}>
                    {t("upstreams.col.models")}
                  </TableHead>
                  <TableHead className={showFrom("lg")}>
                    {t("upstreams.col.groups")}
                  </TableHead>
                  {showCostRatio && (
                    <TableHead className="w-0 text-center">
                      {t("upstreams.col.costRatio")}
                    </TableHead>
                  )}
                  {scope && (
                    <TableHead className={showFrom("md")}>
                      {t("upstreams.col.order")}
                    </TableHead>
                  )}
                  <TableHead className={cn("text-right", showFrom("2xl"))}>
                    {t("upstreams.col.load")}
                  </TableHead>
                  <TableHead className={showFrom("lg")}>
                    {t("upstreams.col.usage")}
                  </TableHead>
                  <TableHead className={cn("w-0", showFrom("sm"))}>
                    <span className="sr-only">
                      {t("upstreams.col.enabled")}
                    </span>
                  </TableHead>
                  <TableHead className={cn("w-0", stickyEnd)}>
                    <span className="sr-only">{t("upstreams.actions")}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {shown.length === 0 ? (
                  <TableRow>
                    <TableCell
                      colSpan={
                        (scope ? COLUMNS : COLUMNS - 1) +
                        (showCostRatio ? 1 : 0)
                      }
                      className="h-24 text-center text-muted-foreground"
                    >
                      {t("upstreams.noMatch")}
                    </TableCell>
                  </TableRow>
                ) : (
                  page.rows.map((r) => (
                    <UpstreamRow
                      key={r.upstream.id}
                      row={r}
                      showCostRatio={showCostRatio}
                      order={scope ? orderOf(r.upstream) : null}
                      share={shareOf(r.upstream)}
                      groups={r.upstream.groups
                        .map((m) => groupById.get(m.id))
                        .filter((g): g is Group => g !== undefined)}
                      now={now}
                      onOpen={open}
                      onEdit={edit}
                      onDelete={setDeleting}
                    />
                  ))
                )}
              </TableBody>
            </Table>
          </div>
          <Pager pages={page} />
        </div>
      )}

      <DeleteUpstreamDialog
        upstream={deleting}
        onClose={() => setDeleting(null)}
      />
    </div>
  )
}
