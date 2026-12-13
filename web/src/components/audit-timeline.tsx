/**
 * The audit log as a timeline: who did what to an object, with which
 * tool, from where and when, each update opening to the fields it
 * changed. Every detail page's history and the audit log share it; each
 * passes the labels of its object's fields.
 */

import { useMemo } from "react"
import {
  type InfiniteData,
  type UseInfiniteQueryOptions,
  useInfiniteQuery,
} from "@tanstack/react-query"
import {
  ChevronRight,
  Globe,
  KeyRound,
  Pencil,
  Plus,
  Power,
  PowerOff,
  Terminal,
  Trash2,
  CircleHelp,
} from "lucide-react"
import type { TFunction } from "i18next"
import { useTranslation } from "react-i18next"

import type { AuditChange, AuditEntryView } from "@/api/types"
import { Pager, usePages } from "@/components/pager"
import { QueryError } from "@/components/query-error"
import { Skeleton } from "@/components/ui/skeleton"
import { dateTime } from "@/lib/format"
import { cn } from "@/lib/utils"

/** The tool an entry came from, as the audit log names it. */
export type Source = "web" | "cli" | "api" | "unknown"

export const SOURCE_ICON: Record<Source, typeof Globe> = {
  web: Globe,
  cli: Terminal,
  api: KeyRound,
  unknown: CircleHelp,
}

const VERBS = ["create", "update", "enable", "disable", "delete"] as const
type Verb = (typeof VERBS)[number]
const verbOf = (action: string): Verb | undefined =>
  VERBS.find((v) => action.endsWith(`.${v}`))

/** Icons by the verb of an action (`upstream.create` → `create`). */
const ACTION_ICON: Record<Verb, typeof Plus> = {
  create: Plus,
  update: Pencil,
  enable: Power,
  disable: PowerOff,
  delete: Trash2,
}

/**
 * How a timeline names an object's fields and shows its values: label
 * translation keys by field, and a formatter for values that are ids or
 * lists (members, models) rather than plain text.
 */
export type FieldLabels = {
  labels: Record<string, string>
  format?: (field: string, value: unknown) => string | undefined
}

export const sourceOf = (s: string): Source =>
  s === "web" || s === "cli" || s === "api" ? s : "unknown"

/** A browser and OS from a User-Agent, or the string as it is. */
export function clientName(client: string | null): string | null {
  if (!client) return null
  const browser = /Edg\//.test(client)
    ? "Edge"
    : /Firefox\//.test(client)
      ? "Firefox"
      : /Chrome\//.test(client)
        ? "Chrome"
        : /Safari\//.test(client)
          ? "Safari"
          : null
  if (!browser) return client.length > 48 ? `${client.slice(0, 48)}…` : client
  const os = /Windows/.test(client)
    ? "Windows"
    : /Mac OS X|Macintosh/.test(client)
      ? "macOS"
      : /Android/.test(client)
        ? "Android"
        : /iPhone|iPad/.test(client)
          ? "iOS"
          : /Linux/.test(client)
            ? "Linux"
            : null
  return os ? `${browser} · ${os}` : browser
}

/** Absolute local time, to the second: 2026-11-27 15:54:02. */
export const stamp = (ms: number) => dateTime(ms)

/** "Web console (Chrome · macOS)", "Command line (alice@build-01)", ... */
export function who(t: TFunction, e: AuditEntryView) {
  const source = t(`upstreams.history.source.${sourceOf(e.source)}`)
  const client = clientName(e.client)
  return client ? t("upstreams.history.withClient", { source, client }) : source
}

/** A timeline of audit entries from `query`, newest first. */
export function AuditHistory({
  query: history,
  fields,
}: {
  query: {
    data?: AuditEntryView[]
    error: Error | null
    refetch: () => unknown
  }
  fields: FieldLabels
}) {
  const { t } = useTranslation()
  if (history.error)
    return <QueryError error={history.error} retry={history.refetch} />
  if (!history.data)
    return (
      <div className="flex flex-col gap-2">
        <Skeleton className="h-12 w-full" />
        <Skeleton className="h-12 w-full" />
      </div>
    )
  const data = history.data
  if (data.length === 0)
    return (
      <p className="text-sm text-muted-foreground">
        {t("upstreams.history.empty")}
      </p>
    )
  return (
    <ol className="@container flex flex-col">
      {data.map((e, i) => (
        <HistoryItem
          key={e.id}
          entry={e}
          fields={fields}
          last={i === data.length - 1}
        />
      ))}
    </ol>
  )
}

/**
 * An object's history read a page at a time from the audit log (`query`,
 * e.g. `groupHistoryQuery`), with the pager under it: for a history tab,
 * where the whole record may be long.
 */
export function PagedAuditHistory({
  query,
  fields,
  pageKey,
}: {
  query: UseInfiniteQueryOptions<
    AuditEntryView[],
    Error,
    InfiniteData<AuditEntryView[]>,
    readonly unknown[],
    number | undefined
  >
  fields: FieldLabels
  /** Remembers the page size: one per kind of object. */
  pageKey: string
}) {
  const history = useInfiniteQuery(query)
  const rows = useMemo(() => history.data?.pages.flat() ?? [], [history.data])
  const page = usePages(rows, pageKey, {
    more: history.hasNextPage,
    loading: history.isFetchingNextPage,
    load: history.fetchNextPage,
  })
  return (
    <div className="flex flex-col gap-4">
      <div {...page.frame}>
        <AuditHistory
          query={{
            data: history.data ? page.rows : undefined,
            error: history.error,
            refetch: history.refetch,
          }}
          fields={fields}
        />
      </div>
      <Pager pages={page} />
    </div>
  )
}

function HistoryItem({
  entry,
  fields,
  last,
}: {
  entry: AuditEntryView
  fields: FieldLabels
  last: boolean
}) {
  const { t } = useTranslation()
  const action = verbOf(entry.action)
  const Icon = ACTION_ICON[action ?? "update"]
  const SourceIcon = SOURCE_ICON[sourceOf(entry.source)]
  const source = t(`upstreams.history.source.${sourceOf(entry.source)}`)
  const actor = entry.member?.username
  const timestamp = stamp(entry.created_at)
  const count = entry.changes.length
  const credential = entry.actor_detail
    ? entry.actor === "access_token"
      ? t("audit.viaToken", { name: entry.actor_detail })
      : t("upstreams.history.login", { id: entry.actor_detail })
    : null

  return (
    <li className="relative">
      {!last && (
        <span
          aria-hidden="true"
          className="absolute top-10 -bottom-3 left-[13.5px] w-px bg-border"
        />
      )}
      <details className="group">
        <summary className="relative grid min-h-13 cursor-pointer list-none grid-cols-[minmax(0,1fr)_auto_auto] items-center gap-2 rounded-md py-3 pr-1 text-left hover:bg-muted/50 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring @xl:grid-cols-[minmax(0,3fr)_minmax(0,4fr)_auto_auto] @xl:gap-5 @xl:pr-3 [&::-webkit-details-marker]:hidden">
          <span className="flex min-w-0 items-center gap-2 @xl:gap-3">
            <span className="flex size-7 shrink-0 items-center justify-center rounded-full border bg-card text-muted-foreground">
              <Icon aria-hidden="true" className="size-3.5" />
            </span>
            <span className="truncate text-sm font-medium">
              {action ? t(`upstreams.history.action.${action}`) : entry.action}
            </span>
            {count > 0 && (
              <span className="hidden shrink-0 text-xs whitespace-nowrap text-muted-foreground @xl:inline">
                {t("upstreams.history.fieldCount", { count })}
              </span>
            )}
          </span>
          <span className="hidden min-w-0 items-center gap-2 text-sm @xl:flex">
            <SourceIcon
              aria-hidden="true"
              className="size-3.5 shrink-0 text-muted-foreground"
            />
            {actor && (
              <span className="truncate" title={actor}>
                {actor}
              </span>
            )}
            <span className="truncate text-muted-foreground" title={source}>
              {source}
            </span>
          </span>
          <time
            dateTime={new Date(entry.created_at).toISOString()}
            className="text-right text-xs whitespace-nowrap text-muted-foreground tabular-nums"
          >
            {timestamp}
          </time>
          <ChevronRight
            aria-hidden="true"
            className="size-4 text-muted-foreground transition-transform group-open:rotate-90 motion-reduce:transition-none"
          />
        </summary>
        <div className="mr-1 ml-9 min-w-0 pb-3 @xl:mr-3 @xl:ml-10">
          <div className="flex flex-wrap gap-x-3 gap-y-1 pb-1 text-xs wrap-anywhere text-muted-foreground">
            {actor && <span className="@xl:hidden">{actor}</span>}
            <span>{who(t, entry)}</span>
            {entry.ip && <span className="font-mono">{entry.ip}</span>}
            {credential && <span>{credential}</span>}
          </div>
          {count > 0 && <ChangeList changes={entry.changes} fields={fields} />}
        </div>
      </details>
    </li>
  )
}

/** An upstream's fields; others appear as their API name. */
export function ChangeList({
  changes,
  fields,
}: {
  changes: AuditChange[]
  fields: FieldLabels
}) {
  const { t } = useTranslation()
  return (
    <dl className="mt-1 flex flex-col gap-1.5 rounded-md border bg-muted/30 p-3 text-xs">
      {changes.map((c) => (
        <div key={c.field} className="grid gap-1 sm:grid-cols-[9rem_1fr]">
          <dt className="text-muted-foreground">
            {fields.labels[c.field]
              ? t(fields.labels[c.field] as "upstreams.form.name")
              : c.field}
          </dt>
          <dd className="flex min-w-0 flex-wrap items-center gap-1.5 font-mono">
            <Value v={c.from} field={c.field} fields={fields} old />
            <span className="text-muted-foreground">→</span>
            <Value v={c.to} field={c.field} fields={fields} />
          </dd>
        </div>
      ))}
    </dl>
  )
}

/** A field's value as text: lists by their names, empty as a dash. */
export function valueText(
  t: TFunction,
  v: unknown,
  field: string,
  fields: FieldLabels
): string {
  const custom = fields.format?.(field, v)
  if (custom !== undefined) return custom
  if (v === null || v === undefined || v === "") return "—"
  // An upstream's key, by its hint.
  if (field === "key" && typeof v === "object" && "hint" in v)
    return String((v as { hint: unknown }).hint)
  if (typeof v === "boolean")
    return v ? t("upstreams.history.on") : t("upstreams.history.off")
  if (Array.isArray(v))
    return v.length === 0
      ? "—"
      : v
          .map((x) => {
            if (field === "models" && x && typeof x === "object") {
              const m = x as { model: string; upstream_model?: string | null }
              return m.upstream_model
                ? `${m.model}=${m.upstream_model}`
                : m.model
            }
            // Entries from when an upstream held several keys.
            if (field === "keys" && x && typeof x === "object") {
              return (x as { hint: string }).hint
            }
            return typeof x === "object" ? JSON.stringify(x) : String(x)
          })
          .join(", ")
  if (typeof v === "object") return JSON.stringify(v)
  return String(v)
}

function Value({
  v,
  field,
  fields,
  old,
}: {
  v: unknown
  field: string
  fields: FieldLabels
  old?: boolean
}) {
  const { t } = useTranslation()
  return (
    <span
      className={cn(
        "min-w-0 rounded-sm px-1 break-all",
        old
          ? "text-muted-foreground line-through decoration-muted-foreground/50"
          : "bg-primary/10 text-foreground"
      )}
    >
      {valueText(t, v, field, fields)}
    </span>
  )
}
