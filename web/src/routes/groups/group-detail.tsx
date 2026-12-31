import { useMemo, useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { Link, useNavigate } from "@tanstack/react-router"
import { Globe, Lock, Plus, Server, X } from "lucide-react"
import { useTranslation } from "react-i18next"

import { suppliersQuery } from "@/api/suppliers"
import { upstreamsQuery } from "@/api/upstreams"
import { groupsQuery } from "@/api/groups"
import { apiKeysQuery } from "@/api/api-keys"
import type { Upstream, Group } from "@/api/types"
import { useCanWrite } from "@/app/can"
import { useCrumbs } from "@/app/crumbs"
import {
  DeletePageButton,
  DetailHeader,
  DetailSkeleton,
  HistoryPageButton,
  HistorySheet,
  SettingsPageButton,
  StatStrip,
} from "@/components/detail-page"
import { CopyText } from "@/components/copy-text"
import { QueryError } from "@/components/query-error"
import { Button } from "@/components/ui/button"
import {
  Card,
  CardAction,
  CardContent,
  CardHeader,
  CardTitle,
} from "@/components/ui/card"
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from "@/components/ui/empty"
import { HelpList, TitleHelp } from "@/components/title-help"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { VendorIcon } from "@/components/vendor-icon"
import { percent, usd } from "@/lib/format"
import { cn } from "@/lib/utils"
import { hostOf } from "@/lib/vendors"
import { healthOf, isLive, TONE, DOT } from "@/routes/upstreams/health"
import {
  failoverOrder,
  levelRanks,
  membersOf,
  modelOrder,
  shares,
  unorderedIn,
} from "@/routes/upstreams/order"
import { DEFAULT, ModelOrderPicker } from "./model-order-picker"
import { Badge } from "@/components/ui/badge"
import { modelsOf } from "./model-order"
import { GroupHistory } from "./group-editor"
import { GroupModelsIcon, groupModels } from "./group-models"
import { DeleteGroupDialog } from "./groups-page"
import {
  AddUpstreamsDialog,
  RemoveUpstreamDialog,
} from "./add-upstreams-dialog"
import { PlaceBadges } from "./place-popover"
import { SubscriptionsCard } from "./subscriptions-card"
import { SyncFromSupplierDialog } from "./sync-from-supplier-dialog"
import { GroupRouting } from "./group-routing"
import { GroupModelTable } from "./group-model-table"
import { AccessTab, GroupSettingsDialog } from "./group-settings"
import { OrderBar, PlaceLastButton } from "./order-bar"
import { ModelsCell, ModelsDialog } from "@/routes/upstreams/models-cell"
import { RatioBadge } from "@/components/ratio-badge"

/**
 * `/groups/$id`: one group. A group decides what its API keys reach and
 * what they pay, so the page shows its upstreams and their state, and
 * the models that gives, and its order, changed where it is shown; who
 * may use it, and its name and multiplier, are edited in tabs of their
 * own, each saved on its own.
 */
export function GroupDetailPage({
  id,
  tab,
  model,
  editing,
  onEditing,
  history,
  onHistory,
  onTab,
}: {
  id: string
  tab: GroupTab
  /** The model whose order the upstreams card opens at. */
  model?: string
  /** The name and price dialog is open (`?edit=1`). */
  editing: boolean
  onEditing: (open: boolean) => void
  /** The history drawer is open (`?history=1`). */
  history: boolean
  onHistory: (open: boolean) => void
  onTab: (tab: GroupTab) => void
}) {
  const { t } = useTranslation()
  const groups = useQuery(groupsQuery)
  const upstreams = useQuery(upstreamsQuery)
  if (groups.error)
    return <QueryError error={groups.error} retry={groups.refetch} />
  if (upstreams.error)
    return <QueryError error={upstreams.error} retry={upstreams.refetch} />
  if (!groups.data || !upstreams.data) return <DetailSkeleton />
  const group = groups.data.find((g) => g.sid === id)
  if (!group)
    return (
      <Empty>
        <EmptyHeader>
          <EmptyTitle>{t("notFound.title")}</EmptyTitle>
          <EmptyDescription>{t("groups.noMatch")}</EmptyDescription>
        </EmptyHeader>
        <EmptyContent>
          <Button asChild variant="outline">
            <Link to="/groups">{t("groups.form.back")}</Link>
          </Button>
        </EmptyContent>
      </Empty>
    )
  return (
    <Detail
      group={group}
      upstreams={upstreams.data.filter((c) =>
        group.upstreams.some((m) => m.id === c.id)
      )}
      allUpstreams={upstreams.data}
      now={upstreams.dataUpdatedAt}
      tab={tab}
      model={model}
      editing={editing}
      onEditing={onEditing}
      history={history}
      onHistory={onHistory}
      onTab={onTab}
    />
  )
}

/** The group page's tabs: what it is and does, its models and what they
 * cost, and who may use it. Its name and multiplier are in a dialog, its
 * changes in a drawer, both from the header. */
export const GROUP_TABS = ["overview", "models", "routing", "access"] as const
export type GroupTab = (typeof GROUP_TABS)[number]

function Detail({
  group: g,
  upstreams,
  allUpstreams,
  now,
  tab,
  model,
  editing,
  onEditing,
  history,
  onHistory,
  onTab,
}: {
  editing: boolean
  onEditing: (open: boolean) => void
  history: boolean
  onHistory: (open: boolean) => void
  /** The open tab, kept in the address (`?tab=models`, `?tab=access`). */
  tab: GroupTab
  model?: string
  onTab: (tab: GroupTab) => void
  group: Group
  /** The group's upstreams. */
  upstreams: Upstream[]
  allUpstreams: Upstream[]
  now: number
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  useCrumbs({ label: g.name })
  const canWrite = useCanWrite("upstreams")
  const navigate = useNavigate()
  const apiKeys = useQuery(apiKeysQuery)
  const [deleting, setDeleting] = useState(false)
  const bound = (apiKeys.data ?? []).filter((tk) => tk.groups.includes(g.id))
  const models = useMemo(() => groupModels(upstreams, now), [upstreams, now])
  // The strip counts what the group offers: withheld models left out.
  const offered = models.filter((m) => !g.disabled_models.includes(m.model))
  const liveModels = offered.filter((m) => m.upstreams.some((x) => x.ok)).length
  const serving = upstreams.filter((c) => c.runtime.serving).length
  const u = g.usage

  return (
    <div className="mx-auto flex w-full max-w-6xl flex-col gap-6">
      <DetailHeader
        icon={<GroupModelsIcon group={g} upstreams={upstreams} />}
        iconClassName="px-2"
        title={g.name}
        badges={
          <>
            <Badge
              variant="outline"
              className="font-normal text-muted-foreground"
            >
              {g.visibility === "public" ? <Globe /> : <Lock />}
              {g.visibility === "public"
                ? t("groups.allAccounts")
                : t("groups.privateTo", { count: g.accounts.length })}
            </Badge>
            <RatioBadge ppm={g.price_ratio} />
          </>
        }
        subtitle={g.description ?? t("groupDetail.noDescription")}
        actions={
          <>
            <HistoryPageButton onOpen={() => onHistory(true)} />
            {canWrite && <SettingsPageButton onOpen={() => onEditing(true)} />}
            {canWrite && (
              <DeletePageButton onDelete={() => setDeleting(true)} />
            )}
          </>
        }
      />

      <Tabs value={tab} onValueChange={(v) => onTab(v as GroupTab)}>
        <TabsList variant="line">
          <TabsTrigger value="overview">
            {t("groupDetail.tabOverview")}
          </TabsTrigger>
          <TabsTrigger value="models">{t("groupDetail.tabModels")}</TabsTrigger>
          <TabsTrigger value="routing">{t("routing.tab")}</TabsTrigger>
          <TabsTrigger value="access">{t("groupDetail.tabAccess")}</TabsTrigger>
        </TabsList>
        <TabsContent value="overview" className="flex flex-col gap-6 pt-4">
          <StatStrip
            stats={[
              {
                label: t("groupDetail.upstreams"),
                value: t("groups.servingOf", {
                  serving,
                  total: upstreams.length,
                }),
              },
              {
                label: t("groupDetail.models"),
                value: `${liveModels} / ${offered.length}`,
              },
              {
                label: t("groupDetail.requests24h"),
                value: u.requests.toLocaleString(lang),
              },
              {
                label: t("groupDetail.spend24h"),
                value: (
                  <span className="flex flex-wrap items-baseline gap-x-2 gap-y-1">
                    {usd(u.cost, lang)}
                    {u.requests > 0 && (
                      <span
                        className={cn(
                          "text-xs font-normal text-muted-foreground",
                          u.failed / u.requests > 0.05 && "text-destructive"
                        )}
                      >
                        {t("groups.failRate", {
                          rate: percent(u.failed, u.requests),
                        })}
                      </span>
                    )}
                  </span>
                ),
              },
            ]}
          />

          <Upstreams
            group={g}
            upstreams={upstreams}
            allUpstreams={allUpstreams}
            now={now}
            initialModel={model}
          />
          <SubscriptionsCard group={g} />
        </TabsContent>
        <TabsContent value="models" className="pt-4">
          <GroupModelTable group={g} upstreams={upstreams} models={models} />
        </TabsContent>
        <TabsContent value="routing" className="pt-4">
          <GroupRouting group={g} upstreams={upstreams} now={now} />
        </TabsContent>
        <TabsContent value="access" className="pt-4">
          <AccessTab group={g} />
        </TabsContent>
      </Tabs>

      <GroupSettingsDialog
        group={g}
        upstreams={upstreams}
        open={editing}
        onOpenChange={onEditing}
      />
      <HistorySheet open={history} onOpenChange={onHistory}>
        <GroupHistory group={g} upstreams={allUpstreams} />
      </HistorySheet>
      <DeleteGroupDialog
        group={deleting ? g : null}
        apiKeyNames={bound.map((tk) => tk.name)}
        onClose={() => setDeleting(false)}
        onDeleted={() => void navigate({ to: "/groups", replace: true })}
      />
    </div>
  )
}

/** The upstreams the group bundles, each with whether it can serve. */
function Upstreams({
  group: g,
  upstreams,
  allUpstreams,
  now,
  initialModel,
}: {
  group: Group
  upstreams: Upstream[]
  /** Every upstream, for adding some to the group. */
  allUpstreams: Upstream[]
  now: number
  /** The model whose order to show first (`?model=`). */
  initialModel?: string
}) {
  const { t } = useTranslation()
  const canWrite = useCanWrite("upstreams")
  const [adding, setAdding] = useState(false)
  const [syncing, setSyncing] = useState(false)
  // Where synced upstreams came from, for their "from X" mark.
  const fromSupplier = upstreams.some((c) => c.origin_supplier_id !== null)
  const suppliers = useQuery({ ...suppliersQuery, enabled: fromSupplier })
  const supplierName = new Map(
    (suppliers.data ?? []).map((s) => [s.id, s.name])
  )
  // The upstream whose models are shown, by id: the dialog follows the
  // upstream as the list refreshes.
  const [viewing, setViewing] = useState<number | null>(null)
  const viewed = upstreams.find((c) => c.id === viewing)
  const [removing, setRemoving] = useState<Upstream | null>(null)
  // Upstreams not in the group yet: what "Add upstreams" can offer.
  const addable = allUpstreams.length > g.upstreams.length
  // The order for one model, what a request for it follows: each upstream
  // with its level and share of the level. The newest model at first.
  const [model, setModel] = useState<string | null>(initialModel ?? null)
  const models = modelsOf(
    g.upstreams.map((m) => m.id),
    upstreams
  )
  // Two views: one model's order (what a request for it follows; the
  // default), or every upstream in the group's own order.
  const [view, setView] = useState<"model" | "upstreams">("model")
  const byModel = view === "model" && models.length > 0
  const picked = !byModel
    ? DEFAULT
    : model !== null && models.includes(model)
      ? model
      : models[0]
  const own = new Set(g.model_orders.map((o) => o.model))
  const waiting = new Set(unorderedIn(upstreams, g).map((x) => x.model))
  const forModel = picked === DEFAULT ? null : modelOrder(upstreams, g, picked)
  const members =
    forModel?.members ??
    membersOf(upstreams, g.id).map((m) => ({ ...m, unordered: false }))
  // Ranks and levels among placed upstreams: one not in a model's own
  // order yet has no level to move between.
  const placed = members.filter((m) => !m.unordered)
  const ranks = levelRanks(placed)
  // The order's priorities, first level first: where an upstream can move.
  const levels = [...ranks].sort((a, b) => a[1] - b[1]).map(([p]) => p)
  const shareOf = forModel ? shares(members) : null
  const sorted = failoverOrder(members)
  return (
    <Card>
      <CardHeader>
        <CardTitle className="flex items-center gap-1.5">
          {t("groups.form.sectionUpstreams")}
          <TitleHelp label={t("groups.form.sectionUpstreams")}>
            <HelpList
              items={[
                t("groupDetail.upstreamsHint"),
                t("groupDetail.orderRule"),
                t("groupDetail.orderWhere"),
              ]}
            />
          </TitleHelp>
        </CardTitle>
        {canWrite && sorted.length > 0 && (
          <CardAction>
            <AddButtons
              addable={addable}
              onAdd={() => setAdding(true)}
              onSync={() => setSyncing(true)}
            />
          </CardAction>
        )}
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        {models.length > 0 && (
          <div className="flex flex-wrap items-center gap-2">
            <Tabs
              value={view}
              onValueChange={(v) => setView(v as "model" | "upstreams")}
            >
              <TabsList>
                <TabsTrigger value="model">
                  {t("groupDetail.viewModel")}
                </TabsTrigger>
                <TabsTrigger value="upstreams">
                  {t("groupDetail.viewUpstreams")}
                </TabsTrigger>
              </TabsList>
            </Tabs>
            {byModel && (
              <ModelOrderPicker
                models={models}
                own={own}
                waiting={waiting}
                value={picked}
                onChange={setModel}
                withDefault={false}
              />
            )}
          </div>
        )}
        {sorted.length > 0 && (
          <OrderBar
            group={g}
            upstreams={upstreams}
            model={picked === DEFAULT ? null : picked}
            canWrite={canWrite}
          />
        )}
        {sorted.length === 0 ? (
          <NoUpstreams
            canWrite={canWrite}
            addable={addable}
            onAdd={() => setAdding(true)}
            onSync={() => setSyncing(true)}
          />
        ) : (
          <ul className="divide-y rounded-panel border">
            {sorted.map(({ upstream: c, place, unordered }) => {
              const health = healthOf(c, now)
              // Shares only for one model: the default order is shared
              // by models its upstreams serve differently.
              const share = forModel ? (shareOf?.get(c.id) ?? null) : null
              return (
                <li
                  key={c.id}
                  className="group flex items-center hover:bg-muted/50"
                >
                  {/* Outside the row's button: it is a button itself,
                      opening the level and tier picker. */}
                  <span className="w-40 shrink-0 py-2.5 pl-3">
                    {unordered ? (
                      <span className="flex items-center gap-1">
                        <Badge variant="outline" className="text-warning">
                          {t("groupDetail.unordered")}
                        </Badge>
                        {canWrite && picked !== DEFAULT && (
                          <PlaceLastButton
                            group={g}
                            upstreams={upstreams}
                            model={picked}
                            upstream={c}
                            levels={levels}
                          />
                        )}
                      </span>
                    ) : (
                      <PlaceBadges
                        group={g}
                        upstreams={upstreams}
                        model={picked === DEFAULT ? null : picked}
                        upstream={c}
                        place={place}
                        levels={levels}
                        rank={ranks.get(place.priority) ?? 0}
                        muted={!isLive(c)}
                        canWrite={canWrite}
                      />
                    )}
                  </span>
                  {/* A click shows the upstream's models here; the dialog
                      links to its page, a step rather than a jump. */}
                  <button
                    type="button"
                    onClick={() => setViewing(c.id)}
                    className="flex min-w-0 flex-1 items-center gap-3 py-2.5 pl-1 text-left"
                  >
                    <VendorIcon
                      name={c.name}
                      provider={c.provider}
                      baseUrl={c.base_url}
                      size="sm"
                      className={cn(!c.runtime.serving && "opacity-40")}
                    />
                    <span className="flex min-w-0 flex-col">
                      <span className="flex min-w-0 items-center gap-1">
                        <span className="truncate text-sm font-medium">
                          {c.name}
                        </span>
                        <CopyText
                          text={c.name}
                          label={t("groupDetail.copyName")}
                        />
                        {c.origin_supplier_id !== null &&
                          supplierName.has(c.origin_supplier_id) && (
                            <Badge
                              variant="outline"
                              className="shrink-0 font-normal text-muted-foreground"
                            >
                              {t("groupDetail.fromSupplier", {
                                name:
                                  supplierName.get(c.origin_supplier_id) ?? "",
                              })}
                            </Badge>
                          )}
                        {c.origin_gone_at !== null && (
                          <Badge
                            variant="outline"
                            className="shrink-0 font-normal text-warning"
                          >
                            {t("groupDetail.originGone")}
                          </Badge>
                        )}
                      </span>
                      <span className="truncate font-mono text-xs text-muted-foreground">
                        {hostOf(c.base_url) ?? c.base_url}
                      </span>
                    </span>
                    <span className="ml-auto flex shrink-0 items-center gap-1.5 text-xs text-muted-foreground">
                      <span
                        aria-hidden="true"
                        className={cn(
                          "size-1.5 rounded-full",
                          DOT[TONE[health]]
                        )}
                      />
                      {t(`upstreams.status.${health}`)}
                      {share !== null && share < 1 && (
                        <>
                          <span aria-hidden>·</span>
                          <span className="tabular-nums">
                            {t("upstreams.trafficShare", {
                              share: percent(share, 1),
                            })}
                          </span>
                        </>
                      )}
                    </span>
                  </button>
                  {/* One width, the pill at its left, so the pills of
                      every row start in the same column. */}
                  <span className="flex w-28 shrink-0 py-2 pl-2">
                    <ModelsCell upstream={c} health={health} now={now} />
                  </span>
                  <span className="shrink-0 pr-2">
                    {canWrite && (
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        className="text-muted-foreground hover:text-destructive"
                        aria-label={t("groupDetail.removeUpstream", {
                          name: c.name,
                        })}
                        onClick={() => setRemoving(c)}
                      >
                        <X />
                      </Button>
                    )}
                  </span>
                </li>
              )
            })}
          </ul>
        )}
      </CardContent>
      {viewed && (
        <ModelsDialog
          upstream={viewed}
          now={now}
          pageLink
          onOpenChange={(o) => !o && setViewing(null)}
        />
      )}
      <RemoveUpstreamDialog
        group={g}
        upstream={removing}
        onClose={() => setRemoving(null)}
      />
      {adding && (
        <AddUpstreamsDialog
          group={g}
          upstreams={allUpstreams}
          onOpenChange={setAdding}
        />
      )}
      {syncing && (
        <SyncFromSupplierDialog group={g} onOpenChange={setSyncing} />
      )}
    </Card>
  )
}

/** "Add upstreams" (a picker over upstreams not in the group, saved at
 * once, when there are any; the main action, in the primary color) and
 * "Sync from supplier". */
function AddButtons({
  addable,
  onAdd,
  onSync,
  primary = false,
}: {
  addable: boolean
  onAdd: () => void
  /** Opens "Sync from a supplier". */
  onSync: () => void
  /** The first action is the main one (in the empty state). */
  primary?: boolean
}) {
  const { t } = useTranslation()
  return (
    <div className="flex gap-2">
      {addable && (
        <Button
          variant="default"
          size={primary ? "default" : "sm"}
          onClick={onAdd}
        >
          <Plus data-icon="inline-start" />
          {t("groupDetail.addUpstreams")}
        </Button>
      )}
      <Button
        variant={primary && !addable ? "default" : "outline"}
        size={primary ? "default" : "sm"}
        onClick={onSync}
      >
        <Globe data-icon="inline-start" />
        {t("groupDetail.syncFromSupplier")}
      </Button>
    </div>
  )
}

/**
 * A group with no upstreams serves nothing: says so, and offers the ways
 * out.
 */
function NoUpstreams({
  canWrite,
  addable,
  onAdd,
  onSync,
}: {
  canWrite: boolean
  addable: boolean
  onAdd: () => void
  onSync: () => void
}) {
  const { t } = useTranslation()
  return (
    <Empty className="border border-dashed py-8">
      <EmptyHeader>
        <EmptyMedia variant="icon">
          <Server />
        </EmptyMedia>
        <EmptyTitle>{t("groupDetail.noUpstreamsTitle")}</EmptyTitle>
        <EmptyDescription>{t("groupDetail.noUpstreams")}</EmptyDescription>
      </EmptyHeader>
      {canWrite && (
        <EmptyContent>
          <AddButtons addable={addable} onAdd={onAdd} onSync={onSync} primary />
        </EmptyContent>
      )}
    </Empty>
  )
}
