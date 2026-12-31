import { useState } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import { useTranslation } from "react-i18next"

import { redeemCode, walletQuery } from "@/api/wallet"
import { QueryError } from "@/components/query-error"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { ListState } from "@/components/ui/empty"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { dateTime, exactUsd } from "@/lib/format"
import { PaymentOrders } from "./payment-orders"

export function WalletSection({
  account,
  enabled,
  returnedOrder,
}: {
  account: number
  enabled: boolean
  returnedOrder?: string
}) {
  const { t, i18n } = useTranslation()
  const history = useQuery(walletQuery(account))
  const [code, setCode] = useState("")
  const redeem = useMutation({
    gcTime: 0,
    mutationFn: (value: string) => redeemCode(account, value),
    onSuccess: () => setCode(""),
  })

  return (
    <section className="flex flex-col gap-3">
      <h2 className="text-base font-medium">{t("wallet.title")}</h2>
      <PaymentOrders
        account={account}
        canPay={enabled}
        returnedOrder={returnedOrder}
      />
      {enabled && (
        <form
          className="flex flex-col gap-2"
          onSubmit={(event) => {
            event.preventDefault()
            if (code.trim()) redeem.mutate(code.trim())
          }}
        >
          <Label htmlFor="wallet-code">{t("wallet.code")}</Label>
          <div className="flex max-w-lg gap-2">
            <Input
              id="wallet-code"
              value={code}
              onChange={(event) => setCode(event.target.value)}
              autoComplete="off"
              autoCapitalize="none"
              spellCheck={false}
              maxLength={96}
              disabled={redeem.isPending}
            />
            <Button type="submit" disabled={!code.trim() || redeem.isPending}>
              {t("wallet.redeem")}
            </Button>
          </div>
          {redeem.error && <QueryError error={redeem.error} />}
          {redeem.data && !redeem.isPending && (
            <p role="status" className="text-sm text-success">
              {t("wallet.credited", {
                amount: exactUsd(redeem.data.amount, i18n.language),
              })}
            </p>
          )}
        </form>
      )}
      {history.error ? (
        <QueryError error={history.error} retry={history.refetch} />
      ) : history.isPending || history.data.length === 0 ? (
        <ListState
          loading={history.isPending}
          className="min-h-16 border-0 p-2 text-sm text-muted-foreground"
        >
          {t("wallet.noEntries")}
        </ListState>
      ) : (
        <div className="overflow-x-auto rounded-panel border">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>{t("wallet.time")}</TableHead>
                <TableHead>{t("wallet.source")}</TableHead>
                <TableHead className="text-end">{t("wallet.amount")}</TableHead>
                <TableHead className="text-end">
                  {t("wallet.balanceAfter")}
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {history.data.map((entry) => (
                <TableRow key={entry.id}>
                  <TableCell>{dateTime(entry.created_at * 1000)}</TableCell>
                  <TableCell>
                    {entry.source === "payment"
                      ? t("wallet.onlineTopUp")
                      : entry.source === "redeem_code"
                        ? t("wallet.code")
                        : entry.source === "refund_hold"
                          ? t("wallet.refundDebit")
                          : entry.source === "refund_release"
                            ? t("wallet.refundRelease")
                            : t("wallet.manual")}
                  </TableCell>
                  <TableCell className="text-end tabular-nums">
                    {exactUsd(entry.amount, i18n.language)}
                  </TableCell>
                  <TableCell className="text-end tabular-nums">
                    {exactUsd(entry.balance_after, i18n.language)}
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      )}
    </section>
  )
}
