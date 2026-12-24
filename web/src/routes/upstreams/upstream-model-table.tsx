import { useMemo, useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { MoreHorizontal, Search, Trash2 } from "lucide-react"
import { useTranslation } from "react-i18next"

import { modelPriceTableQuery } from "@/api/prices"
import type { Upstream } from "@/api/types"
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
import { DEFAULT_SORT, SORTS, type Sort } from "@/routes/prices/filters"
import { ModelPriceTableHead } from "@/routes/prices/model-price-table"
import {
  channelModelPrice,
  ChannelModelPriceRow,
  sortChannelModels,
} from "@/routes/prices/channel-model-price"
import type { Health } from "./health"
import { DeleteModelDialog } from "./listing-sync"
import { TestButton, TestStatus, useModelTests } from "./model-tests"
import { ModelStatus, modelRows } from "./models-cell"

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
  const { t, i18n } = useTranslation()
  const prices = useQuery(modelPriceTableQuery("upstream", upstream.id))
  const [filter, setFilter] = useState("")
  const [sort, setSort] = useState<Sort>(DEFAULT_SORT)
  const [removing, setRemoving] = useState<string | null>(null)
  const tests = useModelTests(upstream)
  const canTest = canManage && upstream.key !== null
  const last = upstream.models.length <= 1
  const rows = useMemo(() => modelRows(upstream, health), [upstream, health])
  const items = useMemo(() => {
    const models = new Map(rows.map((row) => [row.model, row]))
    const query = filter.trim().toLowerCase()
    const visible = (prices.data?.rows ?? []).flatMap((entry) => {
      const row = models.get(entry.model)
      if (
        !row ||
        (query &&
          !row.model.toLowerCase().includes(query) &&
          !row.sentAs?.toLowerCase().includes(query))
      )
        return []
      return [{ ...channelModelPrice(entry, t), row }]
    })
    return sortChannelModels(visible, sort, t, i18n.language)
  }, [prices.data, rows, filter, sort, t, i18n.language])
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
          <div className="rounded-md border bg-card">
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
                  page.rows.map((item) => {
                    const { row } = item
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
                    return (
                      <ChannelModelPriceRow
                        key={row.model}
                        row={item}
                        upstreams={[upstream]}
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
