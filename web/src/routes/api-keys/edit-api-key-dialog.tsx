import { useState } from "react"
import { zodResolver } from "@hookform/resolvers/zod"
import { useMutation, useQuery } from "@tanstack/react-query"
import { useForm, useWatch } from "react-hook-form"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { usersQuery } from "@/api/accounts"
import { updateApiKey } from "@/api/api-keys"
import type { ApiKey } from "@/api/types"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Spinner } from "@/components/ui/spinner"
import { errorText } from "@/i18n/errors"
import { AccessFields, BasicsFields, LimitsFields } from "./api-key-fields"
import {
  defaults,
  expiryOf,
  limitsOf,
  schema,
  type Values,
} from "./api-key-form"

/**
 * Edits an API key where it is listed or shown, like making one: the
 * same fields, the limits under "Advanced", and whether it is on. Who
 * pays is named, not changed (it is fixed when the key is made).
 */
export function EditApiKeyDialog({
  apiKey,
  onOpenChange,
}: {
  apiKey: ApiKey
  onOpenChange: (open: boolean) => void
}) {
  const { t } = useTranslation()
  const users = useQuery(usersQuery)
  // "Today" for date limits and previews, fixed when the dialog opens.
  const [today] = useState(() => Math.floor(Date.now() / 1000))
  const form = useForm<Values>({
    resolver: zodResolver(schema),
    defaultValues: defaults(apiKey),
  })
  const [name, groups] = useWatch({
    control: form.control,
    name: ["name", "groups"],
  })
  const ready = name.trim() !== "" && groups.length > 0
  // The account that pays: its groups bound the API key's (an admin's own
  // account may use every group).
  const account = (users.data ?? []).find((u) => u.id === apiKey.user_id)

  const save = useMutation({
    mutationFn: (v: Values) => {
      const expires = expiryOf(v)
      return updateApiKey(apiKey.id, {
        name: v.name.trim(),
        ...(expires !== undefined && { expires_at: expires }),
        groups: v.groups.map(Number),
        ...limitsOf(v),
        rpm_limit: v.rpmLimit === "" ? null : Number(v.rpmLimit),
        tpm_limit: v.tpmLimit === "" ? null : Number(v.tpmLimit),
        enabled: v.enabled,
      })
    },
    onSuccess: (saved) => {
      toast.success(t("apiKeys.saved", { name: saved.name }))
      onOpenChange(false)
    },
  })

  return (
    <Dialog open onOpenChange={onOpenChange}>
      <DialogContent
        // The title and buttons stay put; only the fields scroll.
        className="flex max-h-[90svh] flex-col gap-0 p-0 sm:max-w-xl"
        onClick={(e) => e.stopPropagation()}
        onOpenAutoFocus={(e) => e.preventDefault()}
      >
        <form
          noValidate
          className="flex min-h-0 flex-1 flex-col"
          onSubmit={form.handleSubmit((v) => save.mutate(v))}
        >
          <DialogHeader className="border-b p-4 pr-12">
            <DialogTitle className="flex items-center gap-2">
              {t("apiKeys.form.editTitle", { name: apiKey.name })}
              <span className="font-mono text-sm font-normal text-muted-foreground">
                {apiKey.hint}
              </span>
            </DialogTitle>
            <DialogDescription>
              {t("apiKeys.form.editFor", {
                account: account?.name ?? `#${apiKey.user_id}`,
              })}
            </DialogDescription>
          </DialogHeader>
          <div className="flex min-h-0 flex-1 flex-col gap-5 overflow-y-auto p-4">
            <BasicsFields form={form} today={today} keep={apiKey.expires_at} />
            <AccessFields form={form} account={account} />
            <LimitsFields form={form} folded />
            {save.error && (
              <p role="alert" className="text-sm text-destructive">
                {errorText(t, save.error)}
              </p>
            )}
          </div>
          <DialogFooter className="m-0 border-t p-4">
            <Button
              type="button"
              variant="outline"
              onClick={() => onOpenChange(false)}
            >
              {t("common.cancel")}
            </Button>
            <Button type="submit" disabled={!ready || save.isPending}>
              {save.isPending && <Spinner data-icon="inline-start" />}
              {t("common.save")}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
