import { queryOptions } from "@tanstack/react-query"

import { api } from "./client"
import { changes, keys } from "./keys"
import type {
  CreditCode,
  CreatePaymentOrder,
  OrderList,
  PaymentOrderView,
  SubscriptionView,
  IssueCodesRequest,
  IssuedCreditCode,
  TopUpPackageView,
  TopUpPackageRequest,
  WalletEntry,
} from "./types"

export const walletQuery = (account: number) =>
  queryOptions({
    queryKey: keys.portal.wallet(account),
    queryFn: ({ signal }) =>
      api<WalletEntry[]>("/portal/wallet", { account, signal }),
  })

export const redeemCode = (account: number, code: string) =>
  changes(
    api<WalletEntry>("/portal/wallet/redeem", {
      account,
      method: "POST",
      body: { code },
    }),
    keys.portal.wallet(account),
    keys.portal.account
  )

export const redeemCodesQuery = queryOptions({
  queryKey: keys.redeemCodes,
  queryFn: ({ signal }) => api<CreditCode[]>("/redeem-codes", { signal }),
})

export const issueCodes = (body: IssueCodesRequest) =>
  changes(
    api<IssuedCreditCode[]>("/redeem-codes", { method: "POST", body }),
    keys.redeemCodes
  )

export const revokeCode = (id: string) =>
  changes(
    api<void>(`/redeem-codes/${encodeURIComponent(id)}`, { method: "DELETE" }),
    keys.redeemCodes
  )

function orderPath(account: number, platform: boolean) {
  return platform ? `/users/${account}/payment-orders` : "/portal/wallet/orders"
}

export const paymentOrdersQuery = (
  account: number,
  platform: boolean,
  returnedOrder?: string
) =>
  queryOptions({
    queryKey: platform
      ? keys.users.paymentOrders(account)
      : keys.portal.paymentOrders(account),
    queryFn: ({ signal }) =>
      api<OrderList>(orderPath(account, platform), {
        account: platform ? undefined : account,
        signal,
      }),
    refetchInterval: ({ state }) => {
      if (platform) return false
      const orders = state.data?.orders ?? []
      const now = Date.now() / 1000
      const waiting = (order: PaymentOrderView) =>
        order.status === "paid_uncredited" ||
        order.refund_status === "pending" ||
        (order.status === "pending" && order.expires_at > now)
      if (orders.some((order) => order.id === returnedOrder && waiting(order)))
        return 5_000
      return orders.some(waiting) ? 15_000 : false
    },
  })

export const createPaymentOrder = (account: number, body: CreatePaymentOrder) =>
  changes(
    api<PaymentOrderView>("/portal/wallet/orders", {
      account,
      method: "POST",
      body,
    }),
    keys.portal.paymentOrders(account)
  )

export const refreshPaymentOrder = (
  account: number,
  order: string,
  platform: boolean
) =>
  changes(
    api<PaymentOrderView>(
      `${orderPath(account, platform)}/${encodeURIComponent(order)}/refresh`,
      {
        account: platform ? undefined : account,
        method: "POST",
      }
    ),
    ...(platform
      ? [keys.users.all]
      : [
          keys.portal.paymentOrders(account),
          keys.portal.wallet(account),
          keys.portal.account,
        ])
  )

export const cancelWalletSubscription = (
  account: number,
  order: string,
  platform: boolean
) =>
  changes(
    api<SubscriptionView>(
      `${orderPath(account, platform)}/${encodeURIComponent(order)}/cancel`,
      { account: platform ? undefined : account, method: "POST" }
    ),
    platform
      ? keys.users.paymentOrders(account)
      : keys.portal.paymentOrders(account)
  )

export const refundWalletOrder = (account: number, order: string) =>
  changes(
    api<PaymentOrderView>(
      `${orderPath(account, true)}/${encodeURIComponent(order)}/refund`,
      { method: "POST" }
    ),
    keys.users.all
  )

export const topUpPackagesQuery = queryOptions({
  queryKey: keys.topUpPackages,
  queryFn: ({ signal }) =>
    api<TopUpPackageView[]>("/top-up-packages", { signal }),
})

export const saveTopUpPackage = (
  input: TopUpPackageRequest,
  existing?: TopUpPackageView
) =>
  changes(
    existing
      ? api<TopUpPackageView>(
          `/top-up-packages/${encodeURIComponent(existing.id)}`,
          {
            method: "PUT",
            body: { revision: existing.revision, package: input },
          }
        )
      : api<TopUpPackageView>("/top-up-packages", {
          method: "POST",
          body: input,
        }),
    keys.topUpPackages
  )
