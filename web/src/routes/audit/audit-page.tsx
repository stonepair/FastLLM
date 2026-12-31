import { useEffect, useMemo, useState } from "react"
import {
  keepPreviousData,
  useInfiniteQuery,
  useQuery,
} from "@tanstack/react-query"
import {
  CircleHelp,
  KeyRound,
  Pencil,
  Search,
  ShieldCheck,
  Terminal,
  X,
} from "lucide-react"
import { useTranslation } from "react-i18next"

import { type AuditFilters, auditFacetsQuery, auditQuery } from "@/api/logs"
import { infoQuery } from "@/api/session"
import type { AuditEntryView } from "@/api/types"
import { PageHeader } from "@/components/page-header"
import { TimeRangePicker } from "@/components/time-range-picker"
import { Pager, usePages } from "@/components/pager"
import { QueryError } from "@/components/query-error"
import { Button } from "@/components/ui/button"
import {
  ListState,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from "@/components/ui/empty"
import { Input } from "@/components/ui/input"
import {
  FilterButton,
  FilterPanel,
  FilterRoot,
  useFilterPanel,
} from "@/components/filter-panel"
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
} from "@/components/ui/sheet"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { bounds, sameRange, type TimeRange } from "@/lib/time-range"
import { cn } from "@/lib/utils"
import { MemberAvatar } from "@/components/member-avatar"
import { onlyBelow, showFrom } from "@/components/responsive"
import {
  ChangeList,
  SOURCE_ICON,
  type FieldLabels,
  clientName,
  sourceOf,
  stamp,
  valueText,
  who,
} from "@/components/audit-timeline"
import {
  TONE,
  type ObjectType,
  actionStyle,
  fieldLabel,
  TYPE_ICON,
  useAuditFields,
} from "./audit-fields"
import {
  DIMENSIONS,
  NONE,
  type Picked,
  useAuditSections,
} from "./audit-filters"
import { type Actor, ActorFilter } from "./actor-filter"

/** The audit log opens on the past week: changes are rarer than
 * requests. */
const AUDIT_DEFAULT: TimeRange = { kind: "relative", key: "1w" }

/**
 * `/audit`: every administrative change and sign-in, newest first, with
 * who made it, with which tool, from where, and what changed. The
 * platform's members see it; it is read-only.
 */
export function AuditPage() {
  const { t } = useTranslation()
  const [range, setRange] = useState<TimeRange>(AUDIT_DEFAULT)
  // "Now" for the range, captured when it is picked, so pages line up.
  const [now, setNow] = useState(() => Date.now())
  const info = useQuery(infoQuery)
  const [picked, setPicked] = useState<Picked>(NONE)
  const [actors, setActors] = useState<Actor[]>([])
  const [q, setQ] = useState("")
  const [search, setSearch] = useState("")
  const [open, setOpen] = useState<AuditEntryView | null>(null)

  const pickRange = (r: TimeRange) => {
    setRange(r)
    setNow(Date.now())
  }
  // Live keeps "now" moving, so new entries come in.
  useEffect(() => {
    if (range.kind !== "live") return
    const id = window.setInterval(() => setNow(Date.now()), 5_000)
    return () => window.clearInterval(id)
  }, [range.kind])
  const { since, until } = bounds(range, now)
  const filters: AuditFilters = {
    since,
    until,
    type: picked.type,
    action: picked.action,
    source: picked.source,
    member: actors.map((a) => a.id),
    q: search || undefined,
  }
  const log = useInfiniteQuery({
    ...auditQuery(filters),
    placeholderData: keepPreviousData,
  })
  const facets = useQuery(
    auditFacetsQuery({ since, until, q: filters.q, member: filters.member })
  )
  const sections = useAuditSections(facets.data ?? [], picked, setPicked)
  const [filtersOpen, setFiltersOpen] = useFilterPanel("audit", "hidden")
  const rows = useMemo(() => log.data?.pages.flat() ?? [], [log.data])
  const page = usePages(rows, "log-audit-page", {
    more: log.hasNextPage,
    loading: log.isFetchingNextPage,
    load: log.fetchNextPage,
  })
  const chosen =
    DIMENSIONS.some((d) => picked[d].length > 0) || actors.length > 0
  const filtered = !sameRange(range, AUDIT_DEFAULT) || chosen || search !== ""

  const fieldsOf = useAuditFields()
  const actionLabel = (a: string) =>
    t(`audit.action.${a.replace(".", "_") as "upstream_create"}`, {
      defaultValue: a,
    })

  return (
    <div className="flex flex-col gap-6">
      <PageHeader title={t("nav.audit")} description={t("audit.description")} />
      <FilterRoot
        open={filtersOpen}
        onOpenChange={setFiltersOpen}
        className="flex flex-col gap-3"
      >
        <div className="flex flex-wrap items-center gap-2">
          <TimeRangePicker
            value={range}
            onChange={pickRange}
            now={now}
            retentionDays={info.data?.audit_retention_days}
            retentionNote={(days) => t("timeRange.auditRetention", { days })}
          />
          <form
            className="relative w-full sm:w-56"
            onSubmit={(e) => {
              e.preventDefault()
              setSearch(q.trim())
            }}
          >
            <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
            <Input
              className="h-8 pl-8"
              placeholder={t("audit.searchPlaceholder")}
              aria-label={t("common.search")}
              value={q}
              onChange={(e) => setQ(e.target.value)}
              onBlur={() => setSearch(q.trim())}
            />
          </form>
          <ActorFilter
            since={since}
            until={until}
            value={actors}
            onChange={setActors}
          />
          <FilterButton sections={sections} />
          <Button
            variant="ghost"
            disabled={!filtered}
            onClick={() => {
              pickRange(AUDIT_DEFAULT)
              setPicked(NONE)
              setActors([])
              setQ("")
              setSearch("")
            }}
          >
            <X data-icon="inline-start" />
            {t("upstreams.filter.clearAll")}
          </Button>
        </div>
        <FilterPanel sections={sections} pending={facets.isPending} />
      </FilterRoot>
      {log.error ? (
        <QueryError error={log.error} retry={log.refetch} />
      ) : rows.length === 0 ? (
        <ListState loading={log.isPending} aria-busy={log.isFetching}>
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <ShieldCheck />
            </EmptyMedia>
            <EmptyTitle>{t("audit.emptyTitle")}</EmptyTitle>
            <EmptyDescription>
              {t(filtered ? "logs.emptyFiltered" : "audit.emptyDescription")}
            </EmptyDescription>
          </EmptyHeader>
        </ListState>
      ) : (
        <div
          className="flex flex-col gap-3"
          inert={log.isPlaceholderData}
          aria-busy={log.isFetching}
        >
          <div className="overflow-clip rounded-panel border bg-card">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>{t("audit.col.actor")}</TableHead>
                  <TableHead>{t("audit.col.action")}</TableHead>
                  <TableHead className={showFrom("lg")}>
                    {t("audit.col.target")}
                  </TableHead>
                  <TableHead className={showFrom("xl")}>
                    {t("audit.col.changes")}
                  </TableHead>
                  <TableHead className={showFrom("2xl")}>
                    {t("audit.col.source")}
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {page.rows.map((e) => (
                  <AuditRow
                    key={e.id}
                    entry={e}
                    fields={fieldsOf(e.object_type)}
                    label={actionLabel}
                    onOpen={() => setOpen(e)}
                  />
                ))}
              </TableBody>
            </Table>
          </div>
          <Pager pages={page} />
        </div>
      )}
      <EntrySheet
        entry={open}
        onClose={() => setOpen(null)}
        label={actionLabel}
        fields={open ? fieldsOf(open.object_type) : NO_LABELS}
      />
    </div>
  )
}

const NO_LABELS: FieldLabels = { labels: {} }

/** A coloured tag for an action, with its icon. */
function ActionBadge({ action, label }: { action: string; label: string }) {
  const { tone, icon: Icon } = actionStyle(action)
  return (
    <span
      className={cn(
        "inline-flex h-6 items-center gap-1 rounded-md px-2 text-xs font-medium whitespace-nowrap ring-1 ring-inset",
        TONE[tone]
      )}
    >
      <Icon className="size-3.5" aria-hidden="true" />
      {label}
    </span>
  )
}

/**
 * Who did it: the member with an avatar, or the kind of credential.
 * Under the name, `time` when given (the list), else how they signed in
 * (the drawer, whose header has the time).
 */
function Actor({ entry: e, time }: { entry: AuditEntryView; time?: string }) {
  const { t } = useTranslation()
  const kind = t(`audit.actor.${e.actor as "admin_token"}`, {
    defaultValue: e.actor,
  })
  const name = e.member?.username
  return (
    <div className="flex min-w-0 items-center gap-2.5">
      {e.member ? (
        <MemberAvatar
          id={e.member.id}
          name={e.member.username}
          className="size-7 text-xs"
        />
      ) : (
        <span
          aria-hidden="true"
          className="flex size-7 shrink-0 items-center justify-center rounded-full bg-muted text-muted-foreground ring-1 ring-border ring-inset"
        >
          {e.actor === "cli" ? (
            <Terminal className="size-3.5" />
          ) : e.actor === "anonymous" ? (
            <CircleHelp className="size-3.5" />
          ) : (
            <KeyRound className="size-3.5" />
          )}
        </span>
      )}
      <div className="flex min-w-0 flex-col">
        <span className="truncate text-sm font-medium">{name ?? kind}</span>
        {time !== undefined ? (
          <span className="truncate font-mono text-xs text-muted-foreground tabular-nums">
            {time}
          </span>
        ) : (
          <span className="truncate text-xs text-muted-foreground">
            {e.actor === "access_token" && e.actor_detail
              ? t("audit.viaToken", { name: e.actor_detail })
              : name
                ? kind
                : null}
          </span>
        )}
      </div>
    </div>
  )
}

/** What was acted on: type icon, name and id. */
function Target({ entry: e }: { entry: AuditEntryView }) {
  const { t } = useTranslation()
  const Icon = TYPE_ICON[e.object_type as ObjectType] ?? Pencil
  const type = t(`audit.type.${e.object_type as ObjectType}`, {
    defaultValue: e.object_type,
  })
  return (
    <div className="flex min-w-0 items-center gap-2.5">
      <span
        aria-hidden="true"
        className="flex size-7 shrink-0 items-center justify-center rounded-md bg-muted text-muted-foreground"
      >
        <Icon className="size-3.5" />
      </span>
      <div className="flex min-w-0 flex-col">
        <span className="truncate text-sm font-medium">
          {e.object_name ?? (e.object_id !== null ? `#${e.object_id}` : type)}
        </span>
        <span className="truncate text-xs text-muted-foreground">
          {type}
          {e.object_id !== null && e.object_name && (
            <span className="ml-1.5 font-mono">#{e.object_id}</span>
          )}
        </span>
      </div>
    </div>
  )
}

/** The fields an update changed, as tags; the first few, then a count. */
function ChangeTags({
  entry: e,
  fields,
  max = 3,
}: {
  entry: AuditEntryView
  fields: FieldLabels
  max?: number
}) {
  const { t } = useTranslation()
  if (e.changes.length === 0)
    return <span className="text-muted-foreground">—</span>
  const shown = e.changes.slice(0, max)
  const rest = e.changes.length - shown.length
  return (
    <div className="flex flex-wrap items-center gap-1">
      {shown.map((c) => (
        <span
          key={c.field}
          title={`${valueText(t, c.from, c.field, fields)} → ${valueText(t, c.to, c.field, fields)}`}
          className="inline-flex h-5 max-w-40 items-center rounded-sm bg-muted px-1.5 text-xs text-foreground/80"
        >
          <span className="truncate">{fieldLabel(t, fields, c.field)}</span>
        </span>
      ))}
      {rest > 0 && (
        <span className="text-xs text-muted-foreground">
          {t("audit.moreFields", { count: rest })}
        </span>
      )}
    </div>
  )
}

/** Where it came from: tool, client and IP. */
function Origin({ entry: e }: { entry: AuditEntryView }) {
  const { t } = useTranslation()
  const source = sourceOf(e.source)
  const SourceIcon = SOURCE_ICON[source]
  const client = clientName(e.client)
  return (
    <div className="flex min-w-0 flex-col gap-0.5">
      <span className="inline-flex items-center gap-1.5 text-sm">
        <SourceIcon className="size-3.5 text-muted-foreground" />
        {t(`upstreams.history.source.${source}`)}
        {client && (
          <span className="truncate text-xs text-muted-foreground">
            {client}
          </span>
        )}
      </span>
      {e.ip && (
        <span className="font-mono text-xs text-muted-foreground">{e.ip}</span>
      )}
    </div>
  )
}

function AuditRow({
  entry: e,
  fields,
  label,
  onOpen,
}: {
  entry: AuditEntryView
  fields: FieldLabels
  label: (action: string) => string
  onOpen: () => void
}) {
  return (
    <TableRow className="cursor-pointer" onClick={onOpen}>
      <TableCell className="max-w-56">
        <Actor entry={e} time={stamp(e.created_at)} />
      </TableCell>
      <TableCell>
        <div className="flex flex-col items-start gap-1">
          <ActionBadge action={e.action} label={label(e.action)} />
          <span
            className={cn(
              "max-w-48 truncate text-xs text-muted-foreground",
              onlyBelow("lg")
            )}
          >
            {e.object_name ?? (e.object_id !== null && `#${e.object_id}`)}
          </span>
        </div>
      </TableCell>
      <TableCell className={cn("max-w-56", showFrom("lg"))}>
        <Target entry={e} />
      </TableCell>
      <TableCell className={cn("max-w-72", showFrom("xl"))}>
        <ChangeTags entry={e} fields={fields} />
      </TableCell>
      <TableCell className={cn("max-w-64", showFrom("2xl"))}>
        <Origin entry={e} />
      </TableCell>
    </TableRow>
  )
}

/** One entry in full: who, how, from where, and the object before and after. */
function EntrySheet({
  entry: e,
  onClose,
  label,
  fields,
}: {
  entry: AuditEntryView | null
  onClose: () => void
  label: (action: string) => string
  fields: FieldLabels
}) {
  const { t } = useTranslation()
  return (
    <Sheet open={e !== null} onOpenChange={(o) => !o && onClose()}>
      <SheetContent className="data-[side=right]:sm:max-w-xl">
        {e && (
          <>
            <SheetHeader className="gap-2">
              <div>
                <ActionBadge action={e.action} label={label(e.action)} />
              </div>
              <SheetTitle className="text-lg">
                {e.object_name ??
                  t(`audit.type.${e.object_type as ObjectType}`, {
                    defaultValue: e.object_type,
                  })}
              </SheetTitle>
              <SheetDescription className="font-mono tabular-nums">
                {stamp(e.created_at)}
              </SheetDescription>
            </SheetHeader>
            <div className="flex min-h-0 flex-1 [scrollbar-width:thin] flex-col gap-5 overflow-y-auto px-5 pb-6">
              <dl className="grid grid-cols-[7rem_1fr] items-center gap-x-4 gap-y-3 rounded-md border bg-card p-3 text-sm">
                <dt className="text-muted-foreground">
                  {t("audit.col.actor")}
                </dt>
                <dd className="min-w-0">
                  <Actor entry={e} />
                </dd>
                <dt className="text-muted-foreground">{t("audit.object")}</dt>
                <dd className="min-w-0">
                  <Target entry={e} />
                </dd>
                <dt className="text-muted-foreground">{t("audit.source")}</dt>
                <dd>{who(t, e)}</dd>
                {e.ip && (
                  <>
                    <dt className="text-muted-foreground">{t("audit.ip")}</dt>
                    <dd className="font-mono">{e.ip}</dd>
                  </>
                )}
                {e.actor === "session" && e.actor_detail && (
                  <>
                    <dt className="text-muted-foreground">
                      {t("audit.session")}
                    </dt>
                    <dd
                      className="font-mono text-xs"
                      title={t("upstreams.history.loginHint")}
                    >
                      {e.actor_detail}
                    </dd>
                  </>
                )}
                {e.client && clientName(e.client) !== e.client && (
                  <>
                    <dt className="text-muted-foreground">
                      {t("audit.client")}
                    </dt>
                    <dd className="font-mono text-xs break-all">{e.client}</dd>
                  </>
                )}
              </dl>
              {e.changes.length > 0 && (
                <section className="flex flex-col gap-2">
                  <h3 className="text-sm font-medium">
                    {t("audit.changeCount", { count: e.changes.length })}
                  </h3>
                  <ChangeList changes={e.changes} fields={fields} />
                </section>
              )}
              {(e.before !== null || e.after !== null) && (
                <section className="flex flex-col gap-2">
                  <h3 className="text-sm font-medium">{t("audit.snapshot")}</h3>
                  <pre className="max-h-96 overflow-auto rounded-md border bg-muted/30 p-3 font-mono text-xs">
                    {JSON.stringify(e.after ?? e.before, null, 2)}
                  </pre>
                  <p className="text-xs text-muted-foreground">
                    {t(
                      e.after !== null
                        ? "audit.snapshotAfter"
                        : "audit.snapshotBefore"
                    )}
                  </p>
                </section>
              )}
            </div>
          </>
        )}
      </SheetContent>
    </Sheet>
  )
}
