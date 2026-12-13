/** Topping up and deleting an account, from the list and its own page. */

import { zodResolver } from "@hookform/resolvers/zod"
import { useMutation } from "@tanstack/react-query"
import { useForm } from "react-hook-form"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"
import { z } from "zod"

import { deleteUser, updateUser } from "@/api/accounts"
import type { User } from "@/api/types"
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
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import {
  Field,
  FieldDescription,
  FieldError,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Spinner } from "@/components/ui/spinner"
import { errorText } from "@/i18n/errors"
import { balanceText } from "@/lib/balance"
import { micro } from "@/lib/money"

/** A top-up: a non-zero amount, negative to take money back. */
const topUpSchema = z.object({
  amount: z
    .string()
    .trim()
    .refine(
      (v) => /^-?\d+(\.\d{1,6})?$/.test(v) && Number(v) !== 0,
      "accounts.topUpInvalid"
    ),
})

/** Adds to (or, with a negative amount, takes from) an account's balance. */
export function TopUpDialog({
  account,
  onClose,
}: {
  account: User
  onClose: () => void
}) {
  const { t, i18n } = useTranslation()
  const form = useForm<z.infer<typeof topUpSchema>>({
    resolver: zodResolver(topUpSchema),
    defaultValues: { amount: "" },
  })
  const save = useMutation({
    mutationFn: (amount: string) => {
      const negative = amount.startsWith("-")
      const value = micro(negative ? amount.slice(1) : amount)
      return updateUser(account.id, {
        add_balance: negative ? -value : value,
      })
    },
    onSuccess: async (saved) => {
      toast.success(
        t("accounts.topUpDone", {
          name: saved.name,
          balance: balanceText(t, saved.balance, saved.billing, i18n.language),
        })
      )
      onClose()
    },
  })
  const error = form.formState.errors.amount?.message
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="sm:max-w-sm">
        <form
          noValidate
          className="flex flex-col gap-4"
          onSubmit={form.handleSubmit((v) => save.mutate(v.amount.trim()))}
        >
          <DialogHeader>
            <DialogTitle>
              {t("accounts.topUpTitle", { name: account.name })}
            </DialogTitle>
            <DialogDescription>
              {t(
                account.billing === "postpaid"
                  ? "accounts.payInDescription"
                  : "accounts.topUpDescription",
                {
                  balance: balanceText(
                    t,
                    account.balance,
                    account.billing,
                    i18n.language
                  ),
                }
              )}
            </DialogDescription>
          </DialogHeader>
          <Field data-invalid={Boolean(error)}>
            <FieldLabel htmlFor="topup-amount">
              {t("accounts.topUpAmount")}
            </FieldLabel>
            <Input
              id="topup-amount"
              inputMode="decimal"
              autoFocus
              className="tabular-nums"
              aria-invalid={Boolean(error)}
              {...form.register("amount")}
            />
            {error ? (
              <FieldError>{t(error as "accounts.topUpInvalid")}</FieldError>
            ) : (
              save.error && (
                <FieldDescription className="text-destructive">
                  {errorText(t, save.error)}
                </FieldDescription>
              )
            )}
          </Field>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose}>
              {t("common.cancel")}
            </Button>
            <Button type="submit" disabled={save.isPending}>
              {save.isPending && <Spinner data-icon="inline-start" />}
              {t("accounts.topUpConfirm")}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

export function DeleteAccountDialog({
  account,
  onClose,
  onDeleted,
}: {
  account: User | null
  onClose: () => void
  onDeleted?: () => void
}) {
  const { t } = useTranslation()
  const remove = useMutation({
    mutationFn: (u: User) => deleteUser(u.id),
    onSuccess: async (_, u) => {
      toast.success(t("accounts.deleted", { name: u.name }))
      onClose()
      onDeleted?.()
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  return (
    <AlertDialog open={account !== null} onOpenChange={(o) => !o && onClose()}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>
            {t("accounts.deleteTitle", { name: account?.name ?? "" })}
          </AlertDialogTitle>
          <AlertDialogDescription>
            {t("accounts.deleteDescription", { count: account?.api_keys ?? 0 })}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            disabled={remove.isPending}
            onClick={(e) => {
              e.preventDefault()
              if (account) remove.mutate(account)
            }}
          >
            {t("common.delete")}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}
