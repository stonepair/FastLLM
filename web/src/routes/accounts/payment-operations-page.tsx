import { useState } from "react"
import {
  keepPreviousData,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query"
import { Download } from "lucide-react"
import { useTranslation } from "react-i18next"

import {
  paymentCashCsvUrl,
  paymentCashQuery,
  paymentDetailQuery,
  paymentOperationsQuery,
  paymentOpsKey,
  resolveWalletRefund,
  type PaymentFilters,
} from "@/api/payment-operations"
import { refreshPaymentOrder, refundWalletOrder } from "@/api/wallet"
import type { PaymentOperationsDetail } from "@/api/types"
import { useCanWrite } from "@/app/can"
import { QueryResults } from "@/components/query-results"
import { PageHeader } from "@/components/page-header"
import { QueryError } from "@/components/query-error"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { LoadingBlock } from "@/components/ui/empty"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { dateTime, exactUsd, paymentAmount } from "@/lib/format"

const PAGE = 50
const EMPTY: PaymentFilters = {
  q: "",
  account: "",
  method: "",
  status: "",
  issue: "",
  offset: 0,
}
const METHODS = ["stripe", "alipay", "wxpay"] as const
const STATUSES = ["pending", "credited", "expired", "paid_uncredited"] as const

const isoDay = (time: number) => new Date(time).toISOString().slice(0, 10)
const dayStart = (day: string) => Date.parse(`${day}T00:00:00Z`) / 1000

export function PaymentOperationsPage() {
  const canOperate = useCanWrite("accounts")
  return canOperate ? <PaymentOperations /> : null
}

function PaymentOperations() {
  const { t, i18n } = useTranslation()
  const refundLabel = useRefundLabel()
  const [draft, setDraft] = useState(EMPTY)
  const [filters, setFilters] = useState(EMPTY)
  const [selected, setSelected] = useState("")
  const orders = useQuery({
    ...paymentOperationsQuery(filters),
    placeholderData: keepPreviousData,
  })
  const [fromDay, setFrom] = useState(() =>
    isoDay(Date.now() - 29 * 86_400_000)
  )
  const [toDay, setTo] = useState(() => isoDay(Date.now()))
  const from = dayStart(fromDay)
  const to = dayStart(toDay) + 86_400
  const validRange = Number.isFinite(from) && Number.isFinite(to) && from < to
  const cash = useQuery({
    ...paymentCashQuery(from, to),
    placeholderData: keepPreviousData,
  })
  const applyIssue = (issue: string) => {
    const next = filters.issue === issue ? "" : issue
    setDraft({ ...EMPTY, issue: next })
    setFilters({ ...EMPTY, issue: next })
  }
  const methodLabel = (method: string) =>
    METHODS.find((candidate) => candidate === method)
      ? t(`paymentOps.method.${method as (typeof METHODS)[number]}`)
      : method
  const statusLabel = (status: string) =>
    STATUSES.find((candidate) => candidate === status)
      ? t(`paymentOps.status.${status as (typeof STATUSES)[number]}`)
      : status

  return (
    <div className="flex flex-col gap-6">
      <PageHeader title={t("nav.payments")} />
      <section
        className="flex flex-col gap-3"
        aria-label={t("paymentOps.orders")}
      >
        {orders.isPending ? (
          <LoadingBlock className="h-8 w-64 max-w-full" />
        ) : (
          orders.data && (
            <div className="flex flex-wrap gap-2">
              <Button
                variant={
                  filters.issue === "paid_uncredited" ? "default" : "outline"
                }
                aria-pressed={filters.issue === "paid_uncredited"}
                onClick={() => applyIssue("paid_uncredited")}
              >
                {t("paymentOps.paidUncredited", {
                  count: orders.data.paid_uncredited,
                })}
              </Button>
              <Button
                variant={
                  filters.issue === "stale_refund" ? "default" : "outline"
                }
                aria-pressed={filters.issue === "stale_refund"}
                onClick={() => applyIssue("stale_refund")}
              >
                {t("paymentOps.staleRefunds", {
                  count: orders.data.stale_refunds,
                })}
              </Button>
            </div>
          )
        )}
        <form
          className="flex flex-wrap items-end gap-3"
          onSubmit={(event) => {
            event.preventDefault()
            setFilters({
              ...draft,
              q: draft.q.trim(),
              account: draft.account.trim(),
              offset: 0,
            })
          }}
        >
          <div className="flex min-w-48 flex-1 flex-col gap-1.5">
            <Label htmlFor="payment-search">
              {t("paymentOps.searchOrder")}
            </Label>
            <Input
              id="payment-search"
              maxLength={255}
              value={draft.q}
              onChange={(event) =>
                setDraft({ ...draft, q: event.target.value })
              }
            />
          </div>
          <div className="flex w-28 flex-col gap-1.5">
            <Label htmlFor="payment-account">{t("paymentOps.accountId")}</Label>
            <Input
              id="payment-account"
              inputMode="numeric"
              pattern="[0-9]*"
              value={draft.account}
              onChange={(event) =>
                setDraft({ ...draft, account: event.target.value })
              }
            />
          </div>
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="payment-method">{t("paymentOps.channel")}</Label>
            <Select
              value={draft.method || "all"}
              onValueChange={(method) =>
                setDraft({ ...draft, method: method === "all" ? "" : method })
              }
            >
              <SelectTrigger id="payment-method">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="all">{t("paymentOps.all")}</SelectItem>
                {METHODS.map((method) => (
                  <SelectItem key={method} value={method}>
                    {methodLabel(method)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="payment-status">{t("wallet.status")}</Label>
            <Select
              value={draft.status || "all"}
              onValueChange={(status) =>
                setDraft({ ...draft, status: status === "all" ? "" : status })
              }
            >
              <SelectTrigger id="payment-status">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="all">{t("paymentOps.all")}</SelectItem>
                {STATUSES.map((status) => (
                  <SelectItem key={status} value={status}>
                    {statusLabel(status)}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
          </div>
          <Button type="submit">{t("common.search")}</Button>
        </form>
        {orders.error ? (
          <QueryError error={orders.error} retry={orders.refetch} />
        ) : (
          <QueryResults
            pending={orders.isPlaceholderData}
            className="flex flex-col gap-3"
          >
            <div className="overflow-x-auto rounded-panel border">
              <Table>
                <TableHeader>
                  <TableRow>
                    <TableHead>{t("paymentOps.orderId")}</TableHead>
                    <TableHead>{t("paymentOps.account")}</TableHead>
                    <TableHead>{t("paymentOps.channel")}</TableHead>
                    <TableHead>{t("wallet.orderAmount")}</TableHead>
                    <TableHead>{t("wallet.status")}</TableHead>
                    <TableHead>{t("paymentOps.refund")}</TableHead>
                    <TableHead>{t("paymentOps.created")}</TableHead>
                  </TableRow>
                </TableHeader>
                <TableBody>
                  {orders.data?.orders.map((row) => (
                    <TableRow key={row.id}>
                      <TableCell>
                        <button
                          type="button"
                          className="font-mono text-xs text-primary underline-offset-4 hover:underline"
                          onClick={() => setSelected(row.id)}
                        >
                          {row.id}
                        </button>
                      </TableCell>
                      <TableCell>
                        {row.account_name ?? row.account_id}
                      </TableCell>
                      <TableCell>{methodLabel(row.method)}</TableCell>
                      <TableCell className="tabular-nums">
                        {paymentAmount(
                          row.amount_cents,
                          row.currency,
                          i18n.language
                        )}
                      </TableCell>
                      <TableCell>{statusLabel(row.status)}</TableCell>
                      <TableCell>{refundLabel(row.refund_status)}</TableCell>
                      <TableCell>{dateTime(row.created_at * 1000)}</TableCell>
                    </TableRow>
                  ))}
                  {(orders.isPending || orders.data.orders.length === 0) && (
                    <TableRow>
                      <TableCell
                        colSpan={7}
                        className="py-8 text-center text-muted-foreground"
                      >
                        {t(
                          orders.isPending
                            ? "common.loading"
                            : "paymentOps.noOrders"
                        )}
                      </TableCell>
                    </TableRow>
                  )}
                </TableBody>
              </Table>
            </div>
            <div className="flex justify-end gap-2">
              <Button
                size="sm"
                variant="outline"
                disabled={filters.offset === 0}
                onClick={() =>
                  setFilters({
                    ...filters,
                    offset: Math.max(0, filters.offset - PAGE),
                  })
                }
              >
                {t("pager.previous")}
              </Button>
              <Button
                size="sm"
                variant="outline"
                disabled={!orders.data?.has_more}
                onClick={() =>
                  setFilters({ ...filters, offset: filters.offset + PAGE })
                }
              >
                {t("pager.next")}
              </Button>
            </div>
          </QueryResults>
        )}
      </section>
      <section className="flex flex-col gap-3">
        <h2 className="text-base font-medium">{t("paymentOps.cash")}</h2>
        <div className="flex flex-wrap items-end gap-3">
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="cash-from">{t("paymentOps.from")}</Label>
            <Input
              id="cash-from"
              type="date"
              value={fromDay}
              onChange={(event) => setFrom(event.target.value)}
            />
          </div>
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="cash-to">{t("paymentOps.to")}</Label>
            <Input
              id="cash-to"
              type="date"
              value={toDay}
              onChange={(event) => setTo(event.target.value)}
            />
          </div>
          {validRange && (
            <Button variant="outline" asChild>
              <a href={paymentCashCsvUrl(from, to)} download>
                <Download data-icon="inline-start" />
                {t("paymentOps.export")}
              </a>
            </Button>
          )}
        </div>
        {!validRange ? (
          <p className="text-sm text-muted-foreground">
            {t("paymentOps.invalidRange")}
          </p>
        ) : cash.error ? (
          <QueryError error={cash.error} retry={cash.refetch} />
        ) : (
          <QueryResults
            pending={cash.isPlaceholderData}
            className="overflow-x-auto rounded-panel border"
          >
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>{t("paymentOps.currency")}</TableHead>
                  <TableHead>{t("paymentOps.collected")}</TableHead>
                  <TableHead>{t("paymentOps.refunded")}</TableHead>
                  <TableHead>{t("paymentOps.pendingOrders")}</TableHead>
                  <TableHead>{t("paymentOps.pendingRefunds")}</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {cash.data?.map((row) => (
                  <TableRow key={row.currency} className="tabular-nums">
                    <TableCell>{row.currency.toUpperCase()}</TableCell>
                    <TableCell>
                      {paymentAmount(
                        row.collected_cents,
                        row.currency,
                        i18n.language
                      )}
                    </TableCell>
                    <TableCell>
                      {paymentAmount(
                        row.refunded_cents,
                        row.currency,
                        i18n.language
                      )}
                    </TableCell>
                    <TableCell>{row.pending_orders}</TableCell>
                    <TableCell>{row.pending_refunds}</TableCell>
                  </TableRow>
                ))}
                {(cash.isPending || cash.data.length === 0) && (
                  <TableRow>
                    <TableCell
                      colSpan={5}
                      className="py-8 text-center text-muted-foreground"
                    >
                      {t(
                        cash.isPending ? "common.loading" : "paymentOps.noCash"
                      )}
                    </TableCell>
                  </TableRow>
                )}
              </TableBody>
            </Table>
          </QueryResults>
        )}
      </section>
      <OrderDetail
        id={selected}
        close={() => setSelected("")}
        methodLabel={methodLabel}
        statusLabel={statusLabel}
      />
    </div>
  )
}

function useRefundLabel() {
  const { t } = useTranslation()
  return (status: string | null): string => {
    switch (status) {
      case "pending":
        return t("paymentOps.refundStatus.pending")
      case "succeeded":
        return t("paymentOps.refundStatus.succeeded")
      case "failed":
        return t("paymentOps.refundStatus.failed")
      default:
        return status ?? "—"
    }
  }
}

function OrderDetail({
  id,
  close,
  methodLabel,
  statusLabel,
}: {
  id: string
  close: () => void
  methodLabel: (method: string) => string
  statusLabel: (status: string) => string
}) {
  const { t } = useTranslation()
  const detail = useQuery(paymentDetailQuery(id))
  return (
    <Dialog
      open={!!id}
      onOpenChange={(open) => {
        if (!open) close()
      }}
    >
      <DialogContent className="max-h-[90dvh] overflow-y-auto">
        <DialogHeader>
          <DialogTitle>{t("paymentOps.orderDetail")}</DialogTitle>
          <DialogDescription className="font-mono text-xs break-all">
            {id}
          </DialogDescription>
        </DialogHeader>
        {detail.error ? (
          <QueryError error={detail.error} retry={detail.refetch} />
        ) : detail.isPending ? (
          <LoadingBlock className="h-36 w-full" />
        ) : (
          <OrderActions
            key={id}
            detail={detail.data}
            methodLabel={methodLabel}
            statusLabel={statusLabel}
          />
        )}
      </DialogContent>
    </Dialog>
  )
}

function OrderActions({
  detail,
  methodLabel,
  statusLabel,
}: {
  detail: PaymentOperationsDetail
  methodLabel: (method: string) => string
  statusLabel: (status: string) => string
}) {
  const { t, i18n } = useTranslation()
  const refundLabel = useRefundLabel()
  const order = detail.order
  const cache = useQueryClient()
  const [confirm, setConfirm] = useState(false)
  const stripe = order.method === "stripe"
  const [resolution, setResolution] = useState(stripe ? "failed" : "")
  const [evidence, setEvidence] = useState("")
  const action = useMutation({
    mutationFn: (kind: "refresh" | "refund" | "resolve") => {
      if (kind === "refresh")
        return refreshPaymentOrder(order.account_id, order.id, true)
      if (kind === "refund")
        return refundWalletOrder(order.account_id, order.id)
      return resolveWalletRefund(
        order.account_id,
        order.id,
        resolution === "succeeded" ? "succeeded" : "failed",
        evidence.trim()
      )
    },
    onSettled: () => {
      setConfirm(false)
      return cache.invalidateQueries({ queryKey: paymentOpsKey })
    },
  })
  const cash = paymentAmount(order.amount_cents, order.currency, i18n.language)
  const credit = exactUsd(order.credit_amount, i18n.language)
  const time = (value: number | null) =>
    value == null ? "—" : dateTime(value * 1000)
  const fields = [
    [
      t("paymentOps.account"),
      `${order.account_name ?? "—"} · ${order.account_id}`,
    ],
    [t("paymentOps.channel"), methodLabel(order.method)],
    [t("wallet.packageName"), order.package_name ?? "—"],
    [t("wallet.orderAmount"), cash],
    [t("wallet.packageCredit"), credit],
    [t("wallet.status"), statusLabel(order.status)],
    [t("paymentOps.providerReference"), order.provider_reference ?? "—"],
    [t("paymentOps.created"), time(order.created_at)],
    [t("paymentOps.expires"), time(order.expires_at)],
    [t("paymentOps.confirmed"), time(order.confirmed_at)],
    [t("paymentOps.credited"), time(order.credited_at)],
    [t("paymentOps.refund"), refundLabel(order.refund_status)],
  ]
  if (order.refund_status)
    fields.push(
      [t("paymentOps.refundReference"), order.refund_reference ?? "—"],
      [t("paymentOps.refundRequested"), time(order.refund_created_at)],
      [t("paymentOps.refundResolved"), time(order.refund_resolved_at)]
    )
  if (order.refund_evidence)
    fields.push([t("paymentOps.evidence"), order.refund_evidence])
  return (
    <div className="flex flex-col gap-4">
      <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-2 text-sm">
        {fields.map(([label, value]) => (
          <div key={label} className="contents">
            <dt className="text-muted-foreground">{label}</dt>
            <dd className="break-all">{value}</dd>
          </div>
        ))}
      </dl>
      {action.error && <QueryError error={action.error} />}
      <div className="flex flex-wrap gap-2">
        {detail.can_refresh && (
          <Button
            variant="outline"
            disabled={action.isPending}
            onClick={() => action.mutate("refresh")}
          >
            {t("wallet.refreshOrder")}
          </Button>
        )}
        {detail.can_check_refund && (
          <Button
            variant="outline"
            disabled={action.isPending}
            onClick={() => action.mutate("refund")}
          >
            {t("wallet.checkRefund")}
          </Button>
        )}
        {detail.can_refund && !confirm && (
          <Button
            variant="outline"
            disabled={action.isPending}
            onClick={() => setConfirm(true)}
          >
            {t("wallet.refundOrder")}
          </Button>
        )}
      </div>
      {confirm && detail.can_refund && (
        <div className="flex flex-col gap-2 rounded-md border p-3">
          <p className="text-sm">
            {t("paymentOps.confirmRefund", { cash, credit })}
          </p>
          <div className="flex justify-end gap-2">
            <Button
              variant="outline"
              disabled={action.isPending}
              onClick={() => setConfirm(false)}
            >
              {t("common.cancel")}
            </Button>
            <Button
              variant="destructive"
              disabled={action.isPending}
              onClick={() => action.mutate("refund")}
            >
              {t("wallet.confirmRefund")}
            </Button>
          </div>
        </div>
      )}
      {detail.can_resolve_refund && (
        <form
          className="flex flex-col gap-2 rounded-md border p-3"
          onSubmit={(event) => {
            event.preventDefault()
            if (resolution && evidence.trim()) action.mutate("resolve")
          }}
        >
          <h3 className="text-sm font-medium">{t("paymentOps.resolve")}</h3>
          <p className="text-sm text-muted-foreground">
            {t(
              stripe ? "paymentOps.releaseStripeHelp" : "paymentOps.resolveHelp"
            )}
          </p>
          {!stripe && (
            <>
              <Label htmlFor="refund-resolution">
                {t("paymentOps.refund")}
              </Label>
              <Select
                value={resolution}
                onValueChange={setResolution}
                disabled={action.isPending}
              >
                <SelectTrigger id="refund-resolution">
                  <SelectValue placeholder={t("paymentOps.selectResult")} />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="succeeded">
                    {t("paymentOps.refundStatus.succeeded")}
                  </SelectItem>
                  <SelectItem value="failed">
                    {t("paymentOps.refundStatus.failed")}
                  </SelectItem>
                </SelectContent>
              </Select>
            </>
          )}
          <Label htmlFor="refund-evidence">{t("paymentOps.evidence")}</Label>
          <Input
            id="refund-evidence"
            value={evidence}
            maxLength={240}
            required
            disabled={action.isPending}
            onChange={(event) => setEvidence(event.target.value)}
          />
          <Button
            type="submit"
            className="self-end"
            disabled={action.isPending || !resolution || !evidence.trim()}
          >
            {t(
              stripe ? "paymentOps.releaseStripe" : "paymentOps.saveResolution"
            )}
          </Button>
        </form>
      )}
    </div>
  )
}
