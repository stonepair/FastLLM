import { Fragment, useMemo, useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { Boxes, Search, TriangleAlert } from "lucide-react"
import { useTranslation } from "react-i18next"

import { pricesQuery } from "@/api/prices"
import type { Upstream, Group, ModelPrice } from "@/api/types"
import { useCanWrite } from "@/app/can"
import { Pager, usePages } from "@/components/pager"
import { QueryError } from "@/components/query-error"
import { RatioBadge } from "@/components/ratio-badge"
import { TitleHelp } from "@/components/title-help"
import { Button } from "@/components/ui/button"
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from "@/components/ui/empty"
import { Input } from "@/components/ui/input"
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { Skeleton } from "@/components/ui/skeleton"
import { Table, TableBody, TableCell, TableRow } from "@/components/ui/table"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import {
  DEFAULT_SORT,
  SORTS,
  type Sort,
  compare,
  groupByModel,
  matches,
  type ModelGroup,
} from "@/routes/prices/filters"
import { matchesChannelPrice } from "@/routes/prices/channel-prices"
import { ChannelVendors } from "@/routes/prices/channel-vendors"
import { PriceRow } from "@/routes/prices/price-row"
import {
  ModelPriceTableHead,
  UnpricedModelRow,
} from "@/routes/prices/model-price-table"
import { type GroupModel, WithholdButton } from "./group-models"
import { groupPrices } from "./price-scale"

type Item =
  | { kind: "price"; price: ModelPrice }
  | { kind: "group"; group: ModelGroup }
  | { kind: "unpriced"; model: string }

const noop = () => {}

/**
 * The group's models tab: every model its upstreams serve, at what an API
 * key bound to it pays per million tokens (the price times the group's
 * multiplier), with an option to withhold models for users who can change groups. Prices are set on the prices page, the multiplier on
 * the group. Models with no price are listed after the priced ones.
 */
export function GroupModelTable({
  group: g,
  upstreams,
  models: served,
}: {
  group: Group
  /** The group's upstreams. */
  upstreams: Upstream[]
  /** Each model with the upstreams serving it now. */
  models: GroupModel[]
}) {
  const { t } = useTranslation()
  const canPrice = useCanWrite("prices")
  const canEdit = useCanWrite("upstreams")
  const withheld = useMemo(
    () => new Set(g.disabled_models),
    [g.disabled_models]
  )
  const byName = useMemo(
    () => new Map(served.map((m) => [m.model, m])),
    [served]
  )
  const prices = useQuery(pricesQuery)
  const [q, setQ] = useState("")
  const [sort, setSort] = useState<Sort>(DEFAULT_SORT)
  const [byModel, setByModel] = useState(false)
  const [open, setOpen] = useState<Set<string>>(new Set())

  const models = useMemo(
    () => [...new Set(upstreams.flatMap((c) => c.models.map((m) => m.model)))],
    [upstreams]
  )
  const { priced, unpriced, unmatched } = useMemo(() => {
    const pricesForGroup = groupPrices(models, prices.data ?? [], g.price_ratio)
    const unmatched = new Set<string>()
    const priced = pricesForGroup.priced.filter((price) => {
      const channels = byName
        .get(price.model)
        ?.upstreams.map(({ upstream }) => upstream)
      if (matchesChannelPrice(price, channels)) return true
      unmatched.add(price.model)
      return false
    })
    return { priced, unpriced: pricesForGroup.unpriced, unmatched }
  }, [models, prices.data, g.price_ratio, byName])
  const shown = useMemo(
    () =>
      priced
        .filter((p) => matches(p, { q: q || undefined }))
        .sort(compare(sort, new Map())),
    [priced, q, sort]
  )
  const shownUnpriced = useMemo(() => {
    const f = q.trim().toLowerCase()
    return [...unpriced, ...unmatched]
      .sort()
      .filter((m) => m.toLowerCase().includes(f))
  }, [unpriced, unmatched, q])
  const items = useMemo<Item[]>(
    () => [
      ...(byModel
        ? groupByModel(shown).map<Item>((x) =>
            x.prices.length > 1
              ? { kind: "group", group: x }
              : { kind: "price", price: x.prices[0] }
          )
        : shown.map<Item>((p) => ({ kind: "price", price: p }))),
      ...shownUnpriced.map<Item>((m) => ({ kind: "unpriced", model: m })),
    ],
    [byModel, shown, shownUnpriced]
  )
  const page = usePages(items, "group-models")
  const toggle = (key: string) =>
    setOpen((o) => {
      const next = new Set(o)
      if (!next.delete(key)) next.add(key)
      return next
    })

  const live = served.filter((m) => m.upstreams.some((x) => x.ok)).length

  if (prices.error)
    return <QueryError error={prices.error} retry={prices.refetch} />
  if (prices.isPending)
    return (
      <div className="flex flex-col gap-2">
        {[0, 1, 2].map((i) => (
          <Skeleton key={i} className="h-12 w-full" />
        ))}
      </div>
    )
  if (served.length === 0)
    return (
      <Empty className="border">
        <EmptyHeader>
          <EmptyMedia variant="icon">
            <Boxes />
          </EmptyMedia>
          <EmptyTitle>{t("groupModels.emptyTitle")}</EmptyTitle>
          <EmptyDescription>
            {t("groupModels.emptyDescription")}
          </EmptyDescription>
        </EmptyHeader>
      </Empty>
    )

  const end = (model: string) =>
    canEdit ? (
      <span className="flex justify-end">
        <WithholdButton group={g} model={model} />
      </span>
    ) : undefined
  const row = (
    p: ModelPrice,
    extra: Partial<Parameters<typeof PriceRow>[0]>
  ) => (
    <PriceRow
      key={p.model}
      price={p}
      vendorCell={
        <ChannelVendors
          upstreams={byName
            .get(p.model)
            ?.upstreams.map(({ upstream }) => upstream)}
        />
      }
      canWrite={false}
      onEdit={noop}
      onDelete={noop}
      inModelView={byModel}
      withheld={withheld.has(p.model)}
      end={end(p.model)}
      {...extra}
    />
  )

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2">
        <span className="flex items-center gap-1.5 text-sm">
          <RatioBadge ppm={g.price_ratio} />
          <TitleHelp label={t("groupModels.help")}>
            <ul className="flex list-disc flex-col gap-1 pl-4">
              <li>{t("groupModels.helpPrice")}</li>
              {canEdit && <li>{t("groups.modelsRuleWithhold")}</li>}
            </ul>
          </TitleHelp>
          <span className="text-muted-foreground">
            {t("groups.modelsSummary", { count: served.length, live })}
          </span>
        </span>
        {unpriced.length > 0 && (
          <Unpriced models={unpriced} canPrice={canPrice} />
        )}
        <div className="relative w-full sm:ml-auto sm:w-64">
          <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
          <Input
            className="h-8 pl-8"
            placeholder={t("prices.searchPlaceholder")}
            aria-label={t("common.search")}
            value={q}
            onChange={(e) => setQ(e.target.value)}
          />
        </div>
        <ToggleGroup
          type="single"
          variant="outline"
          value={byModel ? "model" : "price"}
          onValueChange={(v) => v && setByModel(v === "model")}
          aria-label={t("prices.view.label")}
        >
          <ToggleGroupItem value="price" className="font-normal">
            {t("prices.view.price")}
          </ToggleGroupItem>
          <ToggleGroupItem value="model" className="font-normal">
            {t("prices.view.model")}
          </ToggleGroupItem>
        </ToggleGroup>
        <Select value={sort} onValueChange={(v) => setSort(v as Sort)}>
          <SelectTrigger className="w-40" aria-label={t("prices.sort.label")}>
            <SelectValue />
          </SelectTrigger>
          <SelectContent align="end">
            <SelectGroup>
              {SORTS.filter((s) => s !== "usage").map((s) => (
                <SelectItem key={s} value={s}>
                  {t(`prices.sort.${s}`)}
                </SelectItem>
              ))}
            </SelectGroup>
          </SelectContent>
        </Select>
      </div>
      <div className="rounded-md border bg-card">
        <Table>
          <ModelPriceTableHead
            vendorLabel={t("groupModels.col.channelVendor")}
            end={canEdit ? t("upstreams.actions") : undefined}
          />
          <TableBody>
            {items.length === 0 ? (
              <TableRow>
                <TableCell
                  colSpan={canEdit ? 9 : 8}
                  className="h-24 text-center text-muted-foreground"
                >
                  {t("prices.noMatch")}
                </TableCell>
              </TableRow>
            ) : (
              page.rows.map((r) =>
                r.kind === "group" ? (
                  <Fragment key={`g:${r.group.key}`}>
                    {row(r.group.lead, {
                      group: {
                        key: r.group.key,
                        prices: r.group.prices,
                        open: open.has(r.group.key),
                        onToggle: () => toggle(r.group.key),
                      },
                      end: canEdit ? null : undefined,
                    })}
                    {open.has(r.group.key) &&
                      r.group.prices.map((p) => row(p, { nested: true }))}
                  </Fragment>
                ) : r.kind === "unpriced" ? (
                  <UnpricedModelRow
                    key={`u:${r.model}`}
                    model={r.model}
                    unmatched={unmatched.has(r.model)}
                    vendorCell={
                      <ChannelVendors
                        upstreams={byName
                          .get(r.model)
                          ?.upstreams.map(({ upstream }) => upstream)}
                      />
                    }
                    withheld={withheld.has(r.model)}
                    end={end(r.model)}
                  />
                ) : (
                  row(r.price, {})
                )
              )
            )}
          </TableBody>
        </Table>
      </div>
      <Pager pages={page} />
    </div>
  )
}

/** The group's models with no price, a billed API key is refused them:
 * a warning that lists them, and for those who may set prices a way to
 * the prices page. */
function Unpriced({
  models,
  canPrice,
}: {
  models: string[]
  canPrice: boolean
}) {
  const { t } = useTranslation()
  return (
    <Popover>
      <PopoverTrigger asChild>
        <Button variant="ghost" size="sm" className="text-warning">
          <TriangleAlert data-icon="inline-start" />
          {t("groupModels.unpriced", { count: models.length })}
        </Button>
      </PopoverTrigger>
      <PopoverContent align="start" className="w-80 gap-2">
        <p className="text-sm">{t("groupModels.unpricedHint")}</p>
        <ul className="flex max-h-48 flex-col overflow-y-auto">
          {models.map((m) => (
            <li key={m} className="truncate py-0.5 font-mono text-xs">
              {m}
            </li>
          ))}
        </ul>
        {canPrice && (
          <Button asChild size="sm" variant="outline" className="self-start">
            <Link to="/prices">{t("groupModels.setPrices")}</Link>
          </Button>
        )}
      </PopoverContent>
    </Popover>
  )
}
