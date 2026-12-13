import { queryOptions } from "@tanstack/react-query"

import { api, href } from "@/api/client"
import { changes, keys } from "@/api/keys"
import type {
  PaymentCashSummary,
  PaymentOperationsDetail,
  PaymentOperationsPage,
  PaymentOrderView,
} from "@/api/types"

export type PaymentFilters = {
  q: string
  account: string
  method: string
  status: string
  issue: string
  offset: number
}

export const paymentOpsKey = ["payment-operations"] as const

export function paymentOperationsQuery(filters: PaymentFilters) {
  const query = new URLSearchParams()
  for (const [key, value] of Object.entries(filters)) {
    if (value) query.set(key, String(value))
  }
  return queryOptions({
    queryKey: [...paymentOpsKey, "orders", filters],
    queryFn: ({ signal }) =>
      api<PaymentOperationsPage>(`/payments/orders?${query}`, { signal }),
    refetchInterval: 30_000,
  })
}

export const paymentDetailQuery = (id: string) =>
  queryOptions({
    queryKey: [...paymentOpsKey, "detail", id],
    queryFn: ({ signal }) =>
      api<PaymentOperationsDetail>(
        `/payments/orders/${encodeURIComponent(id)}`,
        { signal }
      ),
    enabled: !!id,
    refetchInterval: 15_000,
  })

export const paymentCashQuery = (from: number, to: number) =>
  queryOptions({
    queryKey: [...paymentOpsKey, "cash", from, to],
    queryFn: ({ signal }) =>
      api<PaymentCashSummary[]>(`/payments/cash?from=${from}&to=${to}`, {
        signal,
      }),
    enabled: Number.isFinite(from) && Number.isFinite(to) && from < to,
    refetchInterval: 30_000,
  })

export const paymentCashCsvUrl = (from: number, to: number) =>
  href("/payments/cash", { from, to, format: "csv" })

export const resolveWalletRefund = (
  account: number,
  order: string,
  status: "succeeded" | "failed",
  evidence: string
) =>
  changes(
    api<PaymentOrderView>(
      `/users/${account}/payment-orders/${encodeURIComponent(order)}/refund/resolve`,
      { method: "POST", body: { status, evidence } }
    ),
    paymentOpsKey,
    keys.users.all
  )
