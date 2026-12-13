import { Fragment, useMemo, useState } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import { CircleDollarSign, Plus, Search, TriangleAlert, X } from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { upstreamsQuery } from "@/api/upstreams"
import {
  deletePrice,
  modelUsageQuery,
  priceCatalogQuery,
  pricesQuery,
} from "@/api/prices"
import type { ModelPrice } from "@/api/types"
import { useCanWrite } from "@/app/can"
import { PageHeader } from "@/components/page-header"
import { Pager, usePages } from "@/components/pager"
import { QueryError } from "@/components/query-error"
import { VendorIcon } from "@/components/vendor-icon"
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
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog"
import {
  Item,
  ItemActions,
  ItemContent,
  ItemGroup,
  ItemTitle,
} from "@/components/ui/item"
import { Button } from "@/components/ui/button"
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
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { errorText } from "@/i18n/errors"
import { vendorById } from "@/lib/vendors"
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import {
  FilterButton,
  FilterPanel,
  FilterRoot,
  useFilterPanel,
  type FilterOption,
  type FilterSection,
} from "@/components/filter-panel"
import {
  CAPABILITIES,
  DEFAULT_SORT,
  type FilterKey,
  type ModelGroup,
  type PriceFilters,
  SORTS,
  type Sort,
  activeCount,
  capabilitiesOf,
  compare,
  groupByModel,
  makerOf,
  matches,
  overrides,
  providerOf,
  sourceOf,
} from "./filters"
import { PriceDialog } from "./price-dialog"
import { showFrom, stickyEnd } from "@/components/responsive"
import { cn } from "@/lib/utils"
import { PriceRow, CapabilityIcon } from "./price-row"

/** A row of the list: a price, or a model and its prices. */
type Item =
  { kind: "price"; price: ModelPrice } | { kind: "group"; group: ModelGroup }

/**
 * `/prices`: one row per model, what a million tokens of it cost the
 * caller. Models that served requests but have no price are listed above
 * the table: billed API keys are refused for them until they get one.
 */
export function PricesPage({
  filters,
  onFilters,
}: {
  filters: PriceFilters
  onFilters: (next: PriceFilters) => void
}) {
  const { t } = useTranslation()
  const canWrite = useCanWrite("prices")
  const prices = useQuery(pricesQuery)
  const catalog = useQuery(priceCatalogQuery)
  const usage = useQuery(modelUsageQuery(24))
  const upstreams = useQuery(upstreamsQuery)
  const [editing, setEditing] = useState<ModelPrice | string | null>(null)
  const [deleting, setDeleting] = useState<ModelPrice | null>(null)

  const all = useMemo(() => prices.data ?? [], [prices.data])
  const priced = useMemo(() => new Set(all.map((p) => p.model)), [all])
  // Models with a price of the administrator's own: a new price for
  // one of these would be a duplicate.
  const custom = useMemo(
    () =>
      new Set(all.filter((p) => sourceOf(p) === "custom").map((p) => p.model)),
    [all]
  )
  const used = useMemo(
    () => new Map((usage.data ?? []).map((u) => [u.model, u])),
    [usage.data]
  )
  // Models upstreams serve, or that were asked for, without a price.
  const missing = useMemo(() => {
    const served = (upstreams.data ?? []).flatMap((c) =>
      c.models.map((m) => m.model)
    )
    const asked = (usage.data ?? []).map((u) => u.model)
    return [...new Set([...served, ...asked])]
      .filter((m) => !priced.has(m))
      .sort()
  }, [upstreams.data, usage.data, priced])

  const requests = useMemo(
    () =>
      new Map((usage.data ?? []).map((u) => [u.model, u.requests] as const)),
    [usage.data]
  )

  // Each dimension counts the prices left by the *other* filters, so the
  // numbers say what choosing a value would show.
  const facets = useMemo(() => {
    const pool = (k: FilterKey) => all.filter((p) => matches(p, filters, k))
    const count = (k: FilterKey, keys: (p: ModelPrice) => string[]) => {
      const n = new Map<string, number>()
      for (const p of pool(k))
        for (const key of keys(p)) n.set(key, (n.get(key) ?? 0) + 1)
      return n
    }
    const vendorOptions = (ids: string[], counts: Map<string, number>) =>
      ids
        .map((id) => {
          const v = vendorById.get(id)
          return {
            value: id,
            label: v?.name ?? t("upstreams.filter.otherVendor"),
            icon: (
              <VendorIcon
                name={v?.name ?? id}
                vendor={v}
                size="sm"
                className="border-0 bg-transparent"
              />
            ),
            count: counts.get(id) ?? 0,
          }
        })
        .sort((a, b) => b.count - a.count || a.label.localeCompare(b.label))
    const makers = count("maker", (p) => (providerOf(p) ? [] : [makerOf(p)]))
    const providers = count("provider", (p) => {
      const v = providerOf(p)
      return v ? [v] : []
    })
    const capabilities = count("capability", capabilitiesOf)
    return {
      maker: vendorOptions(
        [...new Set(all.filter((p) => !providerOf(p)).map(makerOf))],
        makers
      ),
      provider: vendorOptions(
        [
          ...new Set(
            all.flatMap((p) => {
              const v = providerOf(p)
              return v ? [v] : []
            })
          ),
        ],
        providers
      ),
      capability: CAPABILITIES.map((c) => ({
        value: c,
        label: t(`prices.capability.${c}`),
        icon: <CapabilityIcon capability={c} />,
        count: capabilities.get(c) ?? 0,
      })),
    }
  }, [all, filters, t])

  const sort: Sort = filters.sort ?? DEFAULT_SORT
  const shown = useMemo(
    () => all.filter((p) => matches(p, filters)).sort(compare(sort, requests)),
    [all, filters, requests, sort]
  )
  const byModel = filters.view === "model"
  // By model, a model with a single price is that price's own row.
  const items = useMemo<Item[]>(
    () =>
      byModel
        ? groupByModel(shown).map((g) =>
            g.prices.length > 1
              ? { kind: "group", group: g }
              : { kind: "price", price: g.prices[0] }
          )
        : shown.map((p) => ({ kind: "price", price: p })),
    [byModel, shown]
  )
  const [open, setOpen] = useState<Set<string>>(new Set())
  // Folding a model open or shut changes how tall a page is.
  const page = usePages(
    items,
    "prices",
    undefined,
    byModel ? `model:${[...open].join("|")}` : "price"
  )
  const rows = page.rows
  const toggle = (key: string) =>
    setOpen((o) => {
      const next = new Set(o)
      if (!next.delete(key)) next.add(key)
      return next
    })
  const set = (key: FilterKey, values: Set<string>) =>
    onFilters({ ...filters, [key]: values.size ? [...values] : undefined })
  const selected = (key: FilterKey) => new Set<string>(filters[key] ?? [])
  const active = activeCount(filters)
  const [filtersOpen, setFiltersOpen] = useFilterPanel("prices")
  const section = (
    key: FilterKey,
    title: string,
    options: FilterOption[]
  ): FilterSection => ({
    key,
    title,
    options,
    selected: selected(key),
    onChange: (v) => set(key, v),
  })
  const sections: FilterSection[] = [
    {
      ...section("maker", t("prices.filter.maker"), facets.maker),
      fold: false,
    },
    ...(facets.provider.length > 0
      ? [section("provider", t("prices.filter.provider"), facets.provider)]
      : []),
    section(
      "capability",
      t("prices.filter.capabilityTitle"),
      facets.capability
    ),
  ]

  const create = canWrite && (
    <Button onClick={() => setEditing("")}>
      <Plus data-icon="inline-start" />
      {t("prices.create")}
    </Button>
  )

  return (
    <div className="flex flex-col gap-6">
      <PageHeader
        title={t("nav.prices")}
        description={t(
          catalog.data?.enabled
            ? "prices.descriptionBuiltin"
            : "prices.description"
        )}
        actions={
          (missing.length > 0 || all.length > 0) && (
            <>
              {missing.length > 0 && (
                <Unpriced
                  models={missing}
                  canWrite={canWrite}
                  onPrice={setEditing}
                />
              )}
              {all.length > 0 && create}
            </>
          )
        }
      />
      {prices.error ? (
        <QueryError error={prices.error} retry={prices.refetch} />
      ) : prices.isPending ? (
        <div className="flex flex-col gap-2">
          {[0, 1, 2].map((i) => (
            <Skeleton key={i} className="h-12 w-full" />
          ))}
        </div>
      ) : all.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <CircleDollarSign />
            </EmptyMedia>
            <EmptyTitle>{t("prices.emptyTitle")}</EmptyTitle>
            <EmptyDescription>{t("prices.emptyDescription")}</EmptyDescription>
          </EmptyHeader>
          {create && <EmptyContent>{create}</EmptyContent>}
        </Empty>
      ) : (
        <div className="flex flex-col gap-3">
          <FilterRoot
            open={filtersOpen}
            onOpenChange={setFiltersOpen}
            className="flex flex-col gap-3"
          >
            <div className="flex flex-wrap items-center gap-2">
              <div className="relative w-full sm:w-64">
                <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
                <Input
                  className="h-8 pl-8"
                  placeholder={t("prices.searchPlaceholder")}
                  aria-label={t("common.search")}
                  value={filters.q ?? ""}
                  onChange={(e) =>
                    onFilters({ ...filters, q: e.target.value || undefined })
                  }
                />
              </div>
              <FilterButton sections={sections} />
              {(active > 0 || filters.q) && (
                <Button
                  variant="ghost"
                  onClick={() =>
                    onFilters({ sort: filters.sort, view: filters.view })
                  }
                >
                  <X data-icon="inline-start" />
                  {t("upstreams.filter.clearAll")}
                </Button>
              )}
              <ToggleGroup
                type="single"
                variant="outline"
                className="ml-auto"
                value={byModel ? "model" : "price"}
                onValueChange={(v) =>
                  v &&
                  onFilters({
                    ...filters,
                    view: v === "model" ? "model" : undefined,
                  })
                }
                aria-label={t("prices.view.label")}
              >
                <ToggleGroupItem value="price" className="font-normal">
                  {t("prices.view.price")}
                </ToggleGroupItem>
                <ToggleGroupItem value="model" className="font-normal">
                  {t("prices.view.model")}
                </ToggleGroupItem>
              </ToggleGroup>
              <Select
                value={sort}
                onValueChange={(v) =>
                  onFilters({
                    ...filters,
                    sort: v === DEFAULT_SORT ? undefined : (v as Sort),
                  })
                }
              >
                <SelectTrigger
                  className="w-40"
                  aria-label={t("prices.sort.label")}
                >
                  <SelectValue />
                </SelectTrigger>
                <SelectContent align="end">
                  <SelectGroup>
                    {SORTS.map((s) => (
                      <SelectItem key={s} value={s}>
                        {t(`prices.sort.${s}`)}
                      </SelectItem>
                    ))}
                  </SelectGroup>
                </SelectContent>
              </Select>
            </div>
            <FilterPanel sections={sections} />
          </FilterRoot>
          <div className="rounded-md border bg-card" {...page.frame}>
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead className={showFrom("sm")}>
                    {t("prices.col.vendor")}
                  </TableHead>
                  <TableHead className="min-w-56">
                    {t("prices.col.model")}
                  </TableHead>
                  <TableHead className="text-right">
                    {t("prices.col.input")}
                  </TableHead>
                  <TableHead className={cn("text-right", showFrom("sm"))}>
                    {t("prices.col.output")}
                  </TableHead>
                  <TableHead className={cn("text-right", showFrom("md"))}>
                    {t("prices.col.cacheRead")}
                  </TableHead>
                  <TableHead className={cn("text-right", showFrom("lg"))}>
                    {t("prices.col.cacheWrite")}
                  </TableHead>
                  <TableHead className={showFrom("2xl")}>
                    {t("prices.col.extras")}
                  </TableHead>
                  <TableHead className="w-0 text-center">
                    {t("prices.col.capabilities")}
                  </TableHead>
                  <TableHead className={cn("text-right", showFrom("2xl"))}>
                    {t("prices.col.usage")}
                  </TableHead>
                  {canWrite && (
                    <TableHead className={cn("w-0", stickyEnd)}>
                      <span className="sr-only">{t("upstreams.actions")}</span>
                    </TableHead>
                  )}
                </TableRow>
              </TableHeader>
              <TableBody>
                {shown.length === 0 ? (
                  <TableRow>
                    <TableCell
                      colSpan={10}
                      className="h-24 text-center text-muted-foreground"
                    >
                      {t("prices.noMatch")}
                    </TableCell>
                  </TableRow>
                ) : (
                  rows.map((r) =>
                    r.kind === "group" ? (
                      <Fragment key={`g:${r.group.key}`}>
                        <PriceRow
                          price={r.group.lead}
                          usage={used.get(r.group.lead.model)}
                          canWrite={canWrite}
                          onEdit={setEditing}
                          onDelete={setDeleting}
                          inModelView
                          group={{
                            key: r.group.key,
                            prices: r.group.prices,
                            open: open.has(r.group.key),
                            onToggle: () => toggle(r.group.key),
                          }}
                        />
                        {open.has(r.group.key) &&
                          r.group.prices.map((p) => (
                            <PriceRow
                              key={p.model}
                              price={p}
                              usage={used.get(p.model)}
                              canWrite={canWrite}
                              onEdit={setEditing}
                              onDelete={setDeleting}
                              inModelView
                              nested
                            />
                          ))}
                      </Fragment>
                    ) : (
                      <PriceRow
                        key={r.price.model}
                        price={r.price}
                        usage={used.get(r.price.model)}
                        canWrite={canWrite}
                        onEdit={setEditing}
                        onDelete={setDeleting}
                        inModelView={byModel}
                      />
                    )
                  )
                )}
              </TableBody>
            </Table>
          </div>
          <Pager pages={page} />
        </div>
      )}
      {editing !== null && (
        <PriceDialog
          price={typeof editing === "string" ? undefined : editing}
          model={typeof editing === "string" ? editing : undefined}
          taken={custom}
          onClose={() => setEditing(null)}
        />
      )}
      <DeletePriceDialog price={deleting} onClose={() => setDeleting(null)} />
    </div>
  )
}

/**
 * Models upstreams serve, or that were asked for, with no price: billed
 * API keys are refused for them. A button in the header saying how many,
 * opening the list; each one opens the price editor.
 */
function Unpriced({
  models,
  canWrite,
  onPrice,
}: {
  models: string[]
  canWrite: boolean
  onPrice: (model: string) => void
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogTrigger asChild>
        <Button variant="outline">
          <TriangleAlert data-icon="inline-start" />
          {t("prices.unpriced")}
          <Badge variant="secondary" className="tabular-nums">
            {models.length}
          </Badge>
        </Button>
      </DialogTrigger>
      <DialogContent className="flex max-h-[min(36rem,85svh)] flex-col">
        <DialogHeader>
          <DialogTitle>
            {t("prices.missingTitle", { count: models.length })}
          </DialogTitle>
          <DialogDescription>{t("prices.missingHint")}</DialogDescription>
        </DialogHeader>
        <ItemGroup className="-mx-2 min-h-0 overflow-y-auto">
          {models.map((m) => (
            <Item key={m} size="sm">
              <ItemContent>
                <ItemTitle className="font-mono">{m}</ItemTitle>
              </ItemContent>
              {canWrite && (
                <ItemActions>
                  <Button
                    variant="outline"
                    size="sm"
                    onClick={() => {
                      setOpen(false)
                      onPrice(m)
                    }}
                  >
                    <Plus data-icon="inline-start" />
                    {t("prices.setPrice")}
                  </Button>
                </ItemActions>
              )}
            </Item>
          ))}
        </ItemGroup>
      </DialogContent>
    </Dialog>
  )
}

/** What else the model is priced for, as small badges. */

/** What the model can do, the first few as quiet badges; the rest, and
 * all of them, on hover. */

function DeletePriceDialog({
  price,
  onClose,
}: {
  price: ModelPrice | null
  onClose: () => void
}) {
  const { t } = useTranslation()
  const remove = useMutation({
    mutationFn: (p: ModelPrice) => deletePrice(p.model),
    onSuccess: async (_, p) => {
      toast.success(
        t(overrides(p) ? "prices.restored" : "prices.deleted", {
          model: p.model,
        })
      )
      onClose()
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  return (
    <AlertDialog open={price !== null} onOpenChange={(o) => !o && onClose()}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>
            {t(
              price && overrides(price)
                ? "prices.restoreTitle"
                : "prices.deleteTitle",
              { model: price?.model ?? "" }
            )}
          </AlertDialogTitle>
          <AlertDialogDescription>
            {t(
              price && overrides(price)
                ? "prices.restoreDescription"
                : "prices.deleteDescription"
            )}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
          <AlertDialogAction
            variant={price && overrides(price) ? "default" : "destructive"}
            disabled={remove.isPending}
            onClick={(ev) => {
              ev.preventDefault()
              if (price) remove.mutate(price)
            }}
          >
            {t(price && overrides(price) ? "prices.restore" : "common.delete")}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}
