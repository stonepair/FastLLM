import { useMemo, useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { KeyRound, Plus, Search, X } from "lucide-react"
import { useTranslation } from "react-i18next"

import { usersQuery } from "@/api/accounts"
import { groupsQuery } from "@/api/groups"
import { apiKeyHoldersQuery, apiKeysQuery } from "@/api/api-keys"
import type { ApiKey, Group } from "@/api/types"
import { useCanWrite } from "@/app/can"
import { AccountKindIcon } from "@/components/account-kind"
import { GroupTile } from "@/components/group-tag"
import { PageHeader } from "@/components/page-header"
import { Pager, usePages } from "@/components/pager"
import { QueryError } from "@/components/query-error"
import { showFrom, stickyEnd } from "@/components/responsive"
import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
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
import { percent, usd } from "@/lib/format"
import { cn } from "@/lib/utils"
import { FacetFilter } from "@/components/facet-filter"
import { SearchFilter } from "@/components/search-filter"
import { BulkBar } from "./bulk-bar"
import {
  BLOCKED,
  NO_FILTERS,
  STATUSES,
  type ApiKeyFilters,
  accountKey,
  matches,
  statusOf,
} from "./api-key-status"
import { ApiKeyRow } from "./api-key-row"
import { CreateApiKeyDialog } from "./create-api-key-dialog"
import { DeleteApiKeyDialog } from "./delete-api-key-dialog"
import { EditApiKeyDialog } from "./edit-api-key-dialog"

/**
 * `/api-keys`: every API key, with a summary of the last day above the
 * list, filters by status, account and group, and each API key's groups
 * changeable in place.
 */
export function ApiKeysPage({
  creating,
  onCreating,
}: {
  /** The new API key dialog is open (`?create=1`). */
  creating: boolean
  onCreating: (open: boolean) => void
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const canWrite = useCanWrite("api_keys")
  const apiKeys = useQuery(apiKeysQuery)
  const groups = useQuery(groupsQuery)
  const users = useQuery(usersQuery)
  const navigate = useNavigate()
  const [filters, setFilters] = useState<ApiKeyFilters>(NO_FILTERS)
  const [deleting, setDeleting] = useState<ApiKey | null>(null)
  // API keys ticked for a bulk action, by id.
  const [picked, setPicked] = useState<Set<number>>(new Set())
  // Expiry is judged against when the list arrived, not the clock.
  const now = apiKeys.dataUpdatedAt

  const groupById = useMemo(
    () => new Map((groups.data ?? []).map((g) => [g.id, g])),
    [groups.data]
  )
  const userById = useMemo(
    () => new Map((users.data ?? []).map((u) => [u.id, u])),
    [users.data]
  )
  const all = useMemo(() => apiKeys.data ?? [], [apiKeys.data])
  const shown = useMemo(
    () =>
      all
        .filter((tk) => matches(tk, filters, now))
        // Newest first; ids break ties within a second.
        .sort((a, b) => b.created_at - a.created_at || b.id - a.id),
    [all, filters, now]
  )
  const page = usePages(shown, "tokens")

  // The status filter counts the API keys the other filters leave, so it
  // offers only statuses that would show something. Accounts and groups
  // can be many: their filters search the server instead of listing all.
  const statuses = useMemo(() => {
    const n = new Map<string, number>()
    for (const tk of all)
      if (matches(tk, filters, now, "status")) {
        const s = statusOf(tk, now)
        n.set(s, (n.get(s) ?? 0) + 1)
      }
    return STATUSES.map((v) => ({
      value: v,
      label: t(`apiKeys.status.${v}`),
      count: n.get(v) ?? 0,
    })).filter((o) => o.count > 0 || filters.status.has(o.value))
  }, [all, filters, now, t])
  const severalAccounts = useMemo(
    () => new Set(all.map(accountKey)).size > 1,
    [all]
  )
  const filtered =
    filters.q.trim() !== "" ||
    filters.status.size + filters.account.size + filters.group.size > 0

  // The tiles: how many serve, what they did today, what needs a look.
  const summary = useMemo(() => {
    let active = 0
    let blocked = 0
    let requests = 0
    let failed = 0
    let cost = 0
    for (const tk of all) {
      const s = statusOf(tk, now)
      if (s === "active") active++
      if (BLOCKED.has(s)) blocked++
      requests += tk.usage.requests
      failed += tk.usage.failed
      cost += tk.usage.cost
    }
    return { active, blocked, requests, failed, cost }
  }, [all, now])

  // Only what the filters show can be acted on: a hidden ticked API key is
  // left out rather than changed unseen.
  const chosen = useMemo(
    () => shown.filter((tk) => picked.has(tk.id)),
    [shown, picked]
  )
  const allPicked = shown.length > 0 && chosen.length === shown.length
  const pick = (id: number, on: boolean) =>
    setPicked((p) => {
      const next = new Set(p)
      if (on) next.add(id)
      else next.delete(id)
      return next
    })

  const open = (tk: ApiKey) =>
    void navigate({ to: "/api-keys/$id", params: { id: tk.sid } })
  // Edited in a dialog over the list, not on a page of its own.
  const [editing, setEditing] = useState<ApiKey | null>(null)
  const edit = (tk: ApiKey) => setEditing(tk)
  const create = (
    <Button onClick={() => onCreating(true)}>
      <Plus data-icon="inline-start" />
      {t("apiKeys.create")}
    </Button>
  )

  return (
    <div className="flex flex-col gap-6">
      <PageHeader
        title={t("nav.apiKeys")}
        description={t("apiKeys.description")}
        actions={all.length > 0 && canWrite && create}
      />
      {apiKeys.error ? (
        <QueryError error={apiKeys.error} retry={apiKeys.refetch} />
      ) : apiKeys.isPending ? (
        <div className="flex flex-col gap-2">
          {[0, 1, 2].map((i) => (
            <Skeleton key={i} className="h-14 w-full" />
          ))}
        </div>
      ) : all.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <KeyRound />
            </EmptyMedia>
            <EmptyTitle>{t("apiKeys.emptyTitle")}</EmptyTitle>
            <EmptyDescription>{t("apiKeys.emptyDescription")}</EmptyDescription>
          </EmptyHeader>
          <EmptyContent>{canWrite && create}</EmptyContent>
        </Empty>
      ) : (
        <div className="flex flex-col gap-4">
          <div className="grid grid-cols-2 rounded-md border bg-card @2xl/main:grid-cols-4 @2xl/main:divide-x">
            <Tile
              label={t("apiKeys.tile.active")}
              value={`${summary.active} / ${all.length}`}
              hint={t("apiKeys.tile.activeHint")}
            />
            <Tile
              label={t("apiKeys.tile.requests")}
              value={summary.requests.toLocaleString(lang)}
              hint={
                summary.requests > 0
                  ? t("apiKeys.failRate", {
                      rate: percent(summary.failed, summary.requests),
                    })
                  : t("apiKeys.idle")
              }
              warn={
                summary.requests > 0 && summary.failed / summary.requests > 0.05
              }
            />
            <Tile
              label={t("apiKeys.tile.cost")}
              value={usd(summary.cost, lang)}
              hint={t("apiKeys.tile.costHint")}
            />
            <Tile
              label={t("apiKeys.tile.blocked")}
              value={String(summary.blocked)}
              hint={t(
                summary.blocked > 0
                  ? "apiKeys.tile.blockedHint"
                  : "apiKeys.tile.blockedNone"
              )}
              warn={summary.blocked > 0}
              onClick={
                summary.blocked > 0
                  ? () =>
                      setFilters({
                        ...NO_FILTERS,
                        status: new Set<string>(BLOCKED),
                      })
                  : undefined
              }
            />
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <div className="relative w-full sm:w-64">
              <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
              <Input
                className="h-8 pl-8"
                placeholder={t("apiKeys.searchPlaceholder")}
                aria-label={t("common.search")}
                value={filters.q}
                onChange={(e) => setFilters({ ...filters, q: e.target.value })}
              />
            </div>
            <FacetFilter
              title={t("apiKeys.filter.status")}
              options={statuses}
              selected={filters.status}
              onChange={(v) => setFilters({ ...filters, status: v })}
            />
            {(severalAccounts || filters.account.size > 0) && (
              <SearchFilter
                title={t("apiKeys.filter.account")}
                query={(name) => apiKeyHoldersQuery("accounts", name)}
                toHit={(h) => h}
                selected={filters.account}
                onChange={(v) => setFilters({ ...filters, account: v })}
                nameOf={(id) => userById.get(Number(id))?.name}
                icon={(a) => <AccountKindIcon kind={a.kind ?? ""} />}
              />
            )}
            <SearchFilter
              title={t("apiKeys.filter.group")}
              query={(name) => apiKeyHoldersQuery("groups", name)}
              toHit={(h) => h}
              selected={filters.group}
              onChange={(v) => setFilters({ ...filters, group: v })}
              nameOf={(id) => groupById.get(Number(id))?.name}
              icon={(g) => <GroupTile id={g.id} name={g.name} size="sm" />}
            />
            {filtered && (
              <Button variant="ghost" onClick={() => setFilters(NO_FILTERS)}>
                <X data-icon="inline-start" />
                {t("upstreams.filter.clearAll")}
              </Button>
            )}
            <span className="ml-auto text-sm text-muted-foreground tabular-nums">
              {t("apiKeys.count", { shown: shown.length, total: all.length })}
            </span>
          </div>
          {canWrite && chosen.length > 0 && (
            <BulkBar
              apiKeys={chosen}
              groups={groups.data ?? []}
              users={userById}
              onDone={() => setPicked(new Set())}
            />
          )}
          <div className="rounded-md border bg-card" {...page.frame}>
            <Table>
              <TableHeader>
                <TableRow>
                  {canWrite && (
                    <TableHead className="w-0 pr-0">
                      <Checkbox
                        aria-label={t("apiKeys.bulk.pickAll")}
                        checked={
                          allPicked
                            ? true
                            : chosen.length > 0
                              ? "indeterminate"
                              : false
                        }
                        onCheckedChange={(v) =>
                          setPicked(
                            v === true
                              ? new Set(shown.map((tk) => tk.id))
                              : new Set()
                          )
                        }
                      />
                    </TableHead>
                  )}
                  <TableHead>{t("apiKeys.col.apiKey")}</TableHead>
                  <TableHead className={showFrom("sm")}>
                    {t("apiKeys.col.status")}
                  </TableHead>
                  <TableHead className={showFrom("md")}>
                    {t("apiKeys.col.access")}
                  </TableHead>
                  <TableHead className={showFrom("lg")}>
                    {t("apiKeys.col.owner")}
                  </TableHead>
                  <TableHead className={showFrom("2xl")}>
                    {t("apiKeys.col.limits")}
                  </TableHead>
                  <TableHead className={showFrom("lg")}>
                    {t("apiKeys.col.usage")}
                  </TableHead>
                  <TableHead className={showFrom("xl")}>
                    {t("apiKeys.col.lastUsed")}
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
                      colSpan={10}
                      className="h-24 text-center text-muted-foreground"
                    >
                      {t("apiKeys.noMatch")}
                    </TableCell>
                  </TableRow>
                ) : (
                  page.rows.map((tk) => (
                    <ApiKeyRow
                      key={tk.id}
                      apiKey={tk}
                      now={now}
                      groups={tk.groups
                        .map((id) => groupById.get(id))
                        .filter((g): g is Group => g !== undefined)}
                      allGroups={groups.data ?? []}
                      user={userById.get(tk.user_id)}
                      onOpen={open}
                      onEdit={edit}
                      onDelete={setDeleting}
                      picked={picked.has(tk.id)}
                      onPick={(on) => pick(tk.id, on)}
                    />
                  ))
                )}
              </TableBody>
            </Table>
          </div>
          <Pager pages={page} />
        </div>
      )}
      {creating && canWrite && (
        <CreateApiKeyDialog
          onOpenChange={onCreating}
          // The new API key heads the list: first page, nothing filtered out.
          onCreated={() => {
            setFilters(NO_FILTERS)
            page.setPage(0)
          }}
        />
      )}
      {editing && (
        <EditApiKeyDialog
          // The list refreshes: edit the current copy of the key.
          apiKey={all.find((tk) => tk.id === editing.id) ?? editing}
          onOpenChange={(o) => !o && setEditing(null)}
        />
      )}
      <DeleteApiKeyDialog apiKey={deleting} onClose={() => setDeleting(null)} />
    </div>
  )
}

/** One of the summary tiles above the list; a clickable one filters. */
function Tile({
  label,
  value,
  hint,
  warn,
  onClick,
}: {
  label: string
  value: string
  hint: string
  warn?: boolean
  onClick?: () => void
}) {
  const body = (
    <>
      <span className="text-xs text-muted-foreground">{label}</span>
      <span
        className={cn(
          "text-xl font-semibold tracking-tight tabular-nums",
          warn && "text-warning"
        )}
      >
        {value}
      </span>
      <span
        className={cn(
          "truncate text-xs text-muted-foreground",
          onClick &&
            "text-primary underline-offset-2 group-hover/tile:underline"
        )}
      >
        {hint}
      </span>
    </>
  )
  const cls = "flex min-w-0 flex-col gap-0.5 px-4 py-3 text-left"
  return onClick ? (
    <button
      type="button"
      onClick={onClick}
      className={cn(cls, "group/tile hover:bg-muted/50")}
    >
      {body}
    </button>
  ) : (
    <div className={cls}>{body}</div>
  )
}
