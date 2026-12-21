import { useState } from "react"
import { zodResolver } from "@hookform/resolvers/zod"
import { useMutation, useQuery } from "@tanstack/react-query"
import { useForm, useWatch } from "react-hook-form"
import { useTranslation } from "react-i18next"

import { usersQuery } from "@/api/accounts"
import { apiKeyModelsQuery, createApiKey, updateApiKey } from "@/api/api-keys"
import { meQuery } from "@/api/session"
import type { CreatedApiKeyResponse } from "@/api/types"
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
import { SecretDialog } from "./secret-dialog"

/**
 * Makes an API key, on the list rather than a page of its own. It is
 * billed to the signed-in admin's own account, always: an admin does not
 * make API keys for another account (a customer's members make theirs in
 * the portal), and who pays cannot change later. Once made, its secret
 * is shown once, then the dialog closes on the list, which shows the new
 * API key first.
 */
export function CreateApiKeyDialog({
  onOpenChange,
  onCreated,
}: {
  onOpenChange: (open: boolean) => void
  /** Made, and its secret dismissed: the list shows it. */
  onCreated: () => void
}) {
  const { t } = useTranslation()
  const users = useQuery(usersQuery)
  const me = useQuery(meQuery)
  // "Today" for date limits and previews, fixed when the dialog opens.
  const [today] = useState(() => Math.floor(Date.now() / 1000))
  const [created, setCreated] = useState<CreatedApiKeyResponse | null>(null)
  const createdModels = useQuery({
    ...apiKeyModelsQuery(created?.api_key.id ?? 0),
    enabled: created !== null,
  })
  const form = useForm<Values>({
    resolver: zodResolver(schema),
    defaultValues: defaults(),
  })
  // Create waits for what it cannot do without: a name and a group.
  const [name, groups] = useWatch({
    control: form.control,
    name: ["name", "groups"],
  })
  const ready = name.trim() !== "" && groups.length > 0
  // The admin's own account, which pays: named so they know.
  const own = (users.data ?? []).find(
    (u) => u.admin !== null && u.admin.username === me.data?.member?.username
  )

  const save = useMutation({
    mutationFn: async (v: Values) => {
      const rpm = v.rpmLimit === "" ? null : Number(v.rpmLimit)
      const tpm = v.tpmLimit === "" ? null : Number(v.tpmLimit)
      const { spend_limit, period_quota } = limitsOf(v)
      const made = await createApiKey({
        name: v.name.trim(),
        expires_at: expiryOf(v) ?? null,
        groups: v.groups.map(Number),
        spend_limit,
      })
      // Create takes no period quota or rate limits; set them right after.
      if (period_quota !== null || rpm !== null || tpm !== null) {
        made.api_key = await updateApiKey(made.api_key.id, {
          ...(period_quota !== null && { period_quota }),
          ...(rpm !== null && { rpm_limit: rpm }),
          ...(tpm !== null && { tpm_limit: tpm }),
        })
      }
      return made
    },
    onSuccess: (made) => setCreated(made),
  })

  if (created) {
    return (
      <SecretDialog
        name={created.api_key.name}
        secret={created.secret}
        examples={createdModels}
        onDone={() => {
          onCreated()
          onOpenChange(false)
        }}
      />
    )
  }

  return (
    <Dialog open onOpenChange={onOpenChange}>
      <DialogContent
        // The title and buttons stay put; only the fields scroll.
        className="flex max-h-[90svh] flex-col gap-0 p-0 sm:max-w-xl"
        // Focus goes to the name, the one field always filled.
        onOpenAutoFocus={(e) => {
          e.preventDefault()
          form.setFocus("name")
        }}
      >
        <form
          noValidate
          className="flex min-h-0 flex-1 flex-col"
          onSubmit={form.handleSubmit((v) => save.mutate(v))}
        >
          <DialogHeader className="border-b p-4 pr-12">
            <DialogTitle>{t("apiKeys.form.createTitle")}</DialogTitle>
            <DialogDescription>
              {own
                ? t("apiKeys.form.createFor", { account: own.name })
                : t("apiKeys.form.createForYou")}
            </DialogDescription>
          </DialogHeader>
          <div className="flex min-h-0 flex-1 flex-col gap-5 overflow-y-auto p-4">
            <BasicsFields form={form} today={today} />
            <AccessFields form={form} />
            <LimitsFields form={form} folded withEnabled={false} />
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
              {t("apiKeys.create")}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
