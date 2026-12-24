import type { ReactNode } from "react"
import type { TFunction } from "i18next"

import type { ModelPrice, ModelPriceTableRow, Upstream } from "@/api/types"
import { vendorById } from "@/lib/vendors"
import { ChannelVendors } from "./channel-vendors"
import { compare, compareRelease, type Sort } from "./filters"
import { UnpricedModelRow } from "./model-price-table"
import { type GroupRow, PriceRow } from "./price-row"
import {
  type QuoteRow,
  supplierRow,
  supplierTokenPrice,
} from "./supplier-quotes"

export function channelModelPrice(row: ModelPriceTableRow, t: TFunction) {
  const { rates } = row
  const quote =
    rates.kind === "reference"
      ? supplierRow(
          rates.quote,
          rates.supplier,
          vendorById.get(rates.supplier)?.name ?? rates.supplier,
          `${rates.supplier}:${rates.quote.model}`,
          t
        )
      : undefined
  return {
    model: row.model,
    upstreamIds: row.upstream_ids,
    meta: {
      release_date: row.release_date ?? undefined,
      contextTokens: row.context_tokens ?? undefined,
    },
    price: rates.kind === "gateway" ? rates.price : undefined,
    quote,
    unmatched: rates.kind === "missing" && rates.unmatched,
    supplierState: rates.kind === "missing" ? rates.state : undefined,
  }
}

export type ChannelModelPrice = ReturnType<typeof channelModelPrice>

export function sortChannelModels<T extends ChannelModelPrice>(
  rows: T[],
  sort: Sort,
  t: TFunction,
  lang: string
) {
  const order = compare(sort, new Map())
  const fields = (row: T) => ({
    model: row.model,
    release_date: row.meta.release_date,
    input: tokenPrice(row.price, row.quote, "input", sort, t, lang),
    output: tokenPrice(row.price, row.quote, "output", sort, t, lang),
  })
  return rows
    .map((row) => ({
      row,
      rank: row.price ? 0 : row.quote ? 1 : 2,
      fields: fields(row),
    }))
    .sort((a, b) =>
      sort === "newest"
        ? compareRelease(a.fields, b.fields)
        : a.rank - b.rank || order(a.fields, b.fields)
    )
    .map(({ row }) => row)
}

function tokenPrice(
  price: ModelPrice | undefined,
  quote: QuoteRow | undefined,
  column: "input" | "output",
  sort: Sort,
  t: TFunction,
  lang: string
) {
  if (sort !== column) return null
  return (
    price?.[column] ??
    (quote ? supplierTokenPrice(quote, column, t, lang, "CNY") : null)
  )
}

const noop = () => {}

export function ChannelModelPriceRow({
  row,
  upstreams,
  alias,
  group,
  nested,
  inModelView,
  ...slots
}: {
  row: ChannelModelPrice
  upstreams: readonly Pick<Upstream, "base_url" | "models">[]
  alias?: string | null
  group?: GroupRow
  nested?: boolean
  inModelView?: boolean
  withheld?: boolean
  modelActions?: ReactNode
  end?: ReactNode
  actions?: ReactNode
}) {
  const shared = {
    ...slots,
    alias:
      alias ?? (row.quote?.model !== row.model ? row.quote?.model : undefined),
    vendorCell: <ChannelVendors model={row.model} upstreams={upstreams} />,
    upstreamModelMeta: row.meta,
  }
  return row.price ? (
    <PriceRow
      {...shared}
      price={row.price}
      group={group}
      nested={nested}
      inModelView={inModelView}
      canWrite={false}
      onEdit={noop}
      onDelete={noop}
    />
  ) : (
    <UnpricedModelRow
      {...shared}
      model={row.model}
      unmatched={row.unmatched}
      supplierState={row.supplierState}
      quote={row.quote}
    />
  )
}
