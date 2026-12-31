/** Inviting people to a team account by link, and the invitations still open. */

import { useEffect, useState } from "react"
import { zodResolver } from "@hookform/resolvers/zod"
import { useMutation, useQuery } from "@tanstack/react-query"
import { Copy } from "lucide-react"
import { Controller, useForm, useWatch } from "react-hook-form"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import {
  createInvite,
  inAccount,
  type MembersBase,
  portalInvitesQuery,
  revokeInvite,
} from "@/api/accounts"
import type { Invite } from "@/api/types"
import { Badge } from "@/components/ui/badge"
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
  FieldError,
  FieldGroup,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Spinner } from "@/components/ui/spinner"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { errorText } from "@/i18n/errors"
import { relativeTime } from "@/lib/format"
import { cn } from "@/lib/utils"
import { micro } from "@/lib/money"
import { inviteSchema, type InviteValues, inviteLink } from "./member-form"
import { type CustomerRole, ROLES } from "@/lib/roles"
import { PERIODS } from "@/lib/quota-form"
import {
  accountInSettingsQuery,
  settingValue,
  settingsQuery,
} from "@/api/settings"

/**
 * Makes an invitation: pick a role (and a starting quota), get a link to
 * hand over. The link is shown once.
 */
export function InviteDialog({
  base,
  canManageOwners,
  onClose,
}: {
  base: MembersBase
  canManageOwners: boolean
  onClose: () => void
}) {
  const { t } = useTranslation()
  const [link, setLink] = useState<string | null>(null)
  // In the portal, the account's default role (its settings).
  const other = inAccount(base)
  const here = useQuery({
    ...settingsQuery("account"),
    enabled: base.kind === "portal" && other === undefined,
  })
  const there = useQuery({
    ...accountInSettingsQuery(other ?? 0),
    enabled: other !== undefined,
  })
  const settings = other === undefined ? here : there
  const role = settingValue<string>(
    settings.data,
    "default_invite_role",
    "member"
  )
  const preset: InviteValues["role"] = (ROLES as string[]).includes(role)
    ? (role as InviteValues["role"])
    : "member"
  const form = useForm<InviteValues>({
    resolver: zodResolver(inviteSchema),
    defaultValues: {
      role: preset,
      period: "none",
      periodQuota: "",
      quota: "",
    },
  })
  // The setting may arrive after the dialog opens: apply it then, unless
  // a role has been picked already.
  useEffect(() => {
    if (!form.formState.dirtyFields.role) form.setValue("role", preset)
  }, [preset, form])
  const e = form.formState.errors
  const err = (m?: string) => (m ? t(m as "auth.passwordInvalid") : undefined)
  const [period] = useWatch({ control: form.control, name: ["period"] })
  const make = useMutation({
    mutationFn: (v: InviteValues) =>
      createInvite(base, {
        role: v.role,
        quota: v.quota === "" ? null : micro(v.quota),
        period_quota:
          v.period === "none"
            ? null
            : { period: v.period, quota: micro(v.periodQuota) },
      }),
    onSuccess: (r) => setLink(inviteLink(r.code)),
  })
  const copy = () =>
    link &&
    void navigator.clipboard
      .writeText(link)
      .then(() => toast.success(t("invites.copied")))
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="max-h-[90svh] overflow-y-auto sm:max-w-lg">
        {link ? (
          <div className="flex flex-col gap-5">
            <DialogHeader>
              <DialogTitle>{t("invites.readyTitle")}</DialogTitle>
              <DialogDescription>{t("invites.readyHint")}</DialogDescription>
            </DialogHeader>
            <div className="flex gap-2">
              <Input readOnly value={link} className="font-mono text-xs" />
              <Button type="button" variant="outline" onClick={copy}>
                <Copy data-icon="inline-start" />
                {t("invites.copy")}
              </Button>
            </div>
            <DialogFooter>
              <Button type="button" onClick={onClose}>
                {t("common.done")}
              </Button>
            </DialogFooter>
          </div>
        ) : (
          <form
            noValidate
            className="flex flex-col gap-5"
            onSubmit={form.handleSubmit((v) => make.mutate(v))}
          >
            <DialogHeader>
              <DialogTitle>{t("invites.create")}</DialogTitle>
              <DialogDescription>{t("invites.createHint")}</DialogDescription>
            </DialogHeader>
            <FieldGroup>
              <Field>
                <FieldLabel>{t("members.form.role")}</FieldLabel>
                <Controller
                  control={form.control}
                  name="role"
                  render={({ field }) => (
                    <div className="grid gap-2 sm:grid-cols-2">
                      {ROLES.map((r) => (
                        <button
                          key={r}
                          type="button"
                          disabled={!canManageOwners && r === "owner"}
                          aria-pressed={field.value === r}
                          onClick={() => field.onChange(r)}
                          className={cn(
                            "flex flex-col gap-0.5 rounded-md border bg-card p-2.5 text-left transition-colors hover:bg-muted/50 disabled:opacity-50",
                            field.value === r && "border-primary bg-primary/5"
                          )}
                        >
                          <span className="text-sm font-medium">
                            {t(`accountMembers.role.${r}`)}
                          </span>
                          <span className="text-xs text-muted-foreground">
                            {t(`accountMembers.roleHint.${r}`)}
                          </span>
                        </button>
                      ))}
                    </div>
                  )}
                />
              </Field>
              <Field>
                <FieldLabel>{t("accountMembers.form.quota")}</FieldLabel>
                <Controller
                  control={form.control}
                  name="period"
                  render={({ field }) => (
                    <ToggleGroup
                      type="single"
                      variant="outline"
                      size="sm"
                      spacing={1.5}
                      className="justify-start"
                      value={field.value}
                      onValueChange={(v) => v && field.onChange(v)}
                    >
                      <ToggleGroupItem value="none">
                        {t("accounts.form.periodNone")}
                      </ToggleGroupItem>
                      {PERIODS.map((p) => (
                        <ToggleGroupItem key={p} value={p}>
                          {t(`accounts.periodName.${p}`)}
                        </ToggleGroupItem>
                      ))}
                    </ToggleGroup>
                  )}
                />
              </Field>
              <div className="grid gap-4 sm:grid-cols-2">
                {period !== "none" && (
                  <Field data-invalid={Boolean(e.periodQuota)}>
                    <FieldLabel htmlFor="iv-pq">
                      {t("accounts.form.periodQuota")}
                    </FieldLabel>
                    <Input
                      id="iv-pq"
                      inputMode="decimal"
                      className="tabular-nums"
                      aria-invalid={Boolean(e.periodQuota)}
                      {...form.register("periodQuota")}
                    />
                    {e.periodQuota && (
                      <FieldError>{err(e.periodQuota.message)}</FieldError>
                    )}
                  </Field>
                )}
                <Field data-invalid={Boolean(e.quota)}>
                  <FieldLabel htmlFor="iv-quota">
                    {t("accounts.form.totalQuota")}
                  </FieldLabel>
                  <Input
                    id="iv-quota"
                    inputMode="decimal"
                    className="tabular-nums"
                    aria-invalid={Boolean(e.quota)}
                    {...form.register("quota")}
                  />
                  {e.quota && <FieldError>{err(e.quota.message)}</FieldError>}
                </Field>
              </div>
            </FieldGroup>
            {make.error && (
              <p role="alert" className="text-sm text-destructive">
                {errorText(t, make.error)}
              </p>
            )}
            <DialogFooter>
              <Button type="button" variant="outline" onClick={onClose}>
                {t("common.cancel")}
              </Button>
              <Button type="submit" disabled={make.isPending}>
                {make.isPending && <Spinner data-icon="inline-start" />}
                {t("invites.makeLink")}
              </Button>
            </DialogFooter>
          </form>
        )}
      </DialogContent>
    </Dialog>
  )
}

/** Invitations not yet accepted, which can be withdrawn. */
export function PendingInvites({ account }: { account?: number }) {
  const { t, i18n } = useTranslation()
  const invites = useQuery(portalInvitesQuery(account))
  const revoke = useMutation({
    mutationFn: (i: Invite) => revokeInvite(i.id, account),
    onSuccess: () => toast.success(t("invites.revoked")),
    onError: (e) => toast.error(errorText(t, e)),
  })
  const pending = (invites.data ?? []).filter((i) => i.status === "pending")
  if (pending.length === 0) return null
  return (
    <section className="flex flex-col gap-2">
      <h3 className="text-sm font-medium">{t("invites.pending")}</h3>
      <ul className="divide-y rounded-panel border bg-card">
        {pending.map((i) => (
          <li key={i.id} className="flex items-center gap-3 px-3 py-2 text-sm">
            <Badge variant="outline">
              {t(`accountMembers.role.${i.role as CustomerRole}`)}
            </Badge>
            <span className="min-w-0 flex-1 truncate text-muted-foreground">
              {t("invites.sentBy", {
                who: i.invited_by ?? t("invites.platform"),
                when: relativeTime(
                  i.expires_at * 1000,
                  i18n.language,
                  invites.dataUpdatedAt
                ),
              })}
            </span>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              disabled={revoke.isPending}
              onClick={() => revoke.mutate(i)}
            >
              {t("invites.revoke")}
            </Button>
          </li>
        ))}
      </ul>
    </section>
  )
}
