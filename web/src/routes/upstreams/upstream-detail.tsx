import { useState } from "react"
import { keepPreviousData, useQuery } from "@tanstack/react-query"
import { Link, useNavigate } from "@tanstack/react-router"
import { Globe, Plus, RefreshCw, Search, X, Zap } from "lucide-react"
import { useTranslation } from "react-i18next"

import { upstreamsQuery, upstreamUsageQuery } from "@/api/upstreams"
import { groupsQuery, updateGroup } from "@/api/groups"
import { suppliersQuery } from "@/api/suppliers"
import type { Upstream, Group, UsageReportView } from "@/api/types"
import { useCanWrite } from "@/app/can"
import { useCrumbs } from "@/app/crumbs"
import {
  DeletePageButton,
  DetailHeader,
  DetailSkeleton,
  HistoryPageButton,
  HistorySheet,
  SettingsPageButton,
  type Period,
  reportTotals,
  StatStrip,
  UsageSection,
  useNewestRequest,
} from "@/components/detail-page"
import { Pager, usePages } from "@/components/pager"
import { GroupCardView } from "@/routes/groups/group-card"
import { GroupPickerDialog } from "@/routes/groups/group-picker-dialog"
import { TitleHelp } from "@/components/title-help"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card"
import { Input } from "@/components/ui/input"

import {
  Empty,
  ListState,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { QueryError } from "@/components/query-error"
import { RemoveUpstreamDialog } from "@/routes/groups/add-upstreams-dialog"
import { useResync } from "@/routes/groups/resync"
import { WEIGHT, tierOf } from "@/routes/groups/tiers"
import { VendorIcon } from "@/components/vendor-icon"
import { duration, percent, relativeTime } from "@/lib/format"
import { cn } from "@/lib/utils"
import { PROTOCOLS } from "@/lib/presets"
import { UpstreamHistory, CreatedLine } from "./upstream-history"
import { DeleteUpstreamDialog } from "./delete-upstream-dialog"
import {
  type Health,
  healthOf,
  isCooling,
  isLive,
  levelLabel,
  TONE,
  DOT,
} from "./health"
import { levelRanks, membersOf, type Place } from "./order"
import { UpstreamModelTable } from "./upstream-model-table"
import { UpstreamProtocolIcon } from "./upstream-protocol"
import { ModelsDialog } from "./models-cell"
import { ModelsToolbar, UpstreamSettingsDialog } from "./upstream-settings"

/**
 * `/upstreams/$id`: one upstream. Whether it can serve right now (its
 * key, its models), where requests reach it in failover, and what it has
 * served. Its groups are changed on the overview and its models on their
 * tab; its name, address, key and limits in the "Settings" dialog, its
 * changes in a drawer, both from the header.
 */
/** The upstream page's tabs: the upstream itself (its state, groups and
 * usage), and its models. */
export const UPSTREAM_TABS = ["overview", "models"] as const
export type UpstreamTab = (typeof UPSTREAM_TABS)[number]

export function UpstreamDetailPage({
  id,
  tab,
  onTab,
  editing,
  onEditing,
  history,
  onHistory,
}: {
  id: string
  /** The open tab, kept in the address. */
  tab: UpstreamTab
  onTab: (tab: UpstreamTab) => void
  /** The settings dialog is open (`?edit=1`). */
  editing: boolean
  onEditing: (open: boolean) => void
  /** The history drawer is open (`?history=1`). */
  history: boolean
  onHistory: (open: boolean) => void
}) {
  const { t } = useTranslation()
  const upstreams = useQuery(upstreamsQuery)
  if (upstreams.error)
    return <QueryError error={upstreams.error} retry={upstreams.refetch} />
  if (!upstreams.data) return <DetailSkeleton />
  const upstream = upstreams.data.find((c) => c.sid === id)
  if (!upstream)
    return (
      <Empty>
        <EmptyHeader>
          <EmptyTitle>{t("notFound.title")}</EmptyTitle>
          <EmptyDescription>{t("upstreams.noMatch")}</EmptyDescription>
        </EmptyHeader>
        <EmptyContent>
          <Button asChild variant="outline">
            <Link to="/upstreams">{t("upstreams.form.back")}</Link>
          </Button>
        </EmptyContent>
      </Empty>
    )
  return (
    <Detail
      key={upstream.id}
      upstream={upstream}
      allUpstreams={upstreams.data}
      tab={tab}
      onTab={onTab}
      editing={editing}
      onEditing={onEditing}
      history={history}
      onHistory={onHistory}
      // Cooldowns and health are judged against when the data arrived.
      now={upstreams.dataUpdatedAt}
    />
  )
}

function Detail({
  upstream: c,
  allUpstreams,
  now,
  tab,
  onTab,
  editing,
  onEditing,
  history,
  onHistory,
}: {
  upstream: Upstream
  allUpstreams: Upstream[]
  now: number
  tab: UpstreamTab
  onTab: (tab: UpstreamTab) => void
  editing: boolean
  onEditing: (open: boolean) => void
  history: boolean
  onHistory: (open: boolean) => void
}) {
  const { t } = useTranslation()
  useCrumbs({ label: c.name })
  const canWrite = useCanWrite("upstreams")
  const navigate = useNavigate()
  const [hours, setHours] = useState<Period>(7 * 24)
  const [deleting, setDeleting] = useState(false)
  const [testing, setTesting] = useState(false)
  const usage = useQuery({
    ...upstreamUsageQuery(c.id, hours),
    placeholderData: keepPreviousData,
    enabled: tab === "overview",
  })
  const health = healthOf(c, now)
  // The supplier it was synced from, for its mark and "Resync".
  const suppliers = useQuery({
    ...suppliersQuery,
    enabled: c.origin_supplier_id !== null,
  })
  const origin = suppliers.data?.find((s) => s.id === c.origin_supplier_id)
  const resync = useResync()

  return (
    <div className="mx-auto flex w-full max-w-6xl flex-col gap-6">
      <DetailHeader
        icon={
          <VendorIcon
            name={c.name}
            provider={c.provider}
            baseUrl={c.base_url}
            size="lg"
            className="size-full rounded-none border-0"
          />
        }
        title={c.name}
        badges={
          <>
            <Badge variant="outline" className="font-normal">
              <UpstreamProtocolIcon protocol={c.protocol} />
              {PROTOCOLS[c.protocol]}
            </Badge>
            <HealthBadge health={health} upstream={c} now={now} />
            {origin && (
              <Badge variant="outline" className="font-normal">
                <Globe />
                {t("groupDetail.fromSupplier", { name: origin.name })}
              </Badge>
            )}
          </>
        }
        subtitle={<CreatedLine upstreamId={c.id} updatedAt={c.updated_at} />}
        actions={
          <>
            {canWrite && origin && (
              <Button
                type="button"
                variant="outline"
                disabled={!origin.enabled || resync.isPending}
                onClick={() =>
                  resync.mutate({ supplier: origin.id, uids: [c.uid] })
                }
              >
                <RefreshCw
                  data-icon="inline-start"
                  className={cn(resync.isPending && "animate-spin")}
                />
                {t("resync.one")}
              </Button>
            )}
            {canWrite && c.key !== null && (
              <Button
                type="button"
                variant="outline"
                onClick={() => setTesting(true)}
              >
                <Zap data-icon="inline-start" />
                {t("upstreams.test")}
              </Button>
            )}
            <HistoryPageButton onOpen={() => onHistory(true)} />
            {canWrite && (
              <>
                <SettingsPageButton onOpen={() => onEditing(true)} />
                <DeletePageButton onDelete={() => setDeleting(true)} />
              </>
            )}
          </>
        }
      />

      <Tabs value={tab} onValueChange={(v) => onTab(v as UpstreamTab)}>
        <TabsList variant="line">
          <TabsTrigger value="overview">
            {t("upstreamDetail.tabOverview")}
          </TabsTrigger>
          <TabsTrigger value="models">{t("upstreamDetail.models")}</TabsTrigger>
        </TabsList>
        <TabsContent value="overview" className="flex flex-col gap-6 pt-4">
          <Stats upstream={c} report={usage.data} now={now} />
          <Routing upstream={c} allUpstreams={allUpstreams} now={now} />
          <UsageSection report={usage} hours={hours} onHours={setHours} />
        </TabsContent>
        <TabsContent value="models" className="flex flex-col gap-3 pt-4">
          {canWrite && <ModelsToolbar upstream={c} />}
          <UpstreamModelTable
            upstream={c}
            health={health}
            now={now}
            canManage={canWrite}
          />
        </TabsContent>
      </Tabs>

      <UpstreamSettingsDialog
        upstream={c}
        open={editing}
        onOpenChange={onEditing}
      />
      <HistorySheet open={history} onOpenChange={onHistory}>
        <UpstreamHistory upstreamId={c.id} />
      </HistorySheet>
      {testing && (
        <ModelsDialog upstream={c} now={now} onOpenChange={setTesting} />
      )}
      <DeleteUpstreamDialog
        upstream={deleting ? c : null}
        onClose={() => setDeleting(false)}
        onDeleted={() => void navigate({ to: "/upstreams", replace: true })}
      />
    </div>
  )
}

/** The upstream's status; while its key cools down, until when. */
function HealthBadge({
  health,
  upstream: c,
  now,
}: {
  health: Health
  upstream: Upstream
  now: number
}) {
  const { t, i18n } = useTranslation()
  return (
    <Badge variant="outline" className="gap-1.5 font-normal">
      <span
        aria-hidden="true"
        className={cn("size-1.5 rounded-full", DOT[TONE[health]])}
      />
      {t(`upstreams.status.${health}`)}
      {isCooling(c, now) &&
        ` · ${t("upstreamDetail.backAt", {
          when: relativeTime(c.runtime.cooling_until!, i18n.language, now),
        })}`}
    </Badge>
  )
}

/** Requests, success rate and time to first byte over the period; what
 * it is serving now. */
function Stats({
  upstream: c,
  report,
  now,
}: {
  upstream: Upstream
  report: UsageReportView | undefined
  now: number
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const newest = Math.max(
    useNewestRequest({ upstream: c.id }),
    c.usage.last_used_at ?? 0
  )
  const { requests, failed } = reportTotals(report)
  const ttfb = report?.latency.first_byte_p50 ?? null
  return (
    <StatStrip
      stats={[
        {
          label: t("detail.requests"),
          value: report ? requests.toLocaleString(lang) : null,
        },
        {
          label: t("detail.successRate"),
          value: report
            ? requests === 0
              ? "—"
              : percent(requests - failed, requests)
            : null,
        },
        {
          label: t("upstreamDetail.ttfb"),
          value: report ? (ttfb === null ? "—" : duration(ttfb)) : null,
        },
        {
          label: t("upstreamDetail.now"),
          value: (
            <span className="flex flex-wrap items-baseline gap-x-2 gap-y-1">
              {t("upstreams.inFlight", { count: c.runtime.in_flight })}
              {newest > 0 && (
                <span className="text-xs font-normal text-muted-foreground">
                  {t("upstreamDetail.lastRequest", {
                    when: relativeTime(newest, lang, Math.max(now, newest)),
                  })}
                </span>
              )}
            </span>
          ),
        },
      ]}
    />
  )
}

const GROUP_PAGE_SIZES = [6, 12, 24] as const

/** The groups the upstream is in. Its level and tier in each are part
 * of the group's order, shown and edited on the group. */
function Routing({
  upstream: c,
  allUpstreams,
  now,
}: {
  upstream: Upstream
  /** Every upstream: a group's levels depend on all of its members. */
  allUpstreams: Upstream[]
  now: number
}) {
  const { t } = useTranslation()
  const canWrite = useCanWrite("upstreams")
  const groups = useQuery(groupsQuery)
  const [adding, setAdding] = useState(false)
  const [removing, setRemoving] = useState<Group | null>(null)
  const [filter, setFilter] = useState("")
  const byId = new Map((groups.data ?? []).map((g) => [g.id, g]))
  // Listed once the groups have loaded, for their names and short ids.
  const mine = c.groups.flatMap((m) => {
    const g = byId.get(m.id)
    return g ? [{ group: g, place: m }] : []
  })
  const others = (groups.data ?? []).filter(
    (g) => !c.groups.some((m) => m.id === g.id)
  )
  const query = filter.trim().toLowerCase()
  const shown = query
    ? mine.filter(({ group }) =>
        [group.name, group.sid, group.description].some((text) =>
          text?.toLowerCase().includes(query)
        )
      )
    : mine
  const page = usePages(shown, "upstream-groups", undefined, GROUP_PAGE_SIZES)
  return (
    <Card>
      <CardHeader>
        <CardTitle className="flex items-center gap-1.5">
          {t("upstreamDetail.routing")}
          <TitleHelp label={t("upstreamDetail.routing")}>
            <ul className="flex list-disc flex-col gap-1 pl-4">
              <li>{t("upstreamDetail.routingHint")}</li>
              <li>{t("upstreams.noGroupHint")}</li>
              {canWrite && <li>{t("upstreamDetail.routingEdit")}</li>}
            </ul>
          </TitleHelp>
        </CardTitle>
      </CardHeader>
      <CardContent>
        {groups.error ? (
          <QueryError error={groups.error} retry={groups.refetch} />
        ) : groups.isPending || (mine.length === 0 && !canWrite) ? (
          <ListState
            loading={groups.isPending}
            className="min-h-36 border-0 p-2 text-sm text-muted-foreground"
          >
            {t("upstreamDetail.noGroups")}
          </ListState>
        ) : (
          <div className="flex flex-col gap-4">
            {mine.length > 0 && (
              <div className="relative w-full sm:max-w-64">
                <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
                <Input
                  className="h-8 pl-8"
                  placeholder={t("groups.searchPlaceholder")}
                  aria-label={t("upstreams.form.findGroup")}
                  value={filter}
                  onChange={(event) => {
                    setFilter(event.target.value)
                    page.setPage(0)
                  }}
                />
              </div>
            )}
            <div className="grid gap-3 @2xl/main:grid-cols-2 @5xl/main:grid-cols-3">
              {canWrite && (
                <button
                  type="button"
                  onClick={() => setAdding(true)}
                  disabled={others.length === 0}
                  title={
                    others.length === 0
                      ? t("upstreamDetail.inEveryGroup")
                      : undefined
                  }
                  className="flex min-h-36 flex-col items-center justify-center gap-2 rounded-lg border border-dashed text-sm text-muted-foreground transition-colors focus-visible:ring-2 focus-visible:ring-ring enabled:hover:border-foreground/30 enabled:hover:bg-muted/30 enabled:hover:text-foreground disabled:opacity-50"
                >
                  <Plus aria-hidden="true" className="size-5" />
                  {t("upstreamDetail.addToGroup")}
                </button>
              )}
              {page.rows.map(({ group: g, place }) => (
                <GroupPlaceCard
                  key={g.id}
                  group={g}
                  place={place}
                  upstreams={allUpstreams}
                  now={now}
                  onRemove={canWrite ? () => setRemoving(g) : undefined}
                />
              ))}
            </div>
            {query && shown.length === 0 && (
              <p className="text-sm text-muted-foreground">
                {t("groups.noMatch")}
              </p>
            )}
            <Pager pages={page} />
          </div>
        )}
      </CardContent>
      {adding && (
        <AddToGroupDialog
          upstream={c}
          groups={others}
          upstreams={allUpstreams}
          onOpenChange={setAdding}
        />
      )}
      {removing && (
        <RemoveUpstreamDialog
          group={removing}
          upstream={c}
          onClose={() => setRemoving(null)}
        />
      )}
    </Card>
  )
}

/**
 * One group the upstream is in: the groups page's card, with the
 * upstream's level and tier there under the description, and a × that
 * takes the upstream out, after asking. Not a link: the page is about the
 * upstream.
 */
function GroupPlaceCard({
  group: g,
  place,
  upstreams,
  now,
  onRemove,
}: {
  group: Group
  place: Place
  /** Every upstream. */
  upstreams: Upstream[]
  now: number
  onRemove?: () => void
}) {
  const { t } = useTranslation()
  const members = membersOf(upstreams, g.id)
  const rank = levelRanks(members).get(place.priority) ?? 0
  const { tier, custom } = tierOf(String(place.weight))
  return (
    <GroupCardView
      group={g}
      upstreams={members.map((m) => m.upstream)}
      now={now}
      note={
        <span className="text-xs">
          {t("upstreamDetail.placeHere", {
            level: levelLabel(t, rank),
            tier: t(`groups.tier.${custom ? "custom" : tier}`),
          })}
        </span>
      }
      action={
        onRemove && (
          <Button
            variant="ghost"
            size="icon-sm"
            className="text-muted-foreground hover:text-destructive"
            aria-label={t("upstreamDetail.removeFromGroup", { group: g.name })}
            title={t("upstreamDetail.removeFromGroup", { group: g.name })}
            onClick={onRemove}
          >
            <X />
          </Button>
        )
      }
    />
  )
}

/**
 * Puts the upstream in more groups, from its own page. It joins each at
 * its highest live level at the standard tier, as when upstreams are
 * added from the group's page; its place can be changed on the group
 * later. Saved at once.
 */
function AddToGroupDialog({
  upstream: c,
  groups,
  upstreams,
  onOpenChange,
}: {
  upstream: Upstream
  /** The groups it is not in. */
  groups: Group[]
  upstreams: Upstream[]
  onOpenChange: (open: boolean) => void
}) {
  const { t } = useTranslation()
  return (
    <GroupPickerDialog
      title={t("upstreamDetail.addToGroupTitle", { name: c.name })}
      hint={t("upstreamDetail.addToGroupHint")}
      groups={groups}
      done={(count) =>
        t("upstreamDetail.addedToGroups", { count, name: c.name })
      }
      onAdd={(picked) =>
        Promise.all(
          picked.map((g) => {
            // The group's first level: its highest live priority.
            const ps = membersOf(upstreams, g.id)
              .filter((m) => isLive(m.upstream))
              .map((m) => m.place.priority)
            return updateGroup(g.id, {
              add_upstreams: [
                {
                  id: c.id,
                  priority: ps.length ? Math.max(...ps) : 0,
                  weight: WEIGHT.standard,
                },
              ],
            })
          })
        )
      }
      onOpenChange={onOpenChange}
    />
  )
}
