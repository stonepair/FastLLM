import { useMemo, useState } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import { Link, useNavigate } from "@tanstack/react-router"
import {
  ChevronRight,
  Eye,
  Layers,
  Globe,
  LayoutGrid,
  List,
  MoreHorizontal,
  Pencil,
  Plus,
  Search,
  Trash2,
} from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { upstreamsQuery } from "@/api/upstreams"
import { ApiError } from "@/api/client"
import { deleteGroup, groupsQuery } from "@/api/groups"
import { apiKeysQuery } from "@/api/api-keys"
import { usersQuery } from "@/api/accounts"
import type { Upstream, Group, User } from "@/api/types"
import { AccountKindIcon, MemberCount } from "@/components/account-kind"
import { GroupModelsCell, GroupModelsIcon } from "./group-models"
import { GroupCardView } from "./group-card"
import { GroupSettingsDialog } from "./group-settings"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { useCanWrite, useIsPlatformOwner } from "@/app/can"
import { PageHeader } from "@/components/page-header"
import { Pager, usePages } from "@/components/pager"
import { QueryError } from "@/components/query-error"
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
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
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { VendorIcon } from "@/components/vendor-icon"
import { errorText } from "@/i18n/errors"
import { percent, usd } from "@/lib/format"
import { cn } from "@/lib/utils"
import { vendorOf, vendorOfModel } from "@/lib/vendors"
import { showFrom, stickyEnd } from "@/components/responsive"
import { RatioBadge } from "@/components/ratio-badge"
import { unorderedIn } from "@/routes/upstreams/order"
import { FacetFilter } from "@/components/facet-filter"
import { SuppliersTab } from "./suppliers-tab"
import { SyncKeysTab } from "./sync-keys-tab"

/** How the groups are laid out: cards by default, or the table. */
type GroupsView = "cards" | "table"
const VIEW_KEY = "fastllm.view.groups"

/** The layout picked last on this browser (localStorage). */
function useGroupsView(): [GroupsView, (v: GroupsView) => void] {
  const [view, setView] = useState<GroupsView>(() => {
    try {
      return localStorage.getItem(VIEW_KEY) === "table" ? "table" : "cards"
    } catch {
      return "cards"
    }
  })
  return [
    view,
    (v) => {
      setView(v)
      try {
        localStorage.setItem(VIEW_KEY, v)
      } catch {
        /* private mode: just this visit */
      }
    },
  ]
}

/** Upstream icons shown in a row before "+N". */
const STACK = 4

/** The groups page's tabs. */
export type GroupsTab = "groups" | "downstream" | "suppliers"

/**
 * `/groups`: the groups, and for platform owners what crosses to other
 * sites: distribution keys handing this site's upstreams to downstream
 * sites, and the upstream sites this one syncs from.
 */
export function GroupsPage({
  tab = "groups",
  onTab,
}: {
  tab?: GroupsTab
  onTab: (tab: GroupsTab) => void
}) {
  const { t } = useTranslation()
  const owner = useIsPlatformOwner()
  const shownTab: GroupsTab = owner ? tab : "groups"
  return (
    <div className="flex flex-col gap-6">
      <PageHeader
        title={t("nav.groups")}
        description={t("groups.description")}
      />
      {owner ? (
        <Tabs value={shownTab} onValueChange={(v) => onTab(v as GroupsTab)}>
          <TabsList variant="line">
            <TabsTrigger value="groups">{t("groups.tabGroups")}</TabsTrigger>
            <TabsTrigger value="downstream">
              {t("groups.tabDownstream")}
            </TabsTrigger>
            <TabsTrigger value="suppliers">
              {t("groups.tabSuppliers")}
            </TabsTrigger>
          </TabsList>
          <TabsContent value="groups" className="pt-4">
            <GroupList />
          </TabsContent>
          <TabsContent value="downstream" className="pt-4">
            <SyncKeysTab />
          </TabsContent>
          <TabsContent value="suppliers" className="pt-4">
            <SuppliersTab />
          </TabsContent>
        </Tabs>
      ) : (
        <GroupList />
      )}
    </div>
  )
}

/** The groups themselves, as cards or a table. */
function GroupList() {
  const { t } = useTranslation()
  const canWrite = useCanWrite("upstreams")
  const groups = useQuery(groupsQuery)
  const upstreams = useQuery(upstreamsQuery)
  const apiKeys = useQuery(apiKeysQuery)
  const users = useQuery(usersQuery)
  const accountById = useMemo(
    () => new Map((users.data ?? []).map((u) => [u.id, u])),
    [users.data]
  )
  const navigate = useNavigate()
  const [q, setQ] = useState("")
  // Groups offering any of these models.
  const [models, setModels] = useState<Set<string>>(new Set())
  const [editingId, setEditingId] = useState<number | null>(null)
  const [deleting, setDeleting] = useState<Group | null>(null)
  const [view, setView] = useGroupsView()

  const byId = useMemo(
    () => new Map((upstreams.data ?? []).map((c) => [c.id, c])),
    [upstreams.data]
  )
  const apiKeyName = useMemo(
    () => new Map((apiKeys.data ?? []).map((tk) => [tk.id, tk.name])),
    [apiKeys.data]
  )
  const all = useMemo(() => groups.data ?? [], [groups.data])
  const editing = all.find((g) => g.id === editingId)
  // The models each group's upstreams offer, by group id.
  const modelsOf = useMemo(
    () =>
      new Map(
        all.map((g) => [
          g.id,
          new Set(
            g.upstreams.flatMap(
              (m) => byId.get(m.id)?.models.map((x) => x.model) ?? []
            )
          ),
        ])
      ),
    [all, byId]
  )
  const modelOptions = useMemo(() => {
    const n = new Map<string, number>()
    for (const ms of modelsOf.values())
      for (const m of ms) n.set(m, (n.get(m) ?? 0) + 1)
    return [...n.keys()]
      .sort((a, b) => a.localeCompare(b))
      .map((m) => ({
        value: m,
        label: m,
        icon: <VendorIcon name={m} vendor={vendorOfModel(m)} size="sm" />,
        count: n.get(m) ?? 0,
      }))
  }, [modelsOf])
  const shown = useMemo(() => {
    const f = q.trim().toLowerCase()
    return all.filter(
      (g) =>
        (!f ||
          g.name.toLowerCase().includes(f) ||
          (g.description?.toLowerCase().includes(f) ?? false)) &&
        (models.size === 0 ||
          [...models].some((m) => modelsOf.get(g.id)?.has(m)))
    )
  }, [all, q, models, modelsOf])

  const upstreamsOf = (g: Group) =>
    g.upstreams
      .map((m) => byId.get(m.id))
      .filter((c): c is Upstream => c !== undefined)
  const open = (g: Group) =>
    void navigate({ to: "/groups/$id", params: { id: g.sid } })
  const edit = (g: Group) => setEditingId(g.id)
  const create = (
    <Button onClick={() => void navigate({ to: "/groups/new" })}>
      <Plus data-icon="inline-start" />
      {t("groups.create")}
    </Button>
  )
  const page = usePages(shown, "groups")

  return (
    <div className="flex flex-col gap-3">
      {groups.error ? (
        <QueryError error={groups.error} retry={groups.refetch} />
      ) : groups.isPending ? (
        <div className="flex flex-col gap-2">
          {[0, 1, 2].map((i) => (
            <Skeleton key={i} className="h-14 w-full" />
          ))}
        </div>
      ) : all.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <Layers />
            </EmptyMedia>
            <EmptyTitle>{t("groups.emptyTitle")}</EmptyTitle>
            <EmptyDescription>{t("groups.emptyDescription")}</EmptyDescription>
          </EmptyHeader>
          <EmptyContent>{canWrite && create}</EmptyContent>
        </Empty>
      ) : (
        <div className="flex flex-col gap-3">
          <div className="flex items-center gap-3">
            <div className="relative w-full sm:w-64">
              <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
              <Input
                className="h-8 pl-8"
                placeholder={t("groups.searchPlaceholder")}
                aria-label={t("common.search")}
                value={q}
                onChange={(e) => setQ(e.target.value)}
              />
            </div>
            {modelOptions.length > 0 && (
              <FacetFilter
                title={t("groups.filter.model")}
                options={modelOptions}
                selected={models}
                onChange={setModels}
              />
            )}
            <ToggleGroup
              type="single"
              variant="outline"
              size="sm"
              className="ml-auto"
              value={view}
              onValueChange={(v) => v && setView(v as GroupsView)}
              aria-label={t("groups.view.label")}
            >
              <ToggleGroupItem
                value="cards"
                aria-label={t("groups.view.cards")}
                title={t("groups.view.cards")}
              >
                <LayoutGrid />
              </ToggleGroupItem>
              <ToggleGroupItem
                value="table"
                aria-label={t("groups.view.table")}
                title={t("groups.view.table")}
              >
                <List />
              </ToggleGroupItem>
            </ToggleGroup>
            {canWrite && create}
          </div>
          {view === "cards" ? (
            shown.length === 0 ? (
              <div className="flex h-24 items-center justify-center rounded-md border bg-card text-sm text-muted-foreground">
                {t("groups.noMatch")}
              </div>
            ) : (
              <div className="grid gap-3 @2xl/main:grid-cols-2 @5xl/main:grid-cols-3 @7xl/main:grid-cols-4">
                {page.rows.map((g) => (
                  <GroupCard
                    key={g.id}
                    group={g}
                    upstreams={upstreamsOf(g)}
                    now={upstreams.dataUpdatedAt}
                    onOpen={open}
                    onEdit={edit}
                    onDelete={setDeleting}
                  />
                ))}
              </div>
            )
          ) : (
            <div className="rounded-md border bg-card">
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>{t("groups.col.group")}</TableHead>
                    <TableHead className={showFrom("md")}>
                      {t("groups.col.upstreams")}
                    </TableHead>
                    <TableHead className={showFrom("lg")}>
                      {t("groups.col.models")}
                    </TableHead>
                    <TableHead className={showFrom("xl")}>
                      {t("groups.col.accounts")}
                    </TableHead>
                    <TableHead className={showFrom("xl")}>
                      {t("groups.col.apiKeys")}
                    </TableHead>
                    <TableHead className={showFrom("sm")}>
                      {t("groups.col.ratio")}
                    </TableHead>
                    <TableHead className={showFrom("lg")}>
                      {t("groups.col.usage")}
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
                        colSpan={8}
                        className="h-24 text-center text-muted-foreground"
                      >
                        {t("groups.noMatch")}
                      </TableCell>
                    </TableRow>
                  ) : (
                    page.rows.map((g) => (
                      <GroupRow
                        key={g.id}
                        group={g}
                        upstreams={upstreamsOf(g)}
                        apiKeyNames={g.api_keys.map(
                          (id) => apiKeyName.get(id) ?? `#${id}`
                        )}
                        now={upstreams.dataUpdatedAt}
                        accounts={g.accounts
                          .map((a) => accountById.get(a.id))
                          .filter((a): a is User => a !== undefined)}
                        onOpen={open}
                        onEdit={edit}
                        onDelete={setDeleting}
                      />
                    ))
                  )}
                </TableBody>
              </Table>
            </div>
          )}
          <Pager pages={page} />
        </div>
      )}
      {canWrite && editing && (
        <GroupSettingsDialog
          group={editing}
          upstreams={upstreamsOf(editing)}
          open
          onOpenChange={(open) => {
            if (!open) setEditingId(null)
          }}
        />
      )}
      <DeleteGroupDialog
        group={deleting}
        apiKeyNames={(deleting?.api_keys ?? []).map(
          (id) => apiKeyName.get(id) ?? `#${id}`
        )}
        onClose={() => setDeleting(null)}
      />
    </div>
  )
}

function GroupRow({
  group: g,
  upstreams,
  apiKeyNames,
  now,
  accounts,
  onOpen,
  onEdit,
  onDelete,
}: {
  group: Group
  upstreams: Upstream[]
  apiKeyNames: string[]
  /** When the upstreams were fetched, to judge cooling keys. */
  now: number
  /** Customer accounts allowed the group. */
  accounts: User[]
  onOpen: (g: Group) => void
  onEdit: (g: Group) => void
  onDelete: (g: Group) => void
}) {
  const { t, i18n } = useTranslation()
  const u = g.usage
  const serving = upstreams.filter((c) => c.runtime.serving).length
  // The upstreams' vendors, each once (two keys of one upstream are one
  // logo), the vendor with the most upstreams first; one counts as
  // serving when any of its upstreams does.
  const vendors = useMemo(() => {
    const by = new Map<
      string,
      { key: string; upstream: Upstream; n: number; serving: boolean }
    >()
    for (const c of upstreams) {
      const key = vendorOf(c.provider, c.base_url)?.id ?? `other:${c.name}`
      const v = by.get(key)
      if (v) {
        v.n++
        v.serving ||= c.runtime.serving
      } else by.set(key, { key, upstream: c, n: 1, serving: c.runtime.serving })
    }
    return [...by.values()].sort(
      (a, b) => b.n - a.n || a.key.localeCompare(b.key)
    )
  }, [upstreams])
  // Models whose own order leaves out some of its upstreams.
  const unordered = unorderedIn(upstreams, g)
  return (
    <TableRow
      className="cursor-pointer"
      // Clicks in a dialog the row opened bubble here too: only those on
      // the row itself open the group.
      onClick={(e) => {
        if (e.currentTarget.contains(e.target as Node)) onOpen(g)
      }}
    >
      <TableCell>
        <div className="flex min-w-0 items-center gap-3">
          <GroupModelsIcon group={g} upstreams={upstreams} />
          <div className="flex min-w-0 flex-col">
            <span className="flex items-center gap-2">
              <span className="truncate font-medium">{g.name}</span>
              {unordered.length > 0 && (
                <Badge
                  variant="outline"
                  className="shrink-0 text-warning"
                  title={unordered.map((x) => x.model).join(", ")}
                >
                  {t("groups.unorderedBadge", { count: unordered.length })}
                </Badge>
              )}
            </span>
            {g.description && (
              <span className="max-w-44 truncate text-xs text-muted-foreground @xl/main:max-w-72">
                {g.description}
              </span>
            )}
          </div>
        </div>
      </TableCell>
      <TableCell className={showFrom("md")}>
        {upstreams.length === 0 ? (
          <span className="text-sm text-muted-foreground">
            {t("groups.noUpstreams")}
          </span>
        ) : (
          <div className="flex items-center gap-3">
            <Tooltip>
              <TooltipTrigger asChild>
                {/* Each vendor once, overlapping like the model stacks;
                    the upstreams themselves are named on hover. */}
                <div className="flex -space-x-1">
                  {vendors.slice(0, STACK).map((v, i) => (
                    <VendorIcon
                      key={v.key}
                      name={v.upstream.name}
                      provider={v.upstream.provider}
                      baseUrl={v.upstream.base_url}
                      size="sm"
                      className={cn(
                        "relative bg-background",
                        !v.serving && "opacity-40"
                      )}
                      style={{ zIndex: STACK - i }}
                    />
                  ))}
                  {vendors.length > STACK && (
                    <span className="relative flex size-5 items-center justify-center rounded-sm border bg-muted text-[10px] text-muted-foreground tabular-nums">
                      +{vendors.length - STACK}
                    </span>
                  )}
                </div>
              </TooltipTrigger>
              <TooltipContent className="max-w-xs">
                {upstreams.map((c) => c.name).join(", ")}
              </TooltipContent>
            </Tooltip>
            <span
              className={cn(
                "text-xs tabular-nums",
                serving < upstreams.length
                  ? "text-warning"
                  : "text-muted-foreground"
              )}
            >
              {t("groups.servingOf", {
                serving,
                total: upstreams.length,
              })}
            </span>
          </div>
        )}
      </TableCell>
      <TableCell
        onClick={(e) => e.stopPropagation()}
        className={showFrom("lg")}
      >
        <GroupModelsCell group={g} upstreams={upstreams} now={now} />
      </TableCell>
      <TableCell
        onClick={(e) => e.stopPropagation()}
        className={showFrom("xl")}
      >
        <GroupAccountsCell group={g} accounts={accounts} />
      </TableCell>
      <TableCell className={showFrom("xl")}>
        {apiKeyNames.length === 0 ? (
          <span className="text-sm text-muted-foreground">
            {t("groups.noApiKeys")}
          </span>
        ) : (
          <Tooltip>
            <TooltipTrigger asChild>
              <span className="text-sm tabular-nums">
                {t("groups.apiKeyCount", { count: apiKeyNames.length })}
              </span>
            </TooltipTrigger>
            <TooltipContent className="max-w-xs">
              {apiKeyNames.join(", ")}
            </TooltipContent>
          </Tooltip>
        )}
      </TableCell>
      <TableCell className={showFrom("sm")}>
        <RatioBadge ppm={g.price_ratio} />
      </TableCell>
      <TableCell className={showFrom("lg")}>
        {u.requests === 0 ? (
          <span className="text-sm text-muted-foreground">
            {t("groups.idle")}
          </span>
        ) : (
          <div className="flex flex-col gap-0.5 tabular-nums">
            <span className="text-sm">
              {t("groups.requests", { count: u.requests })}
              <span className="text-muted-foreground">
                {" · "}
                {usd(u.cost, i18n.language)}
              </span>
            </span>
            <span
              className={cn(
                "text-xs text-muted-foreground",
                u.failed / u.requests > 0.05 && "text-destructive"
              )}
            >
              {t("groups.failRate", { rate: percent(u.failed, u.requests) })}
            </span>
          </div>
        )}
      </TableCell>
      <TableCell onClick={(e) => e.stopPropagation()} className={stickyEnd}>
        <GroupMenu
          group={g}
          onOpen={onOpen}
          onEdit={onEdit}
          onDelete={onDelete}
        />
      </TableCell>
    </TableRow>
  )
}

/** A group's actions: its page for everyone, editing and deleting for
 * those who may change groups. The row's and the card's alike. */
function GroupMenu({
  group: g,
  onOpen,
  onEdit,
  onDelete,
}: {
  group: Group
  onOpen: (g: Group) => void
  onEdit: (g: Group) => void
  onDelete: (g: Group) => void
}) {
  const { t } = useTranslation()
  const canWrite = useCanWrite("upstreams")
  return (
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
          <DropdownMenuItem onSelect={() => onOpen(g)}>
            <Eye />
            {t("common.details")}
          </DropdownMenuItem>
          {canWrite && (
            <DropdownMenuItem onSelect={() => onEdit(g)}>
              <Pencil />
              {t("groups.edit")}
            </DropdownMenuItem>
          )}
        </DropdownMenuGroup>
        {canWrite && (
          <>
            <DropdownMenuSeparator />
            <DropdownMenuGroup>
              <DropdownMenuItem
                variant="destructive"
                onSelect={() => onDelete(g)}
              >
                <Trash2 />
                {t("common.delete")}
              </DropdownMenuItem>
            </DropdownMenuGroup>
          </>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

/** A group as a card on the groups page: the shared card, opening the
 * group's page, with its menu. */
function GroupCard({
  group: g,
  upstreams,
  now,
  onOpen,
  onEdit,
  onDelete,
}: {
  group: Group
  upstreams: Upstream[]
  now: number
  onOpen: (g: Group) => void
  onEdit: (g: Group) => void
  onDelete: (g: Group) => void
}) {
  return (
    <GroupCardView
      group={g}
      upstreams={upstreams}
      now={now}
      onOpen={() => onOpen(g)}
      action={
        <GroupMenu
          group={g}
          onOpen={onOpen}
          onEdit={onEdit}
          onDelete={onDelete}
        />
      }
    />
  )
}

/**
 * Asks before deleting. When API keys are limited to the group, says which
 * ones would lose its upstreams, and deletes only on a second confirm.
 */
export function DeleteGroupDialog({
  group,
  apiKeyNames,
  onClose,
  onDeleted,
}: {
  group: Group | null
  apiKeyNames: string[]
  onClose: () => void
  onDeleted?: () => void
}) {
  const { t } = useTranslation()
  const inUse = (group?.api_keys.length ?? 0) > 0
  const remove = useMutation({
    mutationFn: (g: Group) => deleteGroup(g.id, inUse),
    onSuccess: async (_, g) => {
      toast.success(t("groups.deleted", { name: g.name }))
      onClose()
      onDeleted?.()
    },
    onError: (e) =>
      toast.error(
        e instanceof ApiError && e.code === "conflict"
          ? e.message
          : errorText(t, e)
      ),
  })
  return (
    <AlertDialog open={group !== null} onOpenChange={(o) => !o && onClose()}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>
            {t("groups.deleteTitle", { name: group?.name ?? "" })}
          </AlertDialogTitle>
          <AlertDialogDescription>
            {inUse
              ? t("groups.deleteInUse", {
                  count: apiKeyNames.length,
                  names: apiKeyNames.join(", "),
                })
              : t("groups.deleteDescription")}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            disabled={remove.isPending}
            onClick={(e) => {
              e.preventDefault()
              if (group) remove.mutate(group)
            }}
          >
            {inUse ? t("groups.deleteAnyway") : t("common.delete")}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}

/** Account icons shown before the count. */
const ACCOUNT_STACK = 3

/**
 * Which customer accounts may use a group: a few kind marks and a count;
 * a click lists them, personal and team, with each team's size.
 */
function GroupAccountsCell({
  group,
  accounts,
}: {
  group: Group
  accounts: User[]
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  if (group.visibility === "public")
    return (
      <span className="flex items-center gap-1.5 text-sm">
        <Globe className="size-4 text-muted-foreground" />
        {t("groups.allAccounts")}
      </span>
    )
  if (accounts.length === 0)
    return (
      <span className="text-sm text-muted-foreground">
        {t("groups.noAccounts")}
      </span>
    )
  const teams = accounts.filter((a) => a.kind === "team").length
  // Accounts the group charges a ratio of their own.
  const own = new Map(group.accounts.map((a) => [a.id, a.price_ratio]))
  return (
    <>
      <button
        type="button"
        className="-m-1 flex items-center gap-2 rounded-md p-1 hover:bg-muted"
        aria-label={t("groups.accountsOpen", {
          name: group.name,
          count: accounts.length,
        })}
        onClick={() => setOpen(true)}
      >
        <span className="flex gap-0.5">
          {accounts.slice(0, ACCOUNT_STACK).map((a) => (
            <AccountKindIcon key={a.id} kind={a.kind} />
          ))}
        </span>
        <span className="text-sm tabular-nums">
          {t("groups.accountCount", { count: accounts.length })}
        </span>
        {teams > 0 && (
          <span className="text-xs text-muted-foreground tabular-nums">
            {t("groups.teamCount", { count: teams })}
          </span>
        )}
      </button>
      {open && (
        <Dialog open onOpenChange={setOpen}>
          <DialogContent className="sm:max-w-md">
            <DialogHeader>
              <DialogTitle>
                {t("groups.accountsTitle", { name: group.name })}
              </DialogTitle>
              <DialogDescription>{t("groups.accountsHint")}</DialogDescription>
            </DialogHeader>
            <ul className="-mx-1 flex max-h-96 flex-col overflow-y-auto">
              {accounts.map((a) => (
                <li key={a.id}>
                  <Link
                    to="/users/$id"
                    params={{ id: a.sid }}
                    className="flex items-center gap-3 rounded-md px-2 py-2.5 hover:bg-muted"
                  >
                    <AccountKindIcon kind={a.kind} />
                    <span
                      className={cn(
                        "min-w-0 flex-1 truncate text-sm font-medium",
                        !a.enabled && "text-muted-foreground"
                      )}
                    >
                      {a.name}
                    </span>
                    <MemberCount
                      kind={a.kind}
                      members={a.members}
                      limit={a.member_limit}
                    />
                    {own.get(a.id) != null && (
                      <RatioBadge ppm={own.get(a.id) ?? 0} />
                    )}
                    {!a.enabled && (
                      <Badge
                        variant="outline"
                        className="text-muted-foreground"
                      >
                        {t("accounts.disabled")}
                      </Badge>
                    )}
                    <ChevronRight className="size-4 text-muted-foreground" />
                  </Link>
                </li>
              ))}
            </ul>
          </DialogContent>
        </Dialog>
      )}
    </>
  )
}
