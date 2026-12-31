/** One model's row in the price list, and the cells it is drawn with: prices per million tokens, cache writes, extras, capabilities and where the price comes from. */

import {
  AudioLines,
  BadgeCheck,
  Brain,
  Braces,
  ChevronRight,
  Clock,
  Coins,
  Database,
  Eye,
  FileText,
  Globe,
  Image,
  Binary,
  ListChecks,
  type LucideIcon,
  Store,
  Video,
  Wrench,
  MoreHorizontal,
  Pencil,
  ReceiptText,
  RotateCcw,
  Trash2,
} from "lucide-react"
import { type ReactNode, useState } from "react"
import { useTranslation } from "react-i18next"

import type { ModelPrice } from "@/api/types"
import { VendorIcon } from "@/components/vendor-icon"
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
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { exactUsd, usd } from "@/lib/format"
import { vendorById, vendorOfModel } from "@/lib/vendors"
import {
  type Capability,
  capabilitiesOf,
  overrides,
  priceVendor,
  sourceKind,
  sourceOf,
} from "./filters"
import { PriceTiers, hasTiers } from "./price-tiers"
import { PriceDetails } from "./price-details"
import { PriceProvenance } from "./price-provenance"
import { SPECIAL_TOKEN_RATE_FIELDS } from "./token-rate-fields"
import { TokenPrice } from "./token-price"
import { onlyBelow, showFrom, stickyEnd } from "@/components/responsive"
import { cn } from "@/lib/utils"

/** A model with several prices, shown as one row that opens to them. */
export type GroupRow = {
  key: string
  prices: ModelPrice[]
  open: boolean
  onToggle: () => void
}

export type UpstreamModelMeta = {
  release_date?: string
  contextTokens?: number
}

export function UpstreamModelMetadata({
  release_date,
  contextTokens,
}: UpstreamModelMeta) {
  const { t } = useTranslation()
  return (
    <div className="text-xs text-muted-foreground tabular-nums">
      {release_date ? (
        <time dateTime={release_date}>{release_date}</time>
      ) : (
        t("upstreamDetail.unknownReleaseDate")
      )}
      {" · "}
      {contextTokens
        ? t("prices.context", { size: contextSize(contextTokens) })
        : t("upstreamDetail.unknownContext")}
    </div>
  )
}

/**
 * One row of the price list: a price; in the by-model view also a model
 * whose prices fold under it (`group`, showing its lead price), or one
 * of those prices (`nested`).
 */
export function PriceRow({
  price: p,
  usage: u,
  canWrite,
  onEdit,
  onDelete,
  group,
  nested = false,
  inModelView = false,
  withheld = false,
  allColumns = false,
  showPriceEvidence = true,
  vendorCell,
  upstreamModelMeta,
  alias,
  modelActions,
  end,
  actions,
}: {
  price: ModelPrice
  /** Omit the column, or pass null when there was no usage. */
  usage?: { requests: number; cost: number } | null
  canWrite: boolean
  onEdit: (p: ModelPrice) => void
  onDelete: (p: ModelPrice) => void
  group?: GroupRow
  nested?: boolean
  inModelView?: boolean
  /** Greyed and struck through: a group's model it no longer offers. */
  withheld?: boolean
  allColumns?: boolean
  showPriceEvidence?: boolean
  vendorCell?: ReactNode
  upstreamModelMeta?: UpstreamModelMeta
  /** The name used by this upstream, when it maps the client-facing name. */
  alias?: string | null
  modelActions?: ReactNode
  /** A cell of the caller's after usage, such as model state. */
  end?: ReactNode
  actions?: ReactNode
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const display = p.cny_rates ?? p
  const currency = p.cny_rates ? "CNY" : "USD"
  const model = group?.key ?? p.model
  return (
    <TableRow
      className={cn(group && "cursor-pointer", nested && "bg-muted/30")}
      onClick={group?.onToggle}
    >
      <TableCell
        className={allColumns || vendorCell ? undefined : showFrom("sm")}
      >
        {vendorCell ??
          (group ? (
            <Sellers prices={group.prices} />
          ) : (
            <PriceSource price={p} showEvidence={showPriceEvidence} />
          ))}
      </TableCell>
      <TableCell>
        <div className={cn("flex items-center gap-2", nested && "pl-6")}>
          {group ? (
            <ChevronRight
              aria-hidden
              className={cn(
                "size-4 shrink-0 text-muted-foreground transition-transform",
                group.open && "rotate-90"
              )}
            />
          ) : (
            inModelView &&
            !nested && <span aria-hidden className="w-4 shrink-0" />
          )}
          {/* The vendor column's icon, while it is hidden. */}
          {!allColumns && !vendorCell && (
            <VendorIcon
              name={p.model}
              vendor={vendorById.get(priceVendor(p))}
              size="sm"
              className={onlyBelow("sm")}
            />
          )}
          {/* Long Bedrock ids wrap rather than widen the
              table. */}
          <div className="flex min-w-0 flex-col">
            <div className="group flex items-center gap-1">
              <span
                className={cn(
                  "font-mono",
                  vendorCell
                    ? "whitespace-nowrap"
                    : "wrap-anywhere whitespace-normal",
                  nested ? "text-xs text-muted-foreground" : "text-sm",
                  withheld && "text-muted-foreground line-through"
                )}
              >
                {vendorCell ? model : breakable(model)}
              </span>
              {modelActions}
            </div>
            {alias && (
              <span
                className={cn(
                  "font-mono text-xs text-muted-foreground",
                  vendorCell
                    ? "whitespace-nowrap"
                    : "wrap-anywhere whitespace-normal"
                )}
              >
                {t("upstreamDetail.sentAs", { model: alias })}
              </span>
            )}
            {upstreamModelMeta && (
              <UpstreamModelMetadata {...upstreamModelMeta} />
            )}
            {!upstreamModelMeta &&
              !nested &&
              (p.release_date || p.max_input_tokens) && (
                <span className="text-xs whitespace-normal text-muted-foreground tabular-nums">
                  {[
                    p.release_date,
                    p.max_input_tokens &&
                      t("prices.context", {
                        size: contextSize(p.max_input_tokens),
                      }),
                  ]
                    .filter(Boolean)
                    .join(" · ")}
                </span>
              )}
            {!allColumns && (
              <Extras price={p} className={cn("mt-1", onlyBelow("xl"))} />
            )}
          </div>
        </div>
      </TableCell>
      <TableCell>
        <CapabilityBadges capabilities={capabilitiesOf(p)} />
      </TableCell>
      <TableCell className="text-muted-foreground">
        <TokenPrice amount={display.input} lang={lang} currency={currency} />
      </TableCell>
      <TableCell
        className={cn("text-muted-foreground", !allColumns && showFrom("sm"))}
      >
        <TokenPrice amount={display.output} lang={lang} currency={currency} />
      </TableCell>
      <TableCell
        className={cn("text-muted-foreground", !allColumns && showFrom("md"))}
      >
        <TokenPrice
          amount={display.cache_read ?? display.input}
          lang={lang}
          currency={currency}
        />
      </TableCell>
      <TableCell
        className={cn("text-muted-foreground", !allColumns && showFrom("lg"))}
      >
        <CacheWritePrice price={display} lang={lang} currency={currency} />
      </TableCell>
      <TableCell className={allColumns ? undefined : showFrom("xl")}>
        <Extras price={p} />
      </TableCell>
      {u !== undefined && (
        <TableCell
          className={cn("text-right text-sm tabular-nums", showFrom("2xl"))}
        >
          {u ? (
            <span className="flex flex-col">
              <span>{t("apiKeys.requests", { count: u.requests })}</span>
              <span className="text-xs text-muted-foreground">
                {usd(u.cost, lang)}
              </span>
            </span>
          ) : (
            <span className="text-muted-foreground">{t("apiKeys.idle")}</span>
          )}
        </TableCell>
      )}
      {end !== undefined && (
        <TableCell onClick={(e) => e.stopPropagation()}>{end}</TableCell>
      )}
      {actions && (
        <TableCell onClick={(e) => e.stopPropagation()}>{actions}</TableCell>
      )}
      {canWrite && group && <TableCell className={stickyEnd} />}
      {canWrite && !group && (
        <TableCell onClick={(e) => e.stopPropagation()} className={stickyEnd}>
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
                <DropdownMenuItem onSelect={() => onEdit(p)}>
                  <Pencil />
                  {t("common.edit")}
                </DropdownMenuItem>
              </DropdownMenuGroup>
              {sourceOf(p) === "custom" && (
                <>
                  <DropdownMenuSeparator />
                  <DropdownMenuGroup>
                    {overrides(p) ? (
                      <DropdownMenuItem onSelect={() => onDelete(p)}>
                        <RotateCcw />
                        {t("prices.restore")}
                      </DropdownMenuItem>
                    ) : (
                      <DropdownMenuItem
                        variant="destructive"
                        onSelect={() => onDelete(p)}
                      >
                        <Trash2 />
                        {t("common.delete")}
                      </DropdownMenuItem>
                    )}
                  </DropdownMenuGroup>
                </>
              )}
            </DropdownMenuContent>
          </DropdownMenu>
        </TableCell>
      )}
    </TableRow>
  )
}

function CacheWritePrice({
  price,
  lang,
  currency,
}: {
  price: ModelPrice
  lang: string
  currency: "USD" | "CNY"
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const standard = price.cache_write ?? price.input
  const long = price.cache_write_long
  if (long == null) {
    if (price.cache_write == null && price.price_setter === "minimax") {
      return (
        <span title={t("prices.catalog.rate.cacheWriteUnpublished")}>—</span>
      )
    }
    return <TokenPrice amount={standard} lang={lang} currency={currency} />
  }

  const anthropic =
    price.price_setter === "anthropic" ||
    (price.price_setter === "bedrock" &&
      vendorOfModel(price.model)?.id === "anthropic")
  return (
    <Tooltip open={open} onOpenChange={setOpen}>
      <TooltipTrigger asChild>
        <button
          type="button"
          className="cursor-help rounded-sm text-left focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring"
          onClick={(event) => {
            event.stopPropagation()
            event.preventDefault()
            setOpen(true)
          }}
        >
          <TokenPrice
            amount={standard}
            lang={lang}
            currency={currency}
            hasDetails
          />
        </button>
      </TooltipTrigger>
      <TooltipContent
        sideOffset={6}
        className="bg-popover text-popover-foreground shadow-md ring-1 ring-border"
        arrowClassName="bg-popover fill-popover"
      >
        <dl className="grid grid-cols-[1fr_auto] gap-x-3 gap-y-1 whitespace-nowrap">
          <dt>
            {t(
              anthropic
                ? "prices.catalog.rate.cacheWrite5m"
                : "prices.col.cacheWrite"
            )}
          </dt>
          <dd>
            <TokenPrice amount={standard} lang={lang} currency={currency} />
          </dd>
          <dt>
            {t(
              anthropic
                ? "prices.catalog.rate.cacheWrite1h"
                : "prices.catalog.rate.cacheWriteLong"
            )}
          </dt>
          <dd>
            <TokenPrice amount={long} lang={lang} currency={currency} />
          </dd>
        </dl>
      </TooltipContent>
    </Tooltip>
  )
}

/** Who sells a model: each price list's vendor icon, overlapping, and
 * how many prices it has. */
function Sellers({ prices }: { prices: ModelPrice[] }) {
  const { t } = useTranslation()
  // The maker's own price list, or the administrator's, before a cloud's.
  const vendors = [
    ...new Set(
      [...prices]
        .sort(
          (a, b) =>
            Number(sourceKind(a) === "cloud") -
            Number(sourceKind(b) === "cloud")
        )
        .map(priceVendor)
    ),
  ]
  return (
    <div className="flex items-center gap-3">
      <span className="flex -space-x-1.5">
        {vendors.slice(0, 4).map((id) => {
          const v = vendorById.get(id)
          return (
            <VendorIcon
              key={id}
              name={v?.name ?? id}
              vendor={v}
              className="ring-2 ring-card"
            />
          )
        })}
      </span>
      <span className="text-xs text-muted-foreground">
        {t("prices.sellers", { count: prices.length })}
      </span>
    </div>
  )
}

/** A model id that may wrap after its dots and slashes
 * (`us.anthropic.claude-…`), never inside a word or before `:0`. */
function breakable(model: string) {
  return model
    .split(/(?<=[./])/)
    .flatMap((part, i) => (i === 0 ? [part] : [<wbr key={i} />, part]))
}

/**
 * The vendor column: whose price this is, and under it where the price
 * comes from. Catalog prices can show their source details.
 */
function PriceSource({
  price,
  showEvidence,
}: {
  price: ModelPrice
  showEvidence: boolean
}) {
  const { t } = useTranslation()
  const vendor = vendorById.get(priceVendor(price))
  const vendorName = vendor?.name ?? t("upstreams.filter.otherVendor")
  if (!showEvidence && sourceOf(price) === "builtin") {
    return (
      <div className="flex items-center gap-2">
        <VendorIcon name={vendorName} vendor={vendor} size="sm" />
        <span>{vendorName}</span>
      </div>
    )
  }
  const evidence = showEvidence ? price.price_evidence : undefined
  const cloud = sourceKind(price) === "cloud"
  const [label, hint] =
    sourceOf(price) === "builtin"
      ? cloud
        ? ["prices.source.cloud", "prices.builtinCloudHint"]
        : ["prices.source.official", "prices.builtinHint"]
      : overrides(price)
        ? [null, "prices.overrideHint"]
        : ["prices.source.custom", undefined]
  const Mark = cloud ? Store : sourceOf(price) === "builtin" ? BadgeCheck : null
  // A supplier's price says whose model it resells.
  const maker = cloud ? vendorOfModel(price.model) : undefined
  const showLabel = !evidence && label !== null
  return (
    <div
      className="flex items-center gap-3"
      title={
        hint && !evidence
          ? t(hint as "prices.builtinHint", { vendor: vendor?.name ?? "" })
          : undefined
      }
    >
      <VendorIcon name={vendor?.name ?? price.model} vendor={vendor} />
      <div className="flex min-w-0 flex-col">
        {evidence ? (
          <PriceProvenance evidence={evidence} vendor={vendorName} />
        ) : (
          <span className="truncate text-sm">{vendorName}</span>
        )}
        {(showLabel || maker) && (
          <span className="flex items-center gap-1 text-xs text-muted-foreground [&_svg]:size-3">
            {showLabel && (
              <>
                {Mark && <Mark aria-hidden />}
                {t(label as "prices.source.official")}
                {maker && <span aria-hidden>·</span>}
              </>
            )}
            {maker?.name}
          </span>
        )}
      </div>
    </div>
  )
}

/** A context window as the model lists show it: `128K`, `1M`, `1.1M`. */
export function contextSize(n: number): string {
  if (n >= 1_000_000) return `${+(n / 1_000_000).toFixed(1)}M`
  return `${Math.round(n / 1000)}K`
}

/** Each capability's mark, in the filter and the table. */
const CAPABILITY_ICONS: Record<Capability, LucideIcon> = {
  vision: Eye,
  tools: Wrench,
  reasoning: Brain,
  json: Braces,
  cache: Database,
  search: Globe,
  pdf: FileText,
  audio: AudioLines,
  video: Video,
  imageGeneration: Image,
  embedding: Binary,
}

export function CapabilityIcon({ capability }: { capability: Capability }) {
  const Icon = CAPABILITY_ICONS[capability]
  return <Icon aria-hidden />
}

const CAPABILITY_TONES: Record<Capability, string> = {
  vision: "tone-c1",
  tools: "tone-c6",
  reasoning: "tone-c7",
  json: "tone-c3",
  cache: "tone-neutral",
  search: "tone-c2",
  pdf: "tone-c4",
  audio: "tone-c5",
  video: "tone-c8",
  imageGeneration: "tone-c1",
  embedding: "tone-c3",
}

export function CapabilityBadges({
  capabilities: supplied,
  className,
}: {
  capabilities: Capability[]
  className?: string
}) {
  const { t } = useTranslation()
  const [active, setActive] = useState<Capability | null>(null)
  const capabilities = [...new Set(supplied)]
  if (capabilities.length === 0)
    return <span className="text-sm text-muted-foreground">—</span>

  return (
    <div className={cn("flex w-17 flex-wrap gap-1 @lg/main:w-36", className)}>
      {capabilities.map((capability) => {
        const label = t(`prices.capability.${capability}`)
        return (
          <Tooltip
            key={capability}
            open={active === capability}
            onOpenChange={(open) =>
              setActive((current) =>
                open ? capability : current === capability ? null : current
              )
            }
          >
            <TooltipTrigger asChild>
              <button
                type="button"
                aria-label={label}
                className={cn(
                  "inline-flex size-5 items-center justify-center rounded-sm ring-1 ring-inset focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-ring [&>svg]:size-3",
                  CAPABILITY_TONES[capability]
                )}
                onClick={(event) => {
                  event.stopPropagation()
                  event.preventDefault()
                  setActive(capability)
                }}
              >
                <CapabilityIcon capability={capability} />
              </button>
            </TooltipTrigger>
            <TooltipContent sideOffset={4}>{label}</TooltipContent>
          </Tooltip>
        )
      })}
    </div>
  )
}

function Extras({
  price: p,
  className,
}: {
  price: ModelPrice
  className?: string
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const hour = (n: number) => `${String(n).padStart(2, "0")}:00`
  const display = p.cny_rates ?? p
  const currency = p.cny_rates ? "CNY" : "USD"
  const tiered =
    hasTiers(display) ||
    display.fast_ratio != null ||
    display.cache_write_long != null
  const hasTools = p.web_search != null || p.tool_prices != null
  const perRequest = p.per_request ?? 0
  const specialRates = SPECIAL_TOKEN_RATE_FIELDS.filter(
    ([field]) => display[field] != null
  ).map(([field, label]) => ({
    label: t(`prices.catalog.rate.${label}`),
    amount: display[field],
  }))
  const batchRates = p.batch_rates ?? []
  const showMistralRates =
    sourceOf(p) === "builtin" &&
    p.price_setter === "mistral" &&
    /^mistral-5(?:-0)?-(?:flash|nano)$/.test(p.model)
  if (
    !tiered &&
    !hasTools &&
    perRequest <= 0 &&
    !display.off_peak &&
    !showMistralRates &&
    specialRates.length === 0 &&
    batchRates.length === 0
  )
    return null
  return (
    <span className={cn("flex flex-wrap gap-1", className)}>
      {tiered && <PriceTiers price={display} currency={currency} />}
      {specialRates.length > 0 && (
        <PriceDetails
          label={t("prices.extra.specialTokens")}
          icon={AudioLines}
          description={t("prices.extra.specialTokensUnit")}
        >
          <TokenRateList rates={specialRates} lang={lang} currency={currency} />
        </PriceDetails>
      )}
      {display.off_peak && (
        <PriceDetails
          label={t("prices.extra.timeOfDay")}
          icon={Clock}
          className="w-auto max-w-[calc(100vw-2rem)]"
          description={t("prices.extra.deepSeekHours", {
            hours: display.off_peak.peak_hours
              .map(([start, end]) => `${hour(start)}–${hour(end)}`)
              .join(lang.startsWith("zh") ? "、" : ", "),
          })}
        >
          <div className="overflow-clip rounded-panel border bg-card">
            <Table className="text-xs">
              <TableHeader>
                <TableRow>
                  <TableHead scope="col">
                    {t("prices.extra.perMillion")}
                  </TableHead>
                  <TableHead scope="col">{t("prices.col.input")}</TableHead>
                  <TableHead scope="col">{t("prices.col.output")}</TableHead>
                  <TableHead scope="col">{t("prices.col.cacheRead")}</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody className="tabular-nums">
                {(
                  [
                    ["peak", display],
                    ["offPeak", display.off_peak],
                  ] as const
                ).map(([period, rate]) => (
                  <TableRow key={period}>
                    <TableHead
                      scope="row"
                      className="h-auto p-2 text-foreground"
                    >
                      {t(`prices.extra.${period}`)}
                    </TableHead>
                    <TableCell>
                      <TokenPrice
                        amount={rate.input}
                        lang={lang}
                        currency={currency}
                      />
                    </TableCell>
                    <TableCell>
                      <TokenPrice
                        amount={rate.output}
                        lang={lang}
                        currency={currency}
                      />
                    </TableCell>
                    <TableCell>
                      <TokenPrice
                        amount={rate.cache_read ?? rate.input}
                        lang={lang}
                        currency={currency}
                      />
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </div>
        </PriceDetails>
      )}
      {hasTools && (
        <PriceDetails label={t("prices.extra.toolRates")} icon={Wrench}>
          {p.web_search != null && (
            <p className="text-xs">
              {t(
                p.web_search_per_request
                  ? "prices.extra.searchPerRequest"
                  : "prices.extra.search",
                { price: usd(p.web_search, lang) }
              )}
            </p>
          )}
          {p.tool_prices && (
            <div className="space-y-2 text-xs">
              <p className="text-muted-foreground">
                {t("prices.extra.standaloneToolsUnit")}
              </p>
              <dl className="grid grid-cols-[1fr_auto] gap-x-3 gap-y-1 tabular-nums">
                <dt>Search API</dt>
                <dd>{usd(p.tool_prices.search, lang)}</dd>
                <dt>Fetch API</dt>
                <dd>{usd(p.tool_prices.fetch, lang)}</dd>
              </dl>
            </div>
          )}
        </PriceDetails>
      )}
      {batchRates.length > 0 && <BatchRateDetails bands={batchRates} />}
      {showMistralRates && <MistralRateDetails price={p} />}
      {perRequest > 0 && (
        <PriceDetails label={t("prices.extra.requestRates")} icon={Coins}>
          <p className="text-xs">
            {t("prices.extra.perRequest", { price: usd(perRequest, lang) })}
          </p>
        </PriceDetails>
      )}
    </span>
  )
}
function MistralRateDetails({ price }: { price: ModelPrice }) {
  const { t, i18n } = useTranslation()
  const rates = [
    {
      name: t("prices.extra.mistralBatch"),
      percent: 50,
      cached: false,
      href: "https://docs.mistral.ai/inference/batch-processing",
    },
    {
      name: t("prices.tier.priority"),
      percent: 175,
      cached: true,
      href: "https://docs.mistral.ai/inference/priority-tier",
    },
    {
      name: t("prices.extra.mistralRegional"),
      percent: 110,
      cached: true,
      href: "https://docs.mistral.ai/inference/regional-inference",
    },
  ]
  const display = (amount: number, percent: number) => (
    <TokenPrice
      amount={Math.round((amount * percent) / 100)}
      lang={i18n.language}
    />
  )
  const linkClass =
    "underline decoration-muted-foreground/60 underline-offset-2"

  return (
    <PriceDetails
      label={t("prices.extra.mistralRates")}
      icon={ReceiptText}
      description={t("prices.extra.mistralTerms")}
      className="w-auto max-w-[calc(100vw-2rem)]"
    >
      <div className="overflow-clip rounded-panel border bg-card">
        <Table className="text-xs">
          <TableHeader>
            <TableRow>
              <TableHead scope="col">{t("prices.extra.perMillion")}</TableHead>
              <TableHead scope="col">{t("prices.col.input")}</TableHead>
              <TableHead scope="col">{t("prices.col.output")}</TableHead>
              <TableHead scope="col">{t("prices.col.cacheRead")}</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody className="tabular-nums">
            {rates.map(({ name, percent, cached, href }) => (
              <TableRow key={href}>
                <TableHead scope="row" className="h-auto p-2 text-foreground">
                  <a
                    href={href}
                    target="_blank"
                    rel="noreferrer"
                    className={linkClass}
                  >
                    {name}
                  </a>
                </TableHead>
                <TableCell>{display(price.input, percent)}</TableCell>
                <TableCell>{display(price.output, percent)}</TableCell>
                <TableCell>
                  {cached && price.cache_read != null
                    ? display(price.cache_read, percent)
                    : "—"}
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      </div>
      <p className="text-xs text-muted-foreground">
        <a
          href="https://docs.mistral.ai/models/web-search"
          target="_blank"
          rel="noreferrer"
          className={linkClass}
        >
          {t("prices.extra.mistralSearch", {
            price: exactUsd(30_000_000, i18n.language),
          })}
        </a>
      </p>
    </PriceDetails>
  )
}

const BATCH_FIELDS = [
  ["input", "input"],
  ["output", "output"],
  ["cache_read", "cacheRead"],
  ["cache_write", "cacheWrite"],
  ["cache_write_1h", "cacheWrite1h"],
  ["cache_write_12h", "cacheWrite12h"],
  ...SPECIAL_TOKEN_RATE_FIELDS,
] as const

function BatchRateDetails({
  bands,
}: {
  bands: NonNullable<ModelPrice["batch_rates"]>
}) {
  const { t, i18n } = useTranslation()
  const format = new Intl.NumberFormat(i18n.language)
  return (
    <PriceDetails
      label={t("prices.extra.batchReference")}
      icon={ListChecks}
      description={t("prices.extra.batchReferenceUnit")}
    >
      <div className="max-h-72 space-y-2 overflow-y-auto">
        {bands.map((band) => (
          <div
            key={band.above_tokens ?? "base"}
            className="space-y-1 rounded-md border p-2"
          >
            <div className="text-xs font-medium">
              {band.above_tokens === null
                ? t("prices.tiers.base")
                : t("prices.tiers.above", {
                    tokens: format.format(band.above_tokens),
                  })}
            </div>
            <TokenRateList
              lang={i18n.language}
              rates={BATCH_FIELDS.filter(
                ([field]) => band.rates[field] != null
              ).map(([field, label]) => ({
                label: t(`prices.catalog.rate.${label}`),
                amount: band.rates[field],
              }))}
            />
          </div>
        ))}
      </div>
    </PriceDetails>
  )
}

function TokenRateList({
  rates,
  lang,
  currency,
}: {
  rates: { label: string; amount: number | null | undefined }[]
  lang: string
  currency?: "USD" | "CNY"
}) {
  return (
    <dl className="grid grid-cols-[1fr_auto] gap-x-3 gap-y-1 tabular-nums">
      {rates.map(({ label, amount }) => (
        <div key={label} className="contents">
          <dt className="text-muted-foreground">{label}</dt>
          <dd>
            <TokenPrice amount={amount} lang={lang} currency={currency} />
          </dd>
        </div>
      ))}
    </dl>
  )
}
