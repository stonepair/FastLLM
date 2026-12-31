import { useState } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import { useTranslation } from "react-i18next"

import { issueCodes, redeemCodesQuery, revokeCode } from "@/api/wallet"
import type { CreditCode } from "@/api/types"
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
import { MONEY, micro } from "@/lib/money"

export function RedeemCodesSection() {
  const { t, i18n } = useTranslation()
  const codes = useQuery(redeemCodesQuery)
  const issue = useMutation({ mutationFn: issueCodes, gcTime: 0 })
  const revoke = useMutation({ mutationFn: revokeCode })
  const [amount, setAmount] = useState("")
  const [count, setCount] = useState("1")
  const [expires, setExpires] = useState("")
  const [selected, setSelected] = useState<CreditCode | null>(null)
  const value = MONEY.test(amount.trim()) ? micro(amount) : 0
  const quantity = Number(count)
  const valid =
    Number.isSafeInteger(value) &&
    value > 0 &&
    Number.isInteger(quantity) &&
    quantity >= 1 &&
    quantity <= 100

  return (
    <section className="flex flex-col gap-4 rounded-md border p-4">
      <h2 className="text-base font-medium">{t("wallet.codes")}</h2>
      <form
        className="flex flex-wrap items-end gap-3"
        onSubmit={(event) => {
          event.preventDefault()
          if (!valid) return
          issue.mutate({
            amount: value,
            count: quantity,
            expires_at: expires
              ? Math.floor(new Date(expires).getTime() / 1000)
              : null,
          })
        }}
      >
        <div className="flex flex-col gap-2">
          <Label htmlFor="credit-amount">{t("wallet.amountUsd")}</Label>
          <Input
            id="credit-amount"
            inputMode="decimal"
            value={amount}
            onChange={(e) => setAmount(e.target.value)}
          />
        </div>
        <div className="flex flex-col gap-2">
          <Label htmlFor="credit-count">{t("wallet.count")}</Label>
          <Input
            id="credit-count"
            type="number"
            min={1}
            max={100}
            value={count}
            onChange={(e) => setCount(e.target.value)}
            className="w-24"
          />
        </div>
        <div className="flex flex-col gap-2">
          <Label htmlFor="credit-expiry">{t("wallet.expiry")}</Label>
          <Input
            id="credit-expiry"
            type="datetime-local"
            value={expires}
            onChange={(e) => setExpires(e.target.value)}
          />
        </div>
        <Button type="submit" disabled={!valid || issue.isPending}>
          {t("wallet.issue")}
        </Button>
      </form>
      {issue.error && <QueryError error={issue.error} />}
      {issue.data && (
        <div className="flex flex-col gap-2">
          <div className="flex items-center gap-2">
            <p className="text-sm text-muted-foreground">
              {t("wallet.copyBeforeLeaving")}
            </p>
            <CopyText
              className="opacity-100"
              text={issue.data.map((code) => code.secret).join("\n")}
              label={t("wallet.copyAll")}
            />
          </div>
          <ul className="max-h-56 divide-y overflow-auto rounded-md border">
            {issue.data.map((code) => (
              <li
                key={code.record.id}
                className="group flex items-center gap-2 px-3 py-2"
              >
                <code className="min-w-0 break-all">{code.secret}</code>
                <CopyText text={code.secret} label={t("wallet.copyCode")} />
              </li>
            ))}
          </ul>
        </div>
      )}
      {revoke.error && !selected && <QueryError error={revoke.error} />}
      {codes.error ? (
        <QueryError error={codes.error} retry={codes.refetch} />
      ) : codes.isPending || codes.data.length === 0 ? (
        <ListState
          loading={codes.isPending}
          className="min-h-16 border-0 p-2 text-sm text-muted-foreground"
        >
          {t("wallet.noCodes")}
        </ListState>
      ) : (
        <div className="max-h-80 overflow-auto rounded-panel border">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>{t("wallet.code")}</TableHead>
                <TableHead>{t("wallet.amount")}</TableHead>
                <TableHead>{t("wallet.expiryLabel")}</TableHead>
                <TableHead>{t("wallet.status")}</TableHead>
                <TableHead>
                  <span className="sr-only">{t("wallet.revoke")}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {codes.data.map((code) => {
                const expired =
                  code.expires_at !== null &&
                  code.expires_at * 1000 <= codes.dataUpdatedAt
                const status =
                  code.redeemed_at !== null
                    ? "used"
                    : code.revoked_at !== null
                      ? "revoked"
                      : expired
                        ? "expired"
                        : "available"
                return (
                  <TableRow key={code.id}>
                    <TableCell className="font-mono">{code.hint}</TableCell>
                    <TableCell>
                      {exactUsd(code.amount, i18n.language)}
                    </TableCell>
                    <TableCell>
                      {code.expires_at === null
                        ? t("wallet.noExpiry")
                        : dateTime(code.expires_at * 1000)}
                    </TableCell>
                    <TableCell>{t(`wallet.${status}`)}</TableCell>
                    <TableCell className="text-end">
                      {status === "available" && (
                        <Button
                          size="sm"
                          variant="ghost"
                          onClick={() => {
                            revoke.reset()
                            setSelected(code)
                          }}
                        >
                          {t("wallet.revoke")}
                        </Button>
                      )}
                    </TableCell>
                  </TableRow>
                )
              })}
            </TableBody>
          </Table>
        </div>
      )}
      <AlertDialog
        open={selected !== null}
        onOpenChange={(open) => {
          if (!open && !revoke.isPending) setSelected(null)
        }}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t("wallet.revoke")}</AlertDialogTitle>
            <AlertDialogDescription>
              {t("wallet.revokeConfirm", { code: selected?.hint ?? "" })}
            </AlertDialogDescription>
          </AlertDialogHeader>
          {revoke.error && <QueryError error={revoke.error} />}
          <AlertDialogFooter>
            <AlertDialogCancel disabled={revoke.isPending}>
              {t("common.cancel")}
            </AlertDialogCancel>
            <AlertDialogAction
              disabled={!selected || revoke.isPending}
              onClick={(event) => {
                event.preventDefault()
                if (selected)
                  revoke.mutate(selected.id, {
                    onSuccess: () => setSelected(null),
                  })
              }}
            >
              {t("wallet.revoke")}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </section>
  )
}
