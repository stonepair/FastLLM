import { useEffect, useRef, useState } from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { useTranslation } from "react-i18next"

import {
  cancelWalletSubscription,
  createPaymentOrder,
  paymentOrdersQuery,
  refreshPaymentOrder,
  refundWalletOrder,
} from "@/api/wallet"
import { keys } from "@/api/keys"
import type { CreatePaymentOrder, PaymentOrderView } from "@/api/types"
import { CopyText } from "@/components/copy-text"
import { QueryError } from "@/components/query-error"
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
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { Skeleton } from "@/components/ui/skeleton"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { dateTime, exactUsd, paymentAmount } from "@/lib/format"
import { micro } from "@/lib/money"

const DECIMAL_CENTS = /^\d+(\.\d{1,2})?$/

function newRequestId() {
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), (value) =>
    value.toString(16).padStart(2, "0")
  ).join("")
}

export function PaymentOrders({
  account,
  platform = false,
  canPay = false,
  returnedOrder,
}: {
  account: number
  platform?: boolean
  canPay?: boolean
  returnedOrder?: string
}) {
  const { t, i18n } = useTranslation()
  const cache = useQueryClient()
  const checkoutKey = `fastllm.wallet.checkout.${account}`
  const [lastCheckout] = useState(() =>
    platform ? undefined : (sessionStorage.getItem(checkoutKey) ?? undefined)
  )
  const focusedOrder = returnedOrder ?? lastCheckout
  const list = useQuery(paymentOrdersQuery(account, platform, focusedOrder))
  const focusedRow = useRef<HTMLTableRowElement>(null)
  const checkedReturn = useRef<string | undefined>(undefined)
  const seenWalletActivity = useRef<string | undefined>(undefined)
  const [amount, setAmount] = useState("")
  const [refundOrder, setRefundOrder] = useState<PaymentOrderView | null>(null)
  const request = useRef<{ selection: string; id: string } | null>(null)
  const create = useMutation({
    mutationFn: (body: CreatePaymentOrder) => createPaymentOrder(account, body),
    onSuccess: (order) => {
      request.current = null
      setAmount("")
      if (order.checkout_url) {
        sessionStorage.setItem(checkoutKey, order.id)
        window.location.assign(order.checkout_url)
      }
    },
    onError: () => {
      void list.refetch()
    },
  })
  function pay(selection: Omit<CreatePaymentOrder, "request_id">) {
    const key = JSON.stringify(selection)
    if (request.current?.selection !== key) {
      request.current = { selection: key, id: newRequestId() }
    }
    create.mutate({ ...selection, request_id: request.current.id })
  }
  const refresh = useMutation({
    mutationFn: (id: string) => refreshPaymentOrder(account, id, platform),
  })
  const cancel = useMutation({
    mutationFn: (id: string) => cancelWalletSubscription(account, id, platform),
  })
  const refund = useMutation({
    mutationFn: (id: string) => refundWalletOrder(account, id),
    onSuccess: () => setRefundOrder(null),
    onError: () => {
      void cache.invalidateQueries({ queryKey: keys.users.all })
    },
  })
  const returned = list.data?.orders.find((order) => order.id === focusedOrder)
  const shouldCheckReturn =
    !!returned &&
    list.data?.methods.includes(returned.payment_method) &&
    (returned.status === "pending" ||
      returned.status === "paid_uncredited" ||
      (returned.status === "expired" && returned.payment_method !== "stripe"))
  const refreshOrder = refresh.mutate
  useEffect(() => {
    if (!platform && lastCheckout) sessionStorage.removeItem(checkoutKey)
  }, [checkoutKey, lastCheckout, platform])
  useEffect(() => {
    if (
      !focusedOrder ||
      !focusedRow.current ||
      checkedReturn.current === focusedOrder
    )
      return
    checkedReturn.current = focusedOrder
    focusedRow.current.focus({ preventScroll: true })
    focusedRow.current.scrollIntoView({ block: "nearest" })
    if (shouldCheckReturn) refreshOrder(focusedOrder)
  }, [focusedOrder, refreshOrder, returned?.id, shouldCheckReturn])
  const walletActivity = list.data?.orders
    .filter(
      (order) => order.credited_at !== null || order.refund_status !== null
    )
    .map((order) => `${order.id}:${order.credited_at}:${order.refund_status}`)
    .join("|")
  const returnedWithCredit = returned?.credited_at != null
  useEffect(() => {
    if (platform || walletActivity === undefined) return
    const previous = seenWalletActivity.current
    seenWalletActivity.current = walletActivity
    if (
      previous === walletActivity ||
      (previous === undefined && !returnedWithCredit)
    )
      return
    void cache.invalidateQueries({ queryKey: keys.portal.wallet(account) })
    void cache.invalidateQueries({ queryKey: keys.portal.account })
  }, [account, cache, platform, returnedWithCredit, walletActivity])
  const cents = DECIMAL_CENTS.test(amount.trim()) ? micro(amount) / 10_000 : 0
  const valid =
    Number.isSafeInteger(cents) && cents >= 50 && cents <= 99_999_999

  if (!list.data && list.error)
    return <QueryError error={list.error} retry={list.refetch} />
  if (!list.data) return <Skeleton className="h-12 w-full" />
  const { orders, enabled, methods, packages, passes, subscriptions } =
    list.data
  const stripeEnabled = methods.includes("stripe")
  const cnyMethods = methods.filter(
    (method) => method === "alipay" || method === "wxpay"
  )
  if (
    !passes.length &&
    !orders.length &&
    !subscriptions.length &&
    (platform || !canPay || (!stripeEnabled && !packages.length))
  )
    return null
  return (
    <section className="flex flex-col gap-3">
      {enabled && canPay && !platform && packages.length > 0 && (
        <div className="flex flex-col gap-2">
          <h3 className="text-sm font-medium">{t("wallet.packages")}</h3>
          <ul className="divide-y rounded-md border">
            {packages.map((offer) => {
              const cnyPrice =
                !offer.auto_renew && cnyMethods.length
                  ? offer.price_cny_cents
                  : null
              const price = [
                stripeEnabled &&
                  paymentAmount(offer.price_cents, "USD", i18n.language),
                cnyPrice != null &&
                  paymentAmount(cnyPrice, "CNY", i18n.language),
              ]
                .filter(Boolean)
                .join(" / ")
              const packageChoice = { id: offer.id, revision: offer.revision }
              return (
                <li
                  key={offer.id}
                  className="flex flex-wrap items-center justify-between gap-2 px-3 py-2.5"
                >
                  <div className="min-w-0">
                    <p className="text-sm font-medium break-words">
                      {offer.name}
                    </p>
                    <p className="text-sm text-muted-foreground">
                      {t(
                        offer.valid_days == null
                          ? "wallet.packageOffer"
                          : "wallet.passOffer",
                        {
                          days: offer.valid_days ?? 0,
                          price,
                          credit: exactUsd(offer.credit_amount, i18n.language),
                        }
                      )}
                    </p>
                    {offer.quota_reset && (
                      <p className="text-sm text-muted-foreground">
                        {t(
                          offer.quota_reset === "day"
                            ? "wallet.resetDay"
                            : "wallet.resetMonth"
                        )}
                      </p>
                    )}
                    {offer.auto_renew && offer.valid_days !== null && (
                      <p className="text-sm text-muted-foreground">
                        {t("wallet.renewalTerms", {
                          days: offer.valid_days,
                          price: exactUsd(
                            offer.price_cents * 10_000,
                            i18n.language
                          ),
                        })}
                      </p>
                    )}
                    {offer.valid_days !== null && (
                      <p className="text-sm text-muted-foreground">
                        {t(
                          offer.wallet_fallback
                            ? "wallet.walletFallback"
                            : "wallet.stopWhenUsed"
                        )}
                      </p>
                    )}
                  </div>
                  <div className="flex flex-wrap gap-2">
                    {stripeEnabled && (
                      <Button
                        size="sm"
                        variant="outline"
                        disabled={create.isPending}
                        onClick={() => pay({ package: packageChoice })}
                      >
                        {t(
                          offer.auto_renew ? "wallet.subscribe" : "wallet.pay"
                        )}
                      </Button>
                    )}
                    {cnyPrice != null &&
                      cnyMethods.map((method) => (
                        <Button
                          key={method}
                          size="sm"
                          variant="outline"
                          disabled={create.isPending}
                          onClick={() =>
                            pay({ package: packageChoice, method })
                          }
                        >
                          {t(
                            method === "alipay"
                              ? "wallet.alipay"
                              : "wallet.wechatPay"
                          )}
                        </Button>
                      ))}
                  </div>
                </li>
              )
            })}
          </ul>
        </div>
      )}
      {stripeEnabled && canPay && !platform && (
        <form
          className="flex flex-col gap-2"
          onSubmit={(event) => {
            event.preventDefault()
            if (!valid) return
            pay({ amount_cents: cents })
          }}
        >
          <Label htmlFor="wallet-payment-amount">
            {t("wallet.paymentAmount")}
          </Label>
          <div className="flex max-w-lg gap-2">
            <Input
              id="wallet-payment-amount"
              inputMode="decimal"
              value={amount}
              onChange={(event) => setAmount(event.target.value)}
              disabled={create.isPending}
            />
            <Button type="submit" disabled={!valid || create.isPending}>
              {t("wallet.pay")}
            </Button>
          </div>
        </form>
      )}
      {create.error && <QueryError error={create.error} />}
      {refresh.error && <QueryError error={refresh.error} />}
      {cancel.error && <QueryError error={cancel.error} />}
      {!refundOrder && refund.error && <QueryError error={refund.error} />}
      {subscriptions.length > 0 && (
        <div className="flex flex-col gap-2">
          <h3 className="text-sm font-medium">{t("wallet.subscriptions")}</h3>
          <div className="overflow-x-auto rounded-md border">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>{t("wallet.packageName")}</TableHead>
                  <TableHead>{t("wallet.paidThrough")}</TableHead>
                  <TableHead>{t("wallet.status")}</TableHead>
                  <TableHead />
                </TableRow>
              </TableHeader>
              <TableBody>
                {subscriptions.map((sub) => {
                  const ended =
                    sub.status === "canceled" ||
                    sub.status === "incomplete_expired"
                  const failed =
                    sub.failed_since !== null ||
                    sub.status === "past_due" ||
                    sub.status === "unpaid"
                  return (
                    <TableRow key={sub.order_id}>
                      <TableCell>
                        {sub.package_name}
                        <span className="block text-muted-foreground">
                          {t("wallet.renewalPrice", {
                            days: sub.valid_days,
                            price: exactUsd(
                              sub.amount_cents * 10_000,
                              i18n.language
                            ),
                          })}
                        </span>
                      </TableCell>
                      <TableCell>
                        {sub.paid_through > 0
                          ? dateTime(sub.paid_through * 1000)
                          : "—"}
                      </TableCell>
                      <TableCell>
                        {ended
                          ? t("wallet.subscriptionEnded")
                          : sub.cancel_at_period_end
                            ? t("wallet.subscriptionEnding")
                            : failed
                              ? t("wallet.renewalFailed")
                              : sub.status === "active"
                                ? t("wallet.autoRenew")
                                : t("wallet.subscriptionPending")}
                      </TableCell>
                      <TableCell>
                        <div className="flex justify-end gap-2">
                          {stripeEnabled && (
                            <Button
                              size="sm"
                              variant="ghost"
                              disabled={refresh.isPending}
                              onClick={() => refresh.mutate(sub.order_id)}
                            >
                              {t("wallet.refreshOrder")}
                            </Button>
                          )}
                          {stripeEnabled &&
                            (canPay || platform) &&
                            !ended &&
                            !sub.cancel_at_period_end && (
                              <Button
                                size="sm"
                                variant="outline"
                                disabled={cancel.isPending}
                                onClick={() => cancel.mutate(sub.order_id)}
                              >
                                {t("wallet.cancelRenewal")}
                              </Button>
                            )}
                        </div>
                      </TableCell>
                    </TableRow>
                  )
                })}
              </TableBody>
            </Table>
          </div>
        </div>
      )}
      {passes.length > 0 && (
        <div className="flex flex-col gap-2">
          <h3 className="text-sm font-medium">{t("wallet.usagePasses")}</h3>
          <div className="overflow-x-auto rounded-md border">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>{t("wallet.packageName")}</TableHead>
                  <TableHead>{t("wallet.remainingCredit")}</TableHead>
                  <TableHead>{t("wallet.expiryLabel")}</TableHead>
                  <TableHead>{t("wallet.status")}</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {passes.map((pass) => {
                  const expired = pass.expires_at * 1000 <= list.dataUpdatedAt
                  const upcoming = pass.starts_at * 1000 > list.dataUpdatedAt
                  return (
                    <TableRow key={pass.id}>
                      <TableCell>
                        {pass.name}
                        {upcoming && (
                          <span className="block text-muted-foreground">
                            {t("wallet.passStarts", {
                              time: dateTime(pass.starts_at * 1000),
                            })}
                          </span>
                        )}
                        {pass.next_reset_at && (
                          <span className="block text-muted-foreground">
                            {t("wallet.nextReset", {
                              time: dateTime(pass.next_reset_at * 1000),
                            })}
                          </span>
                        )}
                      </TableCell>
                      <TableCell className="tabular-nums">
                        {exactUsd(
                          expired || upcoming ? 0 : pass.remaining,
                          i18n.language
                        )}
                      </TableCell>
                      <TableCell>{dateTime(pass.expires_at * 1000)}</TableCell>
                      <TableCell>
                        {t(
                          expired
                            ? "wallet.expired"
                            : upcoming
                              ? "wallet.passUpcoming"
                              : pass.remaining
                                ? "wallet.available"
                                : "wallet.exhausted"
                        )}
                      </TableCell>
                    </TableRow>
                  )
                })}
              </TableBody>
            </Table>
          </div>
        </div>
      )}
      {orders.length > 0 && (
        <div className="flex flex-col gap-2">
          <h3 className="text-sm font-medium">{t("wallet.paymentOrders")}</h3>
          <div className="overflow-x-auto rounded-md border">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>{t("wallet.orderNumber")}</TableHead>
                  <TableHead>{t("wallet.time")}</TableHead>
                  <TableHead>{t("wallet.orderAmount")}</TableHead>
                  <TableHead>{t("wallet.packageCredit")}</TableHead>
                  <TableHead>{t("wallet.status")}</TableHead>
                  <TableHead />
                </TableRow>
              </TableHeader>
              <TableBody>
                {orders.map((order) => (
                  <TableRow
                    key={order.id}
                    ref={order.id === focusedOrder ? focusedRow : undefined}
                    tabIndex={order.id === focusedOrder ? -1 : undefined}
                    data-state={
                      order.id === focusedOrder ? "selected" : undefined
                    }
                  >
                    <TableCell className="font-mono text-xs">
                      <span className="inline-flex items-center gap-1">
                        {order.id}
                        <CopyText
                          text={order.id}
                          label={t("wallet.copyOrder")}
                          className="opacity-100"
                        />
                      </span>
                      {order.package_name && (
                        <span className="block font-sans text-muted-foreground">
                          {order.package_name}
                        </span>
                      )}
                      {order.payment_method !== "stripe" && (
                        <span className="block font-sans text-muted-foreground">
                          {t(
                            order.payment_method === "alipay"
                              ? "wallet.alipay"
                              : "wallet.wechatPay"
                          )}
                        </span>
                      )}
                    </TableCell>
                    <TableCell>{dateTime(order.created_at * 1000)}</TableCell>
                    <TableCell className="tabular-nums">
                      {paymentAmount(
                        order.amount_cents,
                        order.currency.toUpperCase(),
                        i18n.language
                      )}
                    </TableCell>
                    <TableCell className="tabular-nums">
                      {exactUsd(order.credit_amount, i18n.language)}
                    </TableCell>
                    <TableCell
                      aria-live={
                        order.id === focusedOrder ? "polite" : undefined
                      }
                    >
                      {order.refund_status === "pending"
                        ? t("wallet.refundPending")
                        : order.refund_status === "succeeded"
                          ? t("wallet.refunded")
                          : order.refund_status === "failed"
                            ? t("wallet.refundFailed")
                            : order.status === "credited"
                              ? t("wallet.paymentCredited")
                              : order.status === "paid_uncredited"
                                ? t("wallet.paidUncredited")
                                : order.status === "expired"
                                  ? t("wallet.expired")
                                  : t("wallet.paymentPending")}
                    </TableCell>
                    <TableCell>
                      <div className="flex justify-end gap-2">
                        {platform && order.can_refund && (
                          <Button
                            size="sm"
                            variant="outline"
                            disabled={refund.isPending}
                            onClick={() => {
                              refund.reset()
                              setRefundOrder(order)
                            }}
                          >
                            {t("wallet.refundOrder")}
                          </Button>
                        )}
                        {platform &&
                          order.payment_method === "stripe" &&
                          stripeEnabled &&
                          order.refund_status === "pending" && (
                            <Button
                              size="sm"
                              variant="ghost"
                              disabled={refund.isPending}
                              onClick={() => refund.mutate(order.id)}
                            >
                              {t("wallet.checkRefund")}
                            </Button>
                          )}
                        {order.checkout_url && canPay && (
                          <Button size="sm" variant="outline" asChild>
                            <a
                              href={order.checkout_url}
                              onClick={() =>
                                sessionStorage.setItem(checkoutKey, order.id)
                              }
                            >
                              {t("wallet.resumePayment")}
                            </a>
                          </Button>
                        )}
                        {methods.includes(order.payment_method) &&
                          (order.status === "pending" ||
                            order.status === "paid_uncredited" ||
                            (order.status === "expired" &&
                              order.payment_method !== "stripe")) &&
                          !subscriptions.some(
                            (sub) => sub.order_id === order.id
                          ) && (
                            <Button
                              size="sm"
                              variant="ghost"
                              disabled={refresh.isPending}
                              onClick={() => refresh.mutate(order.id)}
                            >
                              {t("wallet.refreshOrder")}
                            </Button>
                          )}
                      </div>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </div>
          {!platform &&
            orders.some(
              (order) =>
                order.status === "paid_uncredited" ||
                order.status === "pending" ||
                order.refund_status === "failed"
            ) && (
              <p className="text-sm text-muted-foreground">
                {t("wallet.paymentSupport")}
              </p>
            )}
        </div>
      )}
      <AlertDialog
        open={refundOrder !== null}
        onOpenChange={(open) => {
          if (!open && !refund.isPending) setRefundOrder(null)
        }}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t("wallet.refundOrder")}</AlertDialogTitle>
            <AlertDialogDescription>
              {refundOrder &&
                t("wallet.refundDescription", {
                  amount: paymentAmount(
                    refundOrder.amount_cents,
                    refundOrder.currency,
                    i18n.language
                  ),
                  credit: exactUsd(refundOrder.credit_amount, i18n.language),
                })}
            </AlertDialogDescription>
          </AlertDialogHeader>
          {refund.error && <QueryError error={refund.error} />}
          <AlertDialogFooter>
            <AlertDialogCancel disabled={refund.isPending}>
              {t("common.cancel")}
            </AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              disabled={refund.isPending}
              onClick={(event) => {
                event.preventDefault()
                if (refundOrder) refund.mutate(refundOrder.id)
              }}
            >
              {t("wallet.confirmRefund")}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  )
}
