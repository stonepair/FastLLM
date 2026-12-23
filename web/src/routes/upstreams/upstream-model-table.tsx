import { useMemo, useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { MoreHorizontal, Search, Trash2 } from "lucide-react"
import { useTranslation } from "react-i18next"

import { pricesQuery } from "@/api/prices"
import type { ModelPrice, Upstream } from "@/api/types"
import { CopyText } from "@/components/copy-text"
import { Pager, usePages } from "@/components/pager"
import { QueryError } from "@/components/query-error"
import { TitleHelp } from "@/components/title-help"
import { Button } from "@/components/ui/button"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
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
import {
  compare,
  DEFAULT_SORT,
  SORTS,
  type Sort,
} from "@/routes/prices/filters"
import {
  ModelPriceTableHead,
  UnpricedModelRow,
} from "@/routes/prices/model-price-table"
import { matchesChannelPrice } from "@/routes/prices/channel-prices"
import { ChannelVendors } from "@/routes/prices/channel-vendors"
import { PriceRow } from "@/routes/prices/price-row"
import type { Health } from "./health"
import { DeleteModelDialog } from "./listing-sync"
import { TestButton, TestStatus, useModelTests } from "./model-tests"
import { ModelStatus, modelRows, type ModelRow } from "./models-cell"

const noop = () => {}

export function UpstreamModelTable({
  upstream,
  health,
  now,
  canManage,
}: {
  upstream: Upstream
  health: Health
  now: number
  canManage: boolean
}) {
  const { t } = useTranslation()
  const prices = useQuery(pricesQuery)
  const [filter, setFilter] = useState("")
  const [sort, setSort] = useState<Sort>(DEFAULT_SORT)
  const [removing, setRemoving] = useState<string | null>(null)
  const tests = useModelTests(upstream)
  const canTest = canManage && upstream.key !== null
  const last = upstream.models.length <= 1
  const rows = useMemo(() => modelRows(upstream, health), [upstream, health])
  const items = useMemo(() => {
    const byName = new Map(
      (prices.data ?? []).map((price) => [price.model, price])
    )
    const query = filter.trim().toLowerCase()
    const priced: { row: ModelRow; price: ModelPrice; unmatched?: never }[] = []
    const unpriced: { row: ModelRow; price: undefined; unmatched: boolean }[] =
      []
    for (const row of rows) {
      const price = byName.get(row.model)
      if (
        query &&
        !row.model.toLowerCase().includes(query) &&
        !row.sentAs?.toLowerCase().includes(query)
      )
        continue
      if (price && matchesChannelPrice(price, [upstream]))
        priced.push({ row, price })
      else
        unpriced.push({ row, price: undefined, unmatched: price !== undefined })
    }
    const priceOrder = compare(sort, new Map())
    priced.sort((a, b) => priceOrder(a.price, b.price))
    return [...priced, ...unpriced]
  }, [prices.data, rows, filter, sort, upstream])
  const page = usePages(items, "upstream-models")

  return (
    <div className="flex min-w-0 flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2">
        <div className="relative w-full sm:w-64">
          <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
          <Input
            className="h-8 pl-8"
            placeholder={t("prices.searchPlaceholder")}
            aria-label={t("common.search")}
            value={filter}
            onChange={(e) => {
              setFilter(e.target.value)
              page.setPage(0)
            }}
          />
        </div>
        <Select
          value={sort}
          onValueChange={(v) => {
            setSort(v as Sort)
            page.setPage(0)
          }}
        >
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
      {prices.error ? (
        <QueryError error={prices.error} retry={prices.refetch} />
      ) : prices.isPending ? (
        <Skeleton className="h-36 w-full" />
      ) : (
        <>
          <div className="rounded-md border bg-card" {...page.frame}>
            <Table>
              <ModelPriceTableHead
                vendorLabel={t("groupModels.col.channelVendor")}
                end={
                  <span className="inline-flex items-center gap-1.5">
                    {t("upstreamDetail.modelStatus")}
                    <TitleHelp label={t("upstreamDetail.modelsRule")}>
                      <ul className="flex list-disc flex-col gap-1 pl-4">
                        <li>{t("upstreams.models.rule")}</li>
                        <li>{t("upstreams.models.untried")}</li>
                        <li>{t("upstreamDetail.modelPriceHint")}</li>
                      </ul>
                    </TitleHelp>
                  </span>
                }
                actions={canManage ? t("upstreams.actions") : undefined}
                modelClassName="min-w-28 @lg/main:min-w-56"
              />
              <TableBody>
                {items.length === 0 ? (
                  <TableRow>
                    <TableCell
                      colSpan={canManage ? 10 : 9}
                      className="h-24 text-center text-muted-foreground"
                    >
                      {t("prices.noMatch")}
                    </TableCell>
                  </TableRow>
                ) : (
                  page.rows.map(({ row, price, unmatched }) => {
                    const test = tests.row(row.model)
                    const end = (
                      <span className="flex justify-end">
                        {test.state === "idle" ? (
                          <ModelStatus row={row} now={now} />
                        ) : (
                          <TestStatus row={test} />
                        )}
                      </span>
                    )
                    const actions = (
                      <CopyText
                        text={row.model}
                        label={t("common.copyModel")}
                      />
                    )
                    const rowActions = canManage ? (
                      <div className="flex items-center justify-end gap-1">
                        {canTest && (
                          <TestButton
                            tests={tests}
                            model={row.model}
                            label={t("upstreamDetail.modelTest")}
                          />
                        )}
                        <DropdownMenu modal={false}>
                          <DropdownMenuTrigger asChild>
                            <Button
                              type="button"
                              variant="ghost"
                              size="icon-sm"
                              aria-label={t("upstreamDetail.modelActions", {
                                model: row.model,
                              })}
                            >
                              <MoreHorizontal />
                            </Button>
                          </DropdownMenuTrigger>
                          <DropdownMenuContent align="end">
                            <DropdownMenuItem
                              variant="destructive"
                              disabled={last}
                              onSelect={() => setRemoving(row.model)}
                            >
                              <Trash2 />
                              {t("upstreams.models.remove")}
                            </DropdownMenuItem>
                            {last && (
                              <DropdownMenuLabel className="max-w-48 text-xs font-normal whitespace-normal text-muted-foreground">
                                {t("upstreams.models.deleteLast")}
                              </DropdownMenuLabel>
                            )}
                          </DropdownMenuContent>
                        </DropdownMenu>
                      </div>
                    ) : undefined
                    return price ? (
                      <PriceRow
                        key={row.model}
                        price={price}
                        vendorCell={<ChannelVendors upstreams={[upstream]} />}
                        canWrite={false}
                        onEdit={noop}
                        onDelete={noop}
                        alias={row.sentAs}
                        modelActions={actions}
                        end={end}
                        actions={rowActions}
                      />
                    ) : (
                      <UnpricedModelRow
                        key={row.model}
                        model={row.model}
                        unmatched={unmatched}
                        vendorCell={<ChannelVendors upstreams={[upstream]} />}
                        alias={row.sentAs}
                        modelActions={actions}
                        end={end}
                        actions={rowActions}
                      />
                    )
                  })
                )}
              </TableBody>
            </Table>
          </div>
          <Pager pages={page} />
        </>
      )}
      {removing !== null && (
        <DeleteModelDialog
          upstream={upstream}
          model={removing}
          onClose={() => setRemoving(null)}
        />
      )}
    </div>
  )
}
