import { Fragment, useEffect, useMemo, useState } from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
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
  type SellerKey,
  SORTS,
  type Sort,
  activeCount,
  compare,
  groupByModel,
  matchesPriceFields,
  priceFilterFields,
  overrides,
  sourceOf,
} from "./filters"
import { PriceDialog } from "./price-dialog"
import { PriceCatalogControls } from "./price-catalog-controls"
import { stickyEnd } from "@/components/responsive"
import { cn } from "@/lib/utils"
import { PriceRow, CapabilityIcon } from "./price-row"
import {
  supplierTokenPrice,
  supplierFilterFields,
  SupplierPriceRow,
  supplierRows,
  useSupplierNames,
  useSupplierQuotes,
  type QuoteRow,
} from "./supplier-quotes"

type Item =
  | { kind: "price"; price: ModelPrice }
  | { kind: "group"; group: ModelGroup }
  | { kind: "supplier"; row: QuoteRow }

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
  const { t, i18n } = useTranslation()
  const canWrite = useCanWrite("prices")
  const prices = useQuery(pricesQuery)
  const catalog = useQuery({
    ...priceCatalogQuery,
    refetchInterval: (query) =>
      query.state.data?.active === null ? 5000 : false,
  })
  const queryClient = useQueryClient()
  const version = catalog.data?.active?.version
  useEffect(() => {
    if (version) {
      void queryClient.invalidateQueries({
        queryKey: pricesQuery.queryKey,
        exact: true,
      })
    }
  }, [queryClient, version])
  const usage = useQuery(modelUsageQuery(24))
  const upstreams = useQuery(upstreamsQuery)
  const [editing, setEditing] = useState<ModelPrice | string | null>(null)
  const [deleting, setDeleting] = useState<ModelPrice | null>(null)

  const all = useMemo(() => prices.data ?? [], [prices.data])
  const priced = useMemo(() => new Set(all.map((p) => p.model)), [all])
  const configured = useMemo(
    () =>
      new Set(
        (upstreams.data ?? []).flatMap((c) => c.models.map((m) => m.model))
      ),
    [upstreams.data]
  )
  const customPrices = useMemo(
    () =>
      new Set(all.filter((p) => sourceOf(p) !== "builtin").map((p) => p.model)),
    [all]
  )
  // Models with a price of the administrator's own: a new price for
  // one of these would be a duplicate.
  const custom = useMemo(
    () =>
      new Set(all.filter((p) => sourceOf(p) === "custom").map((p) => p.model)),
    [all]
  )
  // Models upstreams serve, or that were asked for, without a price.
  const missing = useMemo(() => {
    const asked = (usage.data ?? []).map((u) => u.model)
    return [...new Set([...configured, ...asked])]
      .filter((m) => !priced.has(m))
      .sort()
  }, [configured, usage.data, priced])

  const requests = useMemo(
    () =>
      new Map((usage.data ?? []).map((u) => [u.model, u.requests] as const)),
    [usage.data]
  )

  const supplierNames = useSupplierNames()
  const selectedSuppliers = [
    ...(filters.provider ?? []),
    ...(filters.vendor ?? []).filter((id) =>
      Object.hasOwn(supplierNames.data ?? {}, id)
    ),
  ]
  const supplierQuotes = useSupplierQuotes(selectedSuppliers)
  const supplierCatalog = useMemo(
    () => supplierQuotes.data ?? {},
    [supplierQuotes.data]
  )
  const catalogRows = useMemo(
    () => supplierRows(supplierCatalog, t),
    [supplierCatalog, t]
  )

  const facets = useMemo(() => {
    const fields = [
      ...all.map(priceFilterFields),
      ...catalogRows.map(supplierFilterFields),
    ]
    const vendors = {
      maker: new Map<string, number>(),
      provider: new Map<string, number>(),
    }
    for (const id of Object.keys(supplierNames.data ?? {})) {
      vendors.provider.set(id, 0)
    }
    const capabilities = new Map<string, number>()
    for (const row of fields) {
      const counts = vendors[row.seller]
      if (!counts.has(row.vendor)) counts.set(row.vendor, 0)
      if (matchesPriceFields(row, filters, row.seller)) {
        counts.set(row.vendor, (counts.get(row.vendor) ?? 0) + 1)
      }
      if (matchesPriceFields(row, filters, "capability")) {
        for (const cap of row.capabilities)
          capabilities.set(cap, (capabilities.get(cap) ?? 0) + 1)
      }
    }
    const vendorOptions = (seller: SellerKey) =>
      [...vendors[seller]]
        .map(([id, count]) => {
          const vendor = vendorById.get(id)
          const label =
            (seller === "provider"
              ? (supplierNames.data?.[id] ?? supplierCatalog[id]?.name)
              : undefined) ??
            vendor?.name ??
            t("upstreams.filter.otherVendor")
          return {
            value: id,
            label,
            count:
              seller === "provider" &&
              Object.hasOwn(supplierNames.data ?? {}, id) &&
              !supplierCatalog[id]
                ? undefined
                : count,
            icon: (
              <VendorIcon
                name={label}
                vendor={vendor}
                size="sm"
                className="border-0 bg-transparent"
              />
            ),
          }
        })
        .sort(
          (a, b) =>
            a.label.localeCompare(b.label, i18n.language) ||
            a.value.localeCompare(b.value)
        )
    return {
      maker: vendorOptions("maker"),
      provider: vendorOptions("provider"),
      capability: CAPABILITIES.map((c) => ({
        value: c,
        label: t(`prices.capability.${c}`),
        icon: <CapabilityIcon capability={c} />,
        count: capabilities.get(c) ?? 0,
      })),
    }
  }, [
    all,
    catalogRows,
    filters,
    i18n.language,
    supplierCatalog,
    supplierNames.data,
    t,
  ])

  const sort: Sort = filters.sort ?? DEFAULT_SORT
  const shown = useMemo(
    () =>
      all
        .filter((p) => matchesPriceFields(priceFilterFields(p), filters))
        .sort(compare(sort, requests)),
    [all, filters, requests, sort]
  )
  const byModel = filters.view === "model"
  const hasActions = canWrite && shown.length > 0
  const items = useMemo<Item[]>(() => {
    const billing: Exclude<Item, { kind: "supplier" }>[] = byModel
      ? groupByModel(shown).map((group) =>
          group.prices.length > 1
            ? { kind: "group", group }
            : { kind: "price", price: group.lead }
        )
      : shown.map((price) => ({ kind: "price", price }))
    const suppliers = catalogRows.filter((row) =>
      matchesPriceFields(supplierFilterFields(row), filters)
    )
    if (!suppliers.length) return billing
    const order = compare(sort, requests)
    const ranked = [
      ...billing.map((item) => {
        const price =
          item.kind === "price"
            ? item.price
            : item.group.prices.reduce((first, price) =>
                order(first, price) <= 0 ? first : price
              )
        return { item, price }
      }),
      ...suppliers.map((row) => ({
        item: { kind: "supplier", row } as const,
        price: {
          model: row.model,
          release_date: row.release_date,
          input:
            sort === "input"
              ? supplierTokenPrice(row, "input", t, i18n.language)
              : null,
          output:
            sort === "output"
              ? supplierTokenPrice(row, "output", t, i18n.language)
              : null,
          usageModel: null,
        },
      })),
    ]
    return ranked
      .sort((a, b) => order(a.price, b.price))
      .map(({ item }) => item)
  }, [byModel, filters, i18n.language, requests, shown, sort, catalogRows, t])
  const [open, setOpen] = useState<Set<string>>(new Set())
  const page = usePages(items, "prices")
  const rows = page.rows
  const toggle = (key: string) =>
    setOpen((o) => {
      const next = new Set(o)
      if (!next.delete(key)) next.add(key)
      return next
    })
  const selected = (key: FilterKey) =>
    new Set([
      ...(filters[key] ?? []),
      ...(key === "capability"
        ? []
        : facets[key]
            .filter(({ value }) => filters.vendor?.includes(value))
            .map(({ value }) => value)),
    ])
  const set = (key: FilterKey, values: Set<string>) => {
    const value = values.size ? [...values] : undefined
    if (key === "capability" || !filters.vendor?.length) {
      onFilters({ ...filters, [key]: value })
      return
    }
    const other = key === "maker" ? "provider" : "maker"
    const previous = selected(other)
    onFilters({
      ...filters,
      vendor: undefined,
      [other]: previous.size ? [...previous] : undefined,
      [key]: value,
    })
  }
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
  const sections = [
    {
      ...section("maker", t("prices.filter.maker"), facets.maker),
      fold: false,
    },
    section("provider", t("prices.filter.provider"), facets.provider),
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
        description={t("prices.description")}
        actions={
          (missing.length > 0 || catalog.data || canWrite) && (
            <div className="flex flex-wrap items-center gap-2">
              {missing.length > 0 && (
                <Unpriced
                  models={missing}
                  canWrite={canWrite}
                  onPrice={setEditing}
                />
              )}
              {catalog.data && (
                <PriceCatalogControls
                  catalog={catalog.data}
                  canWrite={canWrite}
                  configured={configured}
                  customPrices={customPrices}
                />
              )}
              {create}
            </div>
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
              <div className="ml-auto flex flex-wrap items-center gap-2">
                <ToggleGroup
                  type="single"
                  variant="outline"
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
            </div>
            <FilterPanel sections={sections} />
          </FilterRoot>
          {supplierQuotes.error && (
            <QueryError
              error={supplierQuotes.error}
              retry={supplierQuotes.refetch}
            />
          )}
          {supplierNames.error && (
            <QueryError
              error={supplierNames.error}
              retry={supplierNames.refetch}
            />
          )}
          {all.length === 0 &&
            catalogRows.length === 0 &&
            !supplierQuotes.isLoading && (
              <Empty className="border">
                <EmptyHeader>
                  <EmptyMedia variant="icon">
                    <CircleDollarSign />
                  </EmptyMedia>
                  <EmptyTitle>{t("prices.emptyTitle")}</EmptyTitle>
                  <EmptyDescription>
                    {t("prices.emptyDescription")}
                  </EmptyDescription>
                </EmptyHeader>
              </Empty>
            )}
          <div
            className="rounded-md border bg-card"
            hidden={
              all.length === 0 &&
              catalogRows.length === 0 &&
              !supplierQuotes.isLoading
            }
          >
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>{t("prices.col.vendor")}</TableHead>
                  <TableHead className="min-w-56">
                    {t("prices.col.model")}
                  </TableHead>
                  <TableHead className="w-0">
                    {t("prices.col.capabilities")}
                  </TableHead>
                  <TableHead>{t("prices.col.input")}</TableHead>
                  <TableHead>{t("prices.col.output")}</TableHead>
                  <TableHead>{t("prices.col.cacheRead")}</TableHead>
                  <TableHead>{t("prices.col.cacheWrite")}</TableHead>
                  <TableHead>{t("prices.col.extras")}</TableHead>
                  {hasActions && (
                    <TableHead className={cn("w-0", stickyEnd)}>
                      <span className="sr-only">{t("upstreams.actions")}</span>
                    </TableHead>
                  )}
                </TableRow>
              </TableHeader>
              <TableBody>
                {items.length === 0 ? (
                  <TableRow>
                    <TableCell
                      colSpan={hasActions ? 9 : 8}
                      className="h-24 text-center text-muted-foreground"
                    >
                      {supplierQuotes.isLoading ? (
                        <Skeleton className="h-8 w-full" />
                      ) : (
                        t("prices.noMatch")
                      )}
                    </TableCell>
                  </TableRow>
                ) : (
                  rows.map((r) =>
                    r.kind === "supplier" ? (
                      <SupplierPriceRow
                        key={r.row.key}
                        row={r.row}
                        hasActions={hasActions}
                      />
                    ) : r.kind === "group" ? (
                      <Fragment key={`g:${r.group.key}`}>
                        <PriceRow
                          price={r.group.lead}
                          canWrite={hasActions}
                          showPriceEvidence={false}
                          onEdit={setEditing}
                          onDelete={setDeleting}
                          allColumns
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
                              canWrite={hasActions}
                              showPriceEvidence={false}
                              onEdit={setEditing}
                              onDelete={setDeleting}
                              allColumns
                              inModelView
                              nested
                            />
                          ))}
                      </Fragment>
                    ) : (
                      <PriceRow
                        key={r.price.model}
                        price={r.price}
                        canWrite={hasActions}
                        showPriceEvidence={false}
                        onEdit={setEditing}
                        onDelete={setDeleting}
                        allColumns
                        inModelView={byModel}
                      />
                    )
                  )
                )}
              </TableBody>
            </Table>
          </div>
          {items.length > 0 && <Pager pages={page} />}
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
