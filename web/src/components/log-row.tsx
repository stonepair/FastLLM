/**
 * One request as the request log shows it: model, status, who sent it,
 * the upstream, tokens, cost and timing. The log page and every detail
 * page's "Recent requests" draw their rows with it.
 */

import { useState } from "react"
import { Check, Copy, Route } from "lucide-react"
import type { TFunction } from "i18next"
import { useTranslation } from "react-i18next"

import type { RequestLog } from "@/api/types"
import { RoutingTimeline } from "@/components/routing-timeline"
import { ClientAgent } from "@/components/client-agent"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog"
import {
  Popover,
  PopoverContent,
  PopoverDescription,
  PopoverTitle,
  PopoverTrigger,
} from "@/components/ui/popover"
import { Button } from "@/components/ui/button"
import { TableCell, TableRow } from "@/components/ui/table"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { exactCny, duration, usd } from "@/lib/format"
import { cn } from "@/lib/utils"
import { vendorOfModel } from "@/lib/vendors"
import { VendorIcon } from "@/components/vendor-icon"
import { showFrom } from "@/components/responsive"

export function LogRow({
  log: r,
  lang,
  who,
  keyName,
  tier,
  upstream,
  host,
}: {
  log: RequestLog
  lang: string
  who?: string
  /** The API key the request came with, under the user. */
  keyName?: string
  /** The serving upstream's priority tier for this model: 0 is the main. */
  tier?: number
  upstream?: string
  /** The serving upstream's host, from its current base URL. */
  host?: string
}) {
  const { t } = useTranslation()
  // 5xx, or an upstream that broke off mid-answer, is the server side's
  // fault: red. 4xx is the request's, and a client that left early cut a
  // good answer short: amber.
  const rate = tps(r)
  const approvalCall = r.client_agent === "claudeApproval"
  const tone =
    r.status >= 500
      ? "error"
      : r.status >= 400 || r.outcome === "client_gone"
        ? "warn"
        : r.outcome !== "complete"
          ? "error"
          : "ok"
  return (
    <TableRow>
      <TableCell className={cn("pr-0", showFrom("md"))}>
        <VendorIcon name={r.model} vendor={vendorOfModel(r.model)} />
      </TableCell>
      <TableCell>
        <span className="font-mono text-sm">{r.model}</span>
        <span className="block text-xs whitespace-nowrap text-muted-foreground tabular-nums">
          {dateTime(r.created_at)}
        </span>
      </TableCell>
      <TableCell>
        <span className="flex flex-wrap items-center gap-1.5">
          <Popover>
            <PopoverTrigger asChild>
              <button
                type="button"
                aria-label={t("logs.statusDetails", { status: r.status })}
                className={cn(
                  TAG,
                  "cursor-pointer tabular-nums hover:brightness-95 focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none",
                  tone === "error" && "tone-danger",
                  tone === "warn" && "tone-warning",
                  tone === "ok" && "tone-neutral"
                )}
              >
                {r.status}
              </button>
            </PopoverTrigger>
            <PopoverContent align="start" className="w-auto max-w-72 gap-1">
              <PopoverTitle
                className={cn(
                  "text-sm",
                  tone === "error" && "text-destructive",
                  tone === "warn" && "text-warning"
                )}
              >
                {r.status} · {statusText(r, t)}
              </PopoverTitle>
              <PopoverDescription className="text-xs">
                {t(`logs.outcome.${r.outcome as "complete"}`)}
              </PopoverDescription>
              {r.upstream_cost !== undefined &&
                r.upstream_cost_ratio_ppm !== undefined && (
                  <div className="text-xs text-muted-foreground tabular-nums">
                    {t("logs.upstreamCost", {
                      cost: usd(r.upstream_cost, lang),
                      ratio: (
                        r.upstream_cost_ratio_ppm / 1_000_000
                      ).toLocaleString(lang, { maximumFractionDigits: 6 }),
                    })}
                  </div>
                )}
              {r.request_id && <RequestIdLine id={r.request_id} />}
            </PopoverContent>
          </Popover>
          {r.route && (
            <Dialog>
              <DialogTrigger asChild>
                <Button
                  variant="ghost"
                  size="icon-xs"
                  aria-label={t("routing.details")}
                  title={t("routing.details")}
                >
                  <Route />
                </Button>
              </DialogTrigger>
              <DialogContent className="max-h-[85dvh] overflow-y-auto sm:max-w-xl">
                <DialogHeader>
                  <DialogTitle>{t("routing.details")}</DialogTitle>
                  <DialogDescription className="font-mono break-all">
                    {r.model}
                  </DialogDescription>
                </DialogHeader>
                <RoutingTimeline log={r} />
              </DialogContent>
            </Dialog>
          )}
          <span className={cn(TAG, r.stream ? "tone-info" : "tone-neutral")}>
            {t(r.stream ? "logs.mode.stream" : "logs.mode.sync")}
          </span>
          {r.web_searches > 0 && (
            <Tooltip>
              <TooltipTrigger asChild>
                <span className={cn(TAG, "tone-info")}>
                  {t("logs.webSearch", { count: r.web_searches })}
                </span>
              </TooltipTrigger>
              <TooltipContent>{t("logs.webSearchHint")}</TooltipContent>
            </Tooltip>
          )}
          {r.web_fetches + r.client_web_fetches > 0 && (
            <Tooltip>
              <TooltipTrigger asChild>
                <span className={cn(TAG, "tone-info")}>
                  {t("logs.webFetch", {
                    count: r.web_fetches + r.client_web_fetches,
                  })}
                </span>
              </TooltipTrigger>
              <TooltipContent>
                {t("logs.webFetchHint", {
                  server: r.web_fetches,
                  client: r.client_web_fetches,
                })}
              </TooltipContent>
            </Tooltip>
          )}
          {(r.approval || approvalCall) && (
            <ApprovalDetails log={r} lang={lang} approvalCall={approvalCall} />
          )}
          {r.origin !== "client" && (
            <Tooltip>
              <TooltipTrigger asChild>
                <span className={cn(TAG, "tone-warning")}>
                  {t(`logs.origin.${r.origin}`)}
                </span>
              </TooltipTrigger>
              <TooltipContent>
                {t(`logs.originHint.${r.origin}`)}
              </TooltipContent>
            </Tooltip>
          )}
        </span>
      </TableCell>
      <TableCell className={showFrom("lg")}>
        <ClientAgent
          client={r.client}
          system={approvalCall || r.origin !== "client"}
        />
      </TableCell>
      {who !== undefined && (
        <TableCell className={cn("text-sm", showFrom("lg"))}>
          {who}
          {keyName !== undefined && (
            <span className="block max-w-40 truncate text-xs text-muted-foreground">
              {keyName}
            </span>
          )}
        </TableCell>
      )}
      {upstream !== undefined && (
        <TableCell
          className={cn(
            "text-sm whitespace-nowrap text-muted-foreground",
            showFrom("xl")
          )}
        >
          {tier !== undefined && (
            <span
              className={cn(
                TAG,
                "mr-1.5 align-[1px]",
                tier === 0 ? "tone-success" : "tone-warning"
              )}
            >
              {tier === 0
                ? t("logs.tierMain")
                : t("logs.tierBackup", { n: tier })}
            </span>
          )}
          <span className={cn(r.upstream_id !== null && "text-foreground")}>
            {upstream}
          </span>
          {r.attempts > 1 && (
            <span className="ml-1.5 text-xs">
              {t("logs.attempts", { count: r.attempts })}
            </span>
          )}
          {host !== undefined && (
            <span className="block max-w-60 truncate text-xs" title={host}>
              {host}
            </span>
          )}
        </TableCell>
      )}
      <TableCell className={showFrom("md")}>
        <TokensCell log={r} lang={lang} />
      </TableCell>
      <TableCell className={cn("text-sm tabular-nums", showFrom("sm"))}>
        {r.cost === null ? (
          <span className="text-muted-foreground">—</span>
        ) : r.original_charge?.currency === "CNY" ? (
          <span title={usd(r.cost, lang)}>
            {exactCny(r.original_charge.amount_micros, lang)}
          </span>
        ) : (
          usd(r.cost, lang)
        )}
      </TableCell>
      <TableCell className="text-sm text-muted-foreground tabular-nums">
        {/* Total and TPS on top, first byte and gateway under them; each
            column left-aligned at a fixed width so rows line up. */}
        <span className="inline-grid grid-cols-[4.5rem_auto] justify-items-start gap-x-1.5 gap-y-0.5 whitespace-nowrap">
          <span className={SPEED_CLASS[speed(r.duration_ms, TOTAL_MS)]}>
            {duration(r.duration_ms)}
          </span>
          <span className="text-xs leading-5">
            {rate !== null && (
              <>
                {t("logs.tpsLabel")}
                <span className="ml-0.5">{t("logs.tps", { rate })}</span>
              </>
            )}
          </span>
          {(r.first_byte_ms !== null || r.overhead_us !== null) && (
            <>
              <span className="text-xs">
                {r.first_byte_ms !== null && (
                  <>
                    {t("logs.firstByteLabel")}
                    <span
                      className={cn(
                        "ml-0.5",
                        SPEED_CLASS[speed(r.first_byte_ms, FIRST_BYTE_MS)]
                      )}
                    >
                      {duration(r.first_byte_ms)}
                    </span>
                  </>
                )}
              </span>
              <span className="text-xs">
                {r.overhead_us !== null && (
                  <>
                    {t("logs.overheadLabel")}
                    <span className="ml-0.5">{micros(r.overhead_us)}</span>
                  </>
                )}
              </span>
            </>
          )}
        </span>
      </TableCell>
    </TableRow>
  )
}

/** The request id, with a button to copy it: what to quote when asking
 * an upstream about a request, or to find it here again. */
function ApprovalDetails({
  log,
  lang,
  approvalCall,
}: {
  log: RequestLog
  lang: string
  approvalCall: boolean
}) {
  const { t } = useTranslation()
  const summary = log.approval
  const model = summary?.model ?? (approvalCall ? log.model : null)
  const requestCharge =
    log.cost === null
      ? t("logs.approval.unknownCost")
      : log.original_charge?.currency === "CNY"
        ? exactCny(log.original_charge.amount_micros, lang)
        : usd(log.cost, lang)
  return (
    <Dialog>
      <Tooltip>
        <TooltipTrigger asChild>
          <DialogTrigger asChild>
            <button
              type="button"
              aria-label={t("logs.approval.details")}
              className={cn(
                TAG,
                "cursor-pointer tone-info hover:brightness-95 focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none"
              )}
            >
              {t("logs.approval.label")}
            </button>
          </DialogTrigger>
        </TooltipTrigger>
        <TooltipContent>{t("logs.approval.open")}</TooltipContent>
      </Tooltip>
      <DialogContent className="max-h-[calc(100dvh-2rem)] overflow-y-auto sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{t("logs.approval.details")}</DialogTitle>
          <DialogDescription>{t("claudeApproval.logLabel")}</DialogDescription>
        </DialogHeader>
        <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-2 text-sm">
          <dt className="text-muted-foreground">{t("claudeApproval.mode")}</dt>
          <dd>
            {t(
              model === null ? "claudeApproval.allow" : "claudeApproval.model"
            )}
          </dd>
          {model !== null && (
            <>
              <dt className="text-muted-foreground">
                {t("logs.approval.model")}
              </dt>
              <dd className="font-mono break-all">{model}</dd>
            </>
          )}
          {approvalCall && (
            <>
              <dt className="text-muted-foreground">{t("logs.col.status")}</dt>
              <dd>
                {log.status} · {statusText(log, t)}
              </dd>
              <dt className="text-muted-foreground">{t("logs.col.cost")}</dt>
              <dd>{requestCharge}</dd>
            </>
          )}
        </dl>
        {summary ? (
          <ul className="divide-y rounded-panel border">
            {summary.tools.map(({ name, verdict }, index) => (
              <li
                key={index}
                className="flex items-center justify-between gap-3 px-3 py-2"
              >
                <span className="min-w-0 font-mono break-all">
                  {name || t("logs.approval.tool")}
                </span>
                <span
                  className={cn(
                    TAG,
                    verdict === "allow"
                      ? "tone-success"
                      : verdict === "deny"
                        ? "tone-danger"
                        : "tone-warning"
                  )}
                >
                  {t(`logs.approval.verdict.${verdict}`)}
                </span>
              </li>
            ))}
          </ul>
        ) : (
          <p className="text-sm text-muted-foreground">
            {t("logs.approval.noVerdicts")}
          </p>
        )}
        {log.request_id && <RequestIdLine id={log.request_id} />}
      </DialogContent>
    </Dialog>
  )
}

function RequestIdLine({ id }: { id: string }) {
  const { t } = useTranslation()
  const [copied, setCopied] = useState(false)
  return (
    <div className="mt-1.5 flex items-center gap-1 border-t pt-1.5">
      <span className="text-xs text-muted-foreground">
        {t("logs.requestId")}
      </span>
      <code className="truncate font-mono text-xs" title={id}>
        {id}
      </code>
      <Button
        variant="ghost"
        size="icon-xs"
        aria-label={t("logs.copyRequestId")}
        onClick={() =>
          void navigator.clipboard.writeText(id).then(() => {
            setCopied(true)
            setTimeout(() => setCopied(false), 1500)
          })
        }
      >
        {copied ? <Check /> : <Copy />}
      </Button>
    </div>
  )
}

/**
 * Latency bands, after sub2api: first byte under 10 s and a whole
 * request under 60 s are fine, past 30 s and 180 s are slow.
 */
const FIRST_BYTE_MS = { warn: 10_000, slow: 30_000 }
const TOTAL_MS = { warn: 60_000, slow: 180_000 }
type Speed = "good" | "warn" | "slow"
const SPEED_CLASS: Record<Speed, string> = {
  good: "text-success",
  warn: "text-warning",
  slow: "text-destructive",
}
function speed(ms: number, band: { warn: number; slow: number }): Speed {
  return ms >= band.slow ? "slow" : ms >= band.warn ? "warn" : "good"
}

/**
 * Output tokens per second over the whole request, first-byte wait
 * included (as sub2api counts it); reasoning tokens are part of output.
 * None when nothing was generated.
 */
function tps(r: RequestLog): string | null {
  if (r.output_tokens <= 0 || r.duration_ms <= 0) return null
  return ((r.output_tokens * 1000) / r.duration_ms).toFixed(1)
}

/** The small tags in the status column: the code and the call mode. */
const TAG =
  "inline-flex h-5 shrink-0 items-center justify-center rounded-sm px-1.5 text-[11px]/4 font-medium whitespace-nowrap ring-1 ring-inset"

/** HTTP statuses with a plain-language name; others fall back by class. */
const STATUS_NAMES = [
  400, 401, 402, 403, 404, 408, 413, 422, 429, 500, 502, 503, 504, 529,
] as const

/**
 * What happened, in a few words: the outcome when the status alone would
 * mislead (a 200 cut short), else what the status code means.
 */
function statusText(r: RequestLog, t: TFunction): string {
  if (r.outcome === "client_gone") return t("logs.statusName.clientGone")
  if (r.status < 400)
    return r.outcome === "complete"
      ? t("logs.statusName.ok")
      : t("logs.statusName.brokeOff")
  const known = STATUS_NAMES.find((c) => c === r.status)
  if (known) return t(`logs.statusName.c${known}`)
  return t(r.status >= 500 ? "logs.statusName.5xx" : "logs.statusName.4xx")
}

/** What an HTTP status means, in a few words, for the status filter. */
export function statusName(status: number, t: TFunction): string {
  if (status < 400) return t("logs.statusName.ok")
  const known = STATUS_NAMES.find((c) => c === status)
  if (known) return t(`logs.statusName.c${known}`)
  return t(status >= 500 ? "logs.statusName.5xx" : "logs.statusName.4xx")
}

/** 2026-11-27 15:57:10, in local time. */
function dateTime(ms: number): string {
  const d = new Date(ms)
  const p = (n: number) => String(n).padStart(2, "0")
  return (
    `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ` +
    `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`
  )
}

/** Gateway overhead is usually under a millisecond: 0.42 ms, 3.1 ms. */
function micros(us: number): string {
  if (us >= 10_000) return duration(us / 1000)
  return `${(us / 1000).toFixed(us < 1000 ? 2 : 1)} ms`
}

/**
 * Input / output on the first line; cache read and write under it, only
 * when there are any. The tooltip has every part.
 */
function TokensCell({ log: r, lang }: { log: RequestLog; lang: string }) {
  const { t } = useTranslation()
  const total =
    r.input_tokens +
    r.output_tokens +
    r.cache_read_tokens +
    r.cache_write_tokens
  if (total === 0)
    return <span className="text-sm text-muted-foreground">—</span>
  const n = (v: number) => v.toLocaleString(lang)
  const cached = r.cache_read_tokens > 0 || r.cache_write_tokens > 0
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <span className="inline-flex flex-col items-start gap-0.5 whitespace-nowrap tabular-nums">
          <span className="text-sm">
            {n(r.input_tokens)} / {n(r.output_tokens)}
            {r.usage_estimated && (
              <span className="ml-1 text-xs text-muted-foreground">
                {t("logs.estimated")}
              </span>
            )}
          </span>
          {cached && (
            <span className="text-xs text-muted-foreground">
              {t("logs.tokens.cacheLine", {
                read: n(r.cache_read_tokens),
                write: n(r.cache_write_tokens),
              })}
            </span>
          )}
        </span>
      </TooltipTrigger>
      <TooltipContent className="tabular-nums">
        <div className="grid grid-cols-[auto_auto] gap-x-4 gap-y-0.5">
          <span>{t("logs.tokens.input")}</span>
          <span className="text-right">
            {r.input_tokens.toLocaleString(lang)}
          </span>
          <span>{t("logs.tokens.output")}</span>
          <span className="text-right">
            {r.output_tokens.toLocaleString(lang)}
          </span>
          <span>{t("logs.tokens.cacheRead")}</span>
          <span className="text-right">
            {r.cache_read_tokens.toLocaleString(lang)}
          </span>
          <span>{t("logs.tokens.cacheWrite")}</span>
          <span className="text-right">
            {r.cache_write_tokens.toLocaleString(lang)}
          </span>
          {r.reasoning_tokens > 0 && (
            <>
              <span>{t("logs.tokens.reasoning")}</span>
              <span className="text-right">
                {r.reasoning_tokens.toLocaleString(lang)}
              </span>
            </>
          )}
        </div>
        {r.usage_estimated && (
          <p className="mt-1 max-w-56">{t("logs.estimatedHint")}</p>
        )}
      </TooltipContent>
    </Tooltip>
  )
}
