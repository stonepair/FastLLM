import { Fragment, useMemo, useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { Boxes, Search, TriangleAlert } from "lucide-react"
import { useTranslation } from "react-i18next"

import { modelPriceTableQuery } from "@/api/prices"
import type { Upstream, Group } from "@/api/types"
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
  groupByModel,
  type ModelGroup,
  type Sort,
} from "@/routes/prices/filters"
import { ModelPriceTableHead } from "@/routes/prices/model-price-table"
import {
  channelModelPrice,
  ChannelModelPriceRow,
  sortChannelModels,
  type ChannelModelPrice,
} from "@/routes/prices/channel-model-price"
import { type GroupModel, WithholdButton } from "./group-models"

type Item =
  | { row: ChannelModelPrice; group?: never }
  | { row?: never; group: ModelGroup; children: ChannelModelPrice[] }

/**
 * The group's models tab: every model its upstreams serve, at what an API
 * key bound to it pays per million tokens (the price times the group's
 * multiplier) or the channel's supplier quote. Users who can change
 * groups can also withhold models.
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
  const { t, i18n } = useTranslation()
  const canPrice = useCanWrite("prices")
  const canEdit = useCanWrite("upstreams")
  const withheld = useMemo(
    () => new Set(g.disabled_models),
    [g.disabled_models]
  )
  const prices = useQuery(modelPriceTableQuery("group", g.id))
  const [q, setQ] = useState("")
  const [sort, setSort] = useState<Sort>(DEFAULT_SORT)
  const [byModel, setByModel] = useState(false)
  const [open, setOpen] = useState<Set<string>>(new Set())
  const channels = useMemo(
    () => new Map(upstreams.map((upstream) => [upstream.id, upstream])),
    [upstreams]
  )
  const unpriced = prices.data?.without_gateway_price ?? []

  const items = useMemo<Item[]>(() => {
    const query = q.trim().toLowerCase()
    const visible = (prices.data?.rows ?? [])
      .filter(
        ({ model, rates }) =>
          model.toLowerCase().includes(query) ||
          (rates.kind === "reference" &&
            rates.quote.model.toLowerCase().includes(query))
      )
      .map((row) => channelModelPrice(row, t))
    const sorted = sortChannelModels(visible, sort, t, i18n.language)
    if (!byModel) return sorted.map((row) => ({ row }))
    const gatewayRows = new Map(
      sorted.flatMap((row) => (row.price ? [[row.price, row] as const] : []))
    )
    const groups = groupByModel([...gatewayRows.keys()]).filter(
      ({ prices }) => prices.length > 1
    )
    const folded = new Map(
      groups.flatMap((group) =>
        group.prices.map((price) => [price, group] as const)
      )
    )
    const shown = new Set<ModelGroup>()
    return sorted.flatMap<Item>((row) => {
      const group = row.price && folded.get(row.price)
      if (!group) return [{ row }]
      if (shown.has(group)) return []
      shown.add(group)
      return [
        {
          group,
          children: group.prices.map((price) => gatewayRows.get(price)!),
        },
      ]
    })
  }, [prices.data, q, sort, byModel, t, i18n.language])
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
    item: ChannelModelPrice,
    extra: Partial<Parameters<typeof ChannelModelPriceRow>[0]> = {}
  ) => (
    <ChannelModelPriceRow
      key={`${item.model}:${item.upstreamIds.join(",")}`}
      row={item}
      upstreams={item.upstreamIds.flatMap((id) => {
        const upstream = channels.get(id)
        return upstream ? [upstream] : []
      })}
      inModelView={byModel}
      withheld={withheld.has(item.model)}
      end={end(item.model)}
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
                r.group ? (
                  <Fragment key={r.group.key}>
                    {row(
                      r.children.find((child) => child.price === r.group.lead)!,
                      {
                        group: {
                          key: r.group.key,
                          prices: r.group.prices,
                          open: open.has(r.group.key),
                          onToggle: () => toggle(r.group.key),
                        },
                        end: canEdit ? null : undefined,
                      }
                    )}
                    {open.has(r.group.key) &&
                      r.children.map((child) => row(child, { nested: true }))}
                  </Fragment>
                ) : (
                  row(r.row)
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
