/** Adding or changing an account member: login, role and quota. */

import { zodResolver } from "@hookform/resolvers/zod"
import { useMutation } from "@tanstack/react-query"
import { Controller, useForm, useWatch } from "react-hook-form"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import {
  createAccountMember,
  type MembersBase,
  updateAccountMember,
} from "@/api/accounts"
import type { AccountMember, UpdateAccountMemberRequest } from "@/api/types"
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
  FieldGroup,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Spinner } from "@/components/ui/spinner"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { errorText } from "@/i18n/errors"
import { cn } from "@/lib/utils"
import { dollars, micro } from "@/lib/money"
import { memberSchema, type MemberValues } from "./member-form"
import { type CustomerRole, ROLES } from "@/lib/roles"
import { PERIODS } from "@/lib/quota-form"

export function MemberDialog({
  base,
  member,
  first,
  canManageOwners,
  onClose,
}: {
  base: MembersBase
  member?: AccountMember
  first: boolean
  canManageOwners: boolean
  onClose: () => void
}) {
  const { t } = useTranslation()
  const creating = member === undefined
  const form = useForm<MemberValues>({
    resolver: zodResolver(memberSchema(creating)),
    defaultValues: {
      username: member?.username ?? "",
      displayName: member?.display_name ?? "",
      password: "",
      role:
        (member?.role as CustomerRole | undefined) ??
        (first ? "owner" : "member"),
      period: (member?.period as MemberValues["period"] | null) ?? "none",
      periodQuota: dollars(member?.period_quota),
      quota: dollars(member?.quota),
    },
  })
  const e = form.formState.errors
  const err = (m?: string) => (m ? t(m as "auth.passwordInvalid") : undefined)
  const [period] = useWatch({ control: form.control, name: ["period"] })
  const save = useMutation({
    mutationFn: (v: MemberValues) => {
      const quotas = {
        quota: v.quota === "" ? null : micro(v.quota),
        period_quota:
          v.period === "none"
            ? null
            : { period: v.period, quota: micro(v.periodQuota) },
      }
      if (creating)
        return createAccountMember(base, {
          username: v.username.trim(),
          password: v.password === "" ? null : v.password,
          role: v.role,
          display_name: v.displayName.trim() || null,
          ...quotas,
        })
      const body: UpdateAccountMemberRequest = { role: v.role, ...quotas }
      return updateAccountMember(base, member.id, body)
    },
    onSuccess: async (saved) => {
      toast.success(
        t(creating ? "members.created" : "members.saved", {
          name: saved.username,
        })
      )
      onClose()
    },
  })
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="max-h-[90svh] overflow-y-auto sm:max-w-lg">
        <form
          noValidate
          className="flex flex-col gap-5"
          onSubmit={form.handleSubmit((v) => save.mutate(v))}
        >
          <DialogHeader>
            <DialogTitle>
              {creating
                ? t("accountMembers.addTitle")
                : t("members.form.editTitle", { name: member.username })}
            </DialogTitle>
            {first && (
              <DialogDescription>
                {t("accountMembers.firstOwner")}
              </DialogDescription>
            )}
          </DialogHeader>
          <FieldGroup>
            {creating && (
              <>
                <div className="grid gap-4 sm:grid-cols-2">
                  <Field data-invalid={Boolean(e.username)}>
                    <FieldLabel htmlFor="am-username">
                      {t("members.form.username")}
                    </FieldLabel>
                    <Input
                      id="am-username"
                      autoComplete="off"
                      aria-invalid={Boolean(e.username)}
                      {...form.register("username")}
                    />
                    {e.username && (
                      <FieldError>{err(e.username.message)}</FieldError>
                    )}
                  </Field>
                  <Field>
                    <FieldLabel htmlFor="am-display">
                      {t("members.form.displayName")}
                    </FieldLabel>
                    <Input
                      id="am-display"
                      placeholder={t("members.form.displayNamePlaceholder")}
                      {...form.register("displayName")}
                    />
                  </Field>
                </div>
                <Field data-invalid={Boolean(e.password)}>
                  <FieldLabel htmlFor="am-password">
                    {t("members.form.password")}
                  </FieldLabel>
                  <Input
                    id="am-password"
                    type="password"
                    autoComplete="new-password"
                    aria-invalid={Boolean(e.password)}
                    {...form.register("password")}
                  />
                  {e.password ? (
                    <FieldError>{err(e.password.message)}</FieldError>
                  ) : (
                    <FieldDescription>
                      {t("accountMembers.form.passwordOrExisting")}
                    </FieldDescription>
                  )}
                </Field>
              </>
            )}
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
                        disabled={
                          (first && r !== "owner") ||
                          (!canManageOwners && r === "owner")
                        }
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
              <FieldDescription>
                {t("accountMembers.form.quotaHint")}
              </FieldDescription>
            </Field>
            <div className="grid gap-4 sm:grid-cols-2">
              {period !== "none" && (
                <Field data-invalid={Boolean(e.periodQuota)}>
                  <FieldLabel htmlFor="am-pq">
                    {t("accounts.form.periodQuota")}
                  </FieldLabel>
                  <Input
                    id="am-pq"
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
                <FieldLabel htmlFor="am-quota">
                  {t("accounts.form.totalQuota")}
                </FieldLabel>
                <Input
                  id="am-quota"
                  inputMode="decimal"
                  className="tabular-nums"
                  aria-invalid={Boolean(e.quota)}
                  {...form.register("quota")}
                />
                {e.quota && <FieldError>{err(e.quota.message)}</FieldError>}
              </Field>
            </div>
          </FieldGroup>
          {save.error && (
            <p role="alert" className="text-sm text-destructive">
              {errorText(t, save.error)}
            </p>
          )}
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose}>
              {t("common.cancel")}
            </Button>
            <Button type="submit" disabled={save.isPending}>
              {save.isPending && <Spinner data-icon="inline-start" />}
              {t(creating ? "accountMembers.add" : "common.save")}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
