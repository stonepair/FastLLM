import { useState } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import { useTranslation } from "react-i18next"

import { saveTopUpPackage, topUpPackagesQuery } from "@/api/wallet"
import type { TopUpPackageRequest, TopUpPackageView } from "@/api/types"
import { QueryError } from "@/components/query-error"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { ListState } from "@/components/ui/empty"
import { Switch } from "@/components/ui/switch"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { exactUsd, paymentAmount } from "@/lib/format"
import { MONEY, dollars, micro } from "@/lib/money"

export function TopUpPackagesSection() {
  const { t, i18n } = useTranslation()
  const packages = useQuery(topUpPackagesQuery)
  const [editing, setEditing] = useState<TopUpPackageView | null>(null)
  const [name, setName] = useState("")
  const [price, setPrice] = useState("")
  const [priceCny, setPriceCny] = useState("")
  const [credit, setCredit] = useState("")
  const [enabled, setEnabled] = useState(true)
  const [days, setDays] = useState("")
  const [fallback, setFallback] = useState(false)
  const [quotaReset, setQuotaReset] = useState("none")
  const [autoRenew, setAutoRenew] = useState(false)
  const save = useMutation({
    mutationFn: (input: TopUpPackageRequest) =>
      saveTopUpPackage(input, editing ?? undefined),
    onSuccess: () => edit(null),
    onError: () => {
      void packages.refetch()
    },
  })
  function edit(row: TopUpPackageView | null) {
    save.reset()
    setEditing(row)
    setName(row?.name ?? "")
    setPrice(row ? dollars(row.price_cents * 10_000) : "")
    setPriceCny(
      row?.price_cny_cents == null ? "" : dollars(row.price_cny_cents * 10_000)
    )
    setCredit(dollars(row?.credit_amount))
    setEnabled(row?.enabled ?? true)
    setDays(row?.valid_days == null ? "" : String(row.valid_days))
    setFallback(row?.wallet_fallback ?? false)
    setQuotaReset(row?.quota_reset ?? "none")
    setAutoRenew(row?.auto_renew ?? false)
  }
  const cents = MONEY.test(price.trim()) ? micro(price) / 10_000 : 0
  const cnyCents = priceCny.trim()
    ? MONEY.test(priceCny.trim())
      ? micro(priceCny) / 10_000
      : 0
    : null
  const creditAmount = MONEY.test(credit.trim()) ? micro(credit) : 0
  const validDays = days.trim() ? Number(days) : null
  const valid =
    (validDays === null ||
      (Number.isInteger(validDays) && validDays >= 1 && validDays <= 366)) &&
    name.trim().length > 0 &&
    Number.isSafeInteger(cents) &&
    cents >= 50 &&
    cents <= 99_999_999 &&
    (cnyCents === null ||
      (Number.isSafeInteger(cnyCents) &&
        cnyCents >= 1 &&
        cnyCents <= 99_999_999)) &&
    Number.isSafeInteger(creditAmount) &&
    creditAmount > 0

  return (
    <section className="flex flex-col gap-4 rounded-md border p-4">
      <h2 className="text-base font-medium">{t("wallet.packages")}</h2>
      <form
        className="flex flex-wrap items-end gap-3"
        onSubmit={(event) => {
          event.preventDefault()
          if (valid)
            save.mutate({
              name: name.trim(),
              price_cents: cents,
              price_cny_cents: cnyCents,
              credit_amount: creditAmount,
              enabled,
              valid_days: validDays,
              wallet_fallback: validDays === null ? null : fallback,
              quota_reset:
                validDays === null || quotaReset === "none" ? null : quotaReset,
              auto_renew: validDays === null ? null : autoRenew,
            })
        }}
      >
        <div className="flex flex-col gap-2">
          <Label htmlFor="package-name">{t("wallet.packageName")}</Label>
          <Input
            id="package-name"
            maxLength={80}
            value={name}
            onChange={(event) => setName(event.target.value)}
          />
        </div>
        <div className="flex flex-col gap-2">
          <Label htmlFor="package-price">{t("wallet.paymentAmount")}</Label>
          <Input
            id="package-price"
            inputMode="decimal"
            value={price}
            onChange={(event) => setPrice(event.target.value)}
          />
        </div>
        <div className="flex flex-col gap-2">
          <Label htmlFor="package-price-cny">
            {t("wallet.priceCnyOptional")}
          </Label>
          <Input
            id="package-price-cny"
            inputMode="decimal"
            value={priceCny}
            disabled={validDays !== null && autoRenew}
            onChange={(event) => setPriceCny(event.target.value)}
          />
        </div>
        <div className="flex flex-col gap-2">
          <Label htmlFor="package-credit">{t("wallet.packageCreditUsd")}</Label>
          <Input
            id="package-credit"
            inputMode="decimal"
            value={credit}
            onChange={(event) => setCredit(event.target.value)}
          />
        </div>
        <div className="flex flex-col gap-2">
          <Label htmlFor="package-validity">
            {t("wallet.validDaysOptional")}
          </Label>
          <Input
            id="package-validity"
            type="number"
            min={1}
            max={366}
            value={days}
            onChange={(event) => setDays(event.target.value)}
          />
        </div>
        {validDays !== null && (
          <div className="flex h-9 items-center gap-2">
            <Switch
              id="package-fallback"
              checked={fallback}
              onCheckedChange={setFallback}
            />
            <Label htmlFor="package-fallback">
              {t("wallet.walletFallback")}
            </Label>
          </div>
        )}
        {validDays !== null && (
          <>
            <div className="flex flex-col gap-2">
              <Label htmlFor="package-quota-reset">
                {t("wallet.quotaReset")}
              </Label>
              <Select value={quotaReset} onValueChange={setQuotaReset}>
                <SelectTrigger id="package-quota-reset">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="none">{t("wallet.resetNone")}</SelectItem>
                  <SelectItem value="day">{t("wallet.resetDay")}</SelectItem>
                  <SelectItem value="month">
                    {t("wallet.resetMonth")}
                  </SelectItem>
                </SelectContent>
              </Select>
            </div>
            <div className="flex h-9 items-center gap-2">
              <Switch
                id="package-renewal"
                checked={autoRenew}
                onCheckedChange={setAutoRenew}
              />
              <Label htmlFor="package-renewal">{t("wallet.autoRenew")}</Label>
            </div>
          </>
        )}
        <div className="flex h-9 items-center gap-2">
          <Switch
            id="package-enabled"
            checked={enabled}
            onCheckedChange={setEnabled}
          />
          <Label htmlFor="package-enabled">{t("wallet.packageEnabled")}</Label>
        </div>
        <Button type="submit" disabled={!valid || save.isPending}>
          {t(editing ? "common.save" : "wallet.createPackage")}
        </Button>
        {editing && (
          <Button
            type="button"
            variant="outline"
            disabled={save.isPending}
            onClick={() => edit(null)}
          >
            {t("common.cancel")}
          </Button>
        )}
      </form>
      {save.error && <QueryError error={save.error} />}
      {packages.error ? (
        <QueryError error={packages.error} retry={packages.refetch} />
      ) : packages.isPending || packages.data.length === 0 ? (
        <ListState
          loading={packages.isPending}
          className="min-h-16 border-0 p-2 text-sm text-muted-foreground"
        >
          {t("wallet.noPackages")}
        </ListState>
      ) : (
        <div className="overflow-x-auto rounded-panel border">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>{t("wallet.packageName")}</TableHead>
                <TableHead>{t("wallet.paymentAmount")}</TableHead>
                <TableHead>{t("wallet.priceCny")}</TableHead>
                <TableHead>{t("wallet.packageCredit")}</TableHead>
                <TableHead>{t("wallet.validity")}</TableHead>
                <TableHead>{t("wallet.status")}</TableHead>
                <TableHead>
                  <span className="sr-only">{t("common.edit")}</span>
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {packages.data.map((row) => (
                <TableRow key={row.id}>
                  <TableCell>{row.name}</TableCell>
                  <TableCell>
                    {exactUsd(row.price_cents * 10_000, i18n.language)}
                  </TableCell>
                  <TableCell>
                    {row.price_cny_cents === null || row.auto_renew
                      ? "—"
                      : paymentAmount(
                          row.price_cny_cents,
                          "CNY",
                          i18n.language
                        )}
                  </TableCell>
                  <TableCell>
                    {exactUsd(row.credit_amount, i18n.language)}
                  </TableCell>
                  <TableCell>
                    {row.valid_days == null
                      ? t("wallet.walletCredit")
                      : t("wallet.validFor", { days: row.valid_days })}
                    {row.quota_reset && (
                      <span className="block text-muted-foreground">
                        {t(
                          row.quota_reset === "day"
                            ? "wallet.resetDay"
                            : "wallet.resetMonth"
                        )}
                      </span>
                    )}
                    {row.auto_renew && (
                      <span className="block text-muted-foreground">
                        {t("wallet.autoRenew")}
                      </span>
                    )}
                  </TableCell>
                  <TableCell>
                    {t(
                      row.enabled
                        ? "wallet.packageEnabled"
                        : "wallet.packageDisabled"
                    )}
                  </TableCell>
                  <TableCell className="text-end">
                    <Button
                      size="sm"
                      variant="ghost"
                      disabled={save.isPending}
                      onClick={() => edit(row)}
                    >
                      {t("common.edit")}
                    </Button>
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
