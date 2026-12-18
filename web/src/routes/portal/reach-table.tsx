/**
 * What an API key would pay, model by model: the price ratio and the
 * resulting token prices. Read from the gateway as it routes and bills
 * now, so nobody has to work it out from groups and ratios.
 */

import { useMemo, useState } from "react"
import { Search } from "lucide-react"
import { useTranslation } from "react-i18next"

import { RatioBadge } from "@/components/ratio-badge"
import { showFrom } from "@/components/responsive"
import { Input } from "@/components/ui/input"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { cn } from "@/lib/utils"
import { perMillion } from "@/routes/prices/price-row"

/** One model's row. */
export type ReachRow = {
  model: string
  ratio: number
  ratio_max: number
  input: number | null
  output: number | null
}

/** Rows shown before the list asks for a search. */
const SHOWN = 50

export function ReachTable({
  rows,
  empty,
  hint,
  compact = true,
}: {
  rows: ReachRow[]
  /** Said when there are no rows at all. */
  empty: string
  hint?: string
  /** A shorter preview in the API key editor. */
  compact?: boolean
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const [q, setQ] = useState("")
  const shown = useMemo(() => {
    const f = q.trim().toLowerCase()
    return f ? rows.filter((r) => r.model.toLowerCase().includes(f)) : rows
  }, [rows, q])
  const limit = compact && !q ? SHOWN : undefined
  const priceColumn = compact ? showFrom("sm") : undefined
  if (rows.length === 0)
    return <p className="text-sm text-muted-foreground">{empty}</p>
  return (
    <div className="flex flex-col gap-2">
      {rows.length > 8 && (
        <div className="relative w-full sm:w-64">
          <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
          <Input
            className="h-8 pl-8"
            placeholder={t("reach.search")}
            aria-label={t("reach.search")}
            value={q}
            onChange={(e) => setQ(e.target.value)}
          />
        </div>
      )}
      <div className="max-h-[28rem] overflow-y-auto rounded-md border">
        <Table>
          <TableHeader>
            <TableRow>
              <TableHead>{t("reach.model")}</TableHead>
              <TableHead>{t("reach.ratio")}</TableHead>
              <TableHead className={cn("text-right", priceColumn)}>
                {t("reach.input")}
              </TableHead>
              <TableHead className={cn("text-right", priceColumn)}>
                {t("reach.output")}
              </TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {shown.length === 0 ? (
              <TableRow>
                <TableCell
                  colSpan={4}
                  className="h-16 text-center text-muted-foreground"
                >
                  {t("reach.noMatch")}
                </TableCell>
              </TableRow>
            ) : (
              shown.slice(0, limit).map((r) => (
                <TableRow key={r.model}>
                  <TableCell className="font-mono text-sm">{r.model}</TableCell>
                  <TableCell>
                    <span className="flex items-center gap-1">
                      <RatioBadge ppm={r.ratio} />
                      {r.ratio_max !== r.ratio && (
                        <>
                          <span className="text-xs text-muted-foreground">
                            –
                          </span>
                          <RatioBadge ppm={r.ratio_max} />
                        </>
                      )}
                    </span>
                  </TableCell>
                  {r.input === null ? (
                    <TableCell
                      colSpan={2}
                      className={cn(
                        "text-right text-sm text-warning",
                        priceColumn
                      )}
                    >
                      {t("reach.unpriced")}
                    </TableCell>
                  ) : (
                    <>
                      <TableCell
                        className={cn(
                          "text-right text-sm tabular-nums",
                          priceColumn
                        )}
                      >
                        {perMillion(r.input, lang)}
                      </TableCell>
                      <TableCell
                        className={cn(
                          "text-right text-sm tabular-nums",
                          priceColumn
                        )}
                      >
                        {perMillion(r.output, lang)}
                      </TableCell>
                    </>
                  )}
                </TableRow>
              ))
            )}
          </TableBody>
        </Table>
      </div>
      <p className="text-xs text-muted-foreground">
        {hint ?? t("reach.hint")}
        {limit !== undefined && shown.length > limit && (
          <> {t("reach.more", { count: shown.length - limit })}</>
        )}
      </p>
    </div>
  )
}
