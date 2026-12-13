import { useMemo, useState } from "react"
import {
  ArrowRight,
  Check,
  ChevronRight,
  CircleCheck,
  CircleDashedCheck,
  CircleSlash,
  CircleX,
} from "lucide-react"
import type { TFunction } from "i18next"
import { Link } from "@tanstack/react-router"
import { useTranslation } from "react-i18next"

import type { Upstream } from "@/api/types"
import { useCanWrite } from "@/app/can"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Input } from "@/components/ui/input"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { HelpList, TitleHelp } from "@/components/title-help"
import { CopyText } from "@/components/copy-text"
import { VendorIcon } from "@/components/vendor-icon"
import { vendorOfModel } from "@/lib/vendors"
import { relativeTime } from "@/lib/format"
import { cn } from "@/lib/utils"
import { type Health, healthOf } from "./health"
import {
  DeleteModelButton,
  KeepButton,
  NewListedModels,
  ListingCheck,
} from "./listing-sync"
import {
  TestBar,
  TestButton,
  TestOutcome,
  TestStatus,
  useModelTests,
} from "./model-tests"

/** Whether a model on an upstream can be served, and why. */
export type ModelState =
  /** The upstream serves and the newest request for it succeeded. */
  | "ok"
  /** The upstream serves; no request for it in the last 24 hours. */
  | "untried"
  /** The newest request for it failed. */
  | "failing"
  /** The upstream's key does not serve it. */
  | "noKey"
  /** The upstream's listing no longer has it: requests skip the upstream. */
  | "delisted"
  /** The upstream does not serve at all (disabled, no usable key, ...). */
  | "down"

export type ModelRow = {
  model: string
  /** Release date, as far as the bundled catalog knows. */
  released: string | null
  sentAs: string | null
  state: ModelState
  requests: number
  failed: number
  lastAt: number | null
  lastStatus: number | null
}

/** Newer release dates first; an unknown date after every known one. */
export function newestFirst(a: string | null, b: string | null): number {
  return (b ?? "").localeCompare(a ?? "")
}

/** An upstream's models with their state: unavailable first, then the
 * newest releases first within each state. */
export function modelRows(c: Upstream, health: Health): ModelRow[] {
  const serving = health === "healthy"
  const seen = new Map(c.model_health.map((m) => [m.model, m]))
  const rank: Record<ModelState, number> = {
    down: 0,
    delisted: 1,
    noKey: 2,
    failing: 3,
    ok: 4,
    untried: 5,
  }
  const lacking = new Set(c.runtime.missing_models.map((m) => m.model))
  const delisted = new Set(c.listing.delisted)
  return c.models
    .map((m) => {
      const h = seen.get(m.model)
      const state: ModelState = !serving
        ? "down"
        : delisted.has(m.model)
          ? "delisted"
          : lacking.has(m.model)
            ? "noKey"
            : !h
              ? "untried"
              : h.last_ok
                ? "ok"
                : "failing"
      return {
        model: m.model,
        released: c.released[m.model] ?? null,
        sentAs: m.upstream_model ?? null,
        state,
        requests: h?.requests ?? 0,
        failed: h?.failed ?? 0,
        lastAt: h?.last_at ?? null,
        lastStatus: h?.last_status ?? null,
      }
    })
    .sort(
      (a, b) =>
        rank[a.state] - rank[b.state] ||
        newestFirst(a.released, b.released) ||
        a.model.localeCompare(b.model)
    )
}

export const usable = (s: ModelState) => s === "ok" || s === "untried"

/**
 * The cell: how many models can be served and how many cannot. Opens
 * the full list.
 */
export function ModelsCell({
  upstream,
  health,
  now,
}: {
  upstream: Upstream
  health: Health
  now: number
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const rows = useMemo(() => modelRows(upstream, health), [upstream, health])
  const ok = rows.filter((r) => usable(r.state)).length
  // What the last upstream check left for an admin to answer.
  const pending =
    upstream.listing.delisted.length + upstream.listing.new_models.length
  return (
    <>
      <button
        type="button"
        className={cn(
          // One width for every count, so a column of them lines up.
          "inline-flex h-6 min-w-14 shrink-0 items-center justify-center gap-1 rounded-full border px-2 text-xs font-medium tabular-nums transition-colors hover:bg-muted",
          ok > 0
            ? "border-0 tone-success ring-1 ring-inset"
            : "text-muted-foreground"
        )}
        aria-label={t("upstreams.models.open", {
          ok,
          total: rows.length,
          name: upstream.name,
        })}
        title={
          pending > 0
            ? t("upstreams.listing.changed", {
                added: upstream.listing.new_models.length,
                gone: upstream.listing.delisted.length,
              })
            : undefined
        }
        onClick={(e) => {
          e.stopPropagation()
          setOpen(true)
        }}
      >
        <Check className="size-3.5" strokeWidth={2.5} />
        {ok}
        {pending > 0 && (
          <span
            aria-hidden="true"
            className="size-1.5 rounded-full bg-warning"
          />
        )}
        <ChevronRight className="size-3 opacity-60" />
      </button>
      {open && (
        <ModelsDialog upstream={upstream} now={now} onOpenChange={setOpen} />
      )}
    </>
  )
}

/** How each model state is drawn. */
export const MODEL_ICON: Record<
  ModelState,
  { icon: typeof CircleCheck; tone: string }
> = {
  ok: { icon: CircleCheck, tone: "text-success" },
  // Usable by default, but no request has shown it: a dashed check.
  untried: { icon: CircleDashedCheck, tone: "text-success" },
  failing: { icon: CircleX, tone: "text-destructive" },
  noKey: { icon: CircleX, tone: "text-destructive" },
  delisted: { icon: CircleSlash, tone: "text-warning" },
  down: { icon: CircleX, tone: "text-muted-foreground" },
}

/**
 * An upstream's models: their state, testing each with a real request,
 * checking the upstream's listing and acting on it, removing a model.
 * The one dialog for all of that, opened from the list's model count and
 * from the detail page's "Test models". The edit page tests in its
 * "Fetch from upstream" checklist instead. Nothing is tested on
 * opening. `upstream` is kept current by the caller (the upstreams query),
 * so a test, a check or a removal shows at once.
 */
export function ModelsDialog({
  upstream,
  now,
  onOpenChange,
  pageLink = false,
}: {
  upstream: Upstream
  now: number
  onOpenChange: (open: boolean) => void
  /** Offers the upstream's page, for a dialog opened from elsewhere. */
  pageLink?: boolean
}) {
  const { t } = useTranslation()
  const health = healthOf(upstream, now)
  const rows = useMemo(() => modelRows(upstream, health), [upstream, health])
  const [q, setQ] = useState("")
  // The order when the dialog opened. A test refreshes the upstream, and
  // re-sorting by state then would move the row just tested.
  const [opened] = useState(() => rows.map((r) => r.model))
  const stable = useMemo(() => {
    const at = new Map(opened.map((m, i) => [m, i]))
    const last = opened.length
    return [...rows].sort(
      (a, b) => (at.get(a.model) ?? last) - (at.get(b.model) ?? last)
    )
  }, [rows, opened])
  const shown = useMemo(() => {
    const f = q.trim().toLowerCase()
    return f
      ? stable.filter(
          (r) =>
            r.model.toLowerCase().includes(f) ||
            r.sentAs?.toLowerCase().includes(f)
        )
      : stable
  }, [stable, q])
  const ok = rows.filter((r) => usable(r.state)).length
  // Admins who may change upstreams can test each model from here.
  const canTest = useCanWrite("upstreams") && upstream.key !== null
  // Changes the upstream's models directly.
  const canManage = canTest
  const tests = useModelTests(upstream)

  return (
    <Dialog
      open
      onOpenChange={(o) => {
        if (!o) tests.stop()
        onOpenChange(o)
      }}
    >
      <DialogContent
        className="sm:max-w-xl"
        onClick={(e) => e.stopPropagation()}
        // Focus would land on the "?" and open its tooltip.
        onOpenAutoFocus={(e) => e.preventDefault()}
      >
        <DialogHeader>
          <DialogTitle className="flex items-center gap-1.5">
            {t("upstreams.models.title", { name: upstream.name })}
            <TitleHelp label={t("upstreamDetail.modelsRule")}>
              <HelpList
                items={[
                  t("upstreams.models.rule"),
                  t("upstreams.models.untried"),
                  t("upstreams.models.delistedRule"),
                  ...(canTest ? [t("upstreams.models.testHint")] : []),
                ]}
              />
            </TitleHelp>
          </DialogTitle>
          <DialogDescription>
            {t("upstreams.models.summary", {
              ok,
              bad: rows.length - ok,
            })}
            {pageLink && (
              <>
                {" · "}
                <Link
                  to="/upstreams/$id"
                  params={{ id: upstream.sid }}
                  className="underline-offset-2 hover:text-foreground hover:underline"
                >
                  {t("upstreams.models.openPage")}
                </Link>
              </>
            )}
          </DialogDescription>
        </DialogHeader>
        {canTest && (
          <div className="flex flex-wrap items-center justify-between gap-2">
            <TestBar tests={tests} />
            {canManage && <ListingCheck upstream={upstream} now={now} />}
          </div>
        )}
        {rows.length > 8 && (
          <Input
            value={q}
            placeholder={t("upstreams.form.fetchFilter")}
            onChange={(e) => setQ(e.target.value)}
          />
        )}
        {/* One scroll area for the new upstream models and the upstream's
            own, so there is never a scrollbar inside a scrollbar. */}
        <div className="-mx-1 max-h-[60vh] overflow-y-auto px-1">
          {canManage && <NewListedModels upstream={upstream} />}
          <ul className="divide-y">
            {shown.map((r) => {
              const test = tests.row(r.model)
              return (
                <li
                  key={r.model}
                  className="group flex items-center gap-2.5 px-1 py-2"
                >
                  <VendorIcon
                    name={r.model}
                    vendor={vendorOfModel(r.model)}
                    size="sm"
                  />
                  <div className="flex min-w-0 flex-1 flex-col">
                    <span className="flex min-w-0 items-center gap-1.5 font-mono text-sm">
                      <span className="truncate">{r.model}</span>
                      <CopyText text={r.model} label={t("common.copyModel")} />
                      {r.sentAs && (
                        <>
                          <ArrowRight className="size-3 shrink-0 text-muted-foreground" />
                          <span className="truncate text-muted-foreground">
                            {r.sentAs}
                          </span>
                        </>
                      )}
                    </span>
                    {/* Only a failed test says why under the name; the
                      rest is on the status icon's hover. */}
                    {test.state === "error" ||
                    (test.state === "done" && !test.result.ok) ? (
                      <TestOutcome row={test} />
                    ) : null}
                  </div>
                  {test.state === "idle" ? (
                    <ModelStatus row={r} now={now} />
                  ) : (
                    <TestStatus row={test} />
                  )}
                  {canManage && r.state === "delisted" && (
                    <KeepButton upstream={upstream} model={r.model} />
                  )}
                  {canTest && <TestButton tests={tests} model={r.model} />}
                  {canManage && (
                    <DeleteModelButton upstream={upstream} model={r.model} />
                  )}
                </li>
              )
            })}
          </ul>
        </div>
      </DialogContent>
    </Dialog>
  )
}

/** What a model's state means: why it is down, or its last request. */
export function modelStateText(
  r: ModelRow,
  now: number,
  lang: string,
  t: TFunction
): string {
  switch (r.state) {
    case "down":
      return t("upstreams.models.down")
    case "noKey":
      return t("upstreams.models.noKey")
    case "delisted":
      return t("upstreams.models.delisted")
    case "untried":
      return t("upstreams.models.untried")
    default:
      return t(
        r.state === "ok"
          ? "upstreams.models.lastOk"
          : "upstreams.models.lastFailed",
        {
          when: relativeTime(r.lastAt ?? now, lang, now),
          status: r.lastStatus ?? "-",
        }
      )
  }
}

/** A model's state and the details on hover. */
export function ModelStatus({ row: r, now }: { row: ModelRow; now: number }) {
  const { t, i18n } = useTranslation()
  const { icon: Icon, tone } = MODEL_ICON[r.state]
  const text = modelStateText(r, now, i18n.language, t)
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <span
          className="inline-flex size-6 shrink-0 items-center justify-center rounded focus-visible:ring-2 focus-visible:ring-ring"
          role="img"
          aria-label={text}
          tabIndex={0}
        >
          <Icon aria-hidden="true" className={cn("size-4 shrink-0", tone)} />
        </span>
      </TooltipTrigger>
      <TooltipContent className="max-w-72">
        {text}
        {r.requests > 0 && (
          <span className="block opacity-70">
            {t("upstreams.models.counts", {
              requests: r.requests,
              failed: r.failed,
            })}
          </span>
        )}
      </TooltipContent>
    </Tooltip>
  )
}
