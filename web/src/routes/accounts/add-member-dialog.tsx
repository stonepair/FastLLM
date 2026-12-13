/**
 * A team's owner or admin adds someone at once, without an invitation:
 * a new login (a suggested username and password, both editable) made
 * here, with a role and a quota. The login is then shown to copy and
 * hand over. An existing login cannot be pulled in; its owner joins by
 * invitation.
 */

import { useEffect, useState } from "react"
import { zodResolver } from "@hookform/resolvers/zod"
import { useMutation, useQuery } from "@tanstack/react-query"
import { Check, Copy, RefreshCw } from "lucide-react"
import { Controller, useForm, useWatch } from "react-hook-form"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"
import { z } from "zod"

import {
  createAccountMember,
  inAccount,
  type MembersBase,
} from "@/api/accounts"
import { checkMemberLogin, suggestMemberLogin } from "@/api/portal"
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
import { errorText } from "@/i18n/errors"
import { micro } from "@/lib/money"
import { cn } from "@/lib/utils"
import {
  optionalMoney,
  periodField,
  periodHasQuota,
  periodQuotaError,
} from "@/lib/quota-form"
import { ROLES } from "@/lib/roles"

const schema = z
  .object({
    username: z.string().trim().min(1, "members.form.usernameRequired"),
    password: z
      .string()
      .refine((v) => v.length >= 8 && v.length <= 256, "auth.passwordInvalid"),
    displayName: z.string(),
    role: z.enum(["owner", "admin", "member", "viewer"]),
    period: periodField,
    periodQuota: optionalMoney,
  })
  .refine(periodHasQuota, periodQuotaError)

type Values = z.infer<typeof schema>

export function AddMemberDialog({
  base,
  canManageOwners,
  onClose,
}: {
  /** Where to add: a portal account (this tab's when it names none), or
   * a team in an organization one runs. */
  base: MembersBase
  canManageOwners: boolean
  onClose: () => void
}) {
  // Logins are checked and suggested in the account acted in, or by the
  // organization.
  const account = inAccount(base)
  const org = base.kind === "org" ? base.org : undefined
  const { t } = useTranslation()
  const form = useForm<Values>({
    resolver: zodResolver(schema),
    defaultValues: {
      username: "",
      password: "",
      displayName: "",
      role: "member",
      period: "none",
      periodQuota: "",
    },
  })
  const { register, setValue, control } = form
  const e = form.formState.errors
  const err = (m?: string) => (m ? t(m as "auth.passwordInvalid") : undefined)
  const [username, password, period] = useWatch({
    control,
    name: ["username", "password", "period"],
  })
  // Filled in once, when the first suggestion arrives.
  const first = useQuery({
    queryKey: ["portal", "logins", "suggest", account ?? "current"],
    queryFn: () => suggestMemberLogin(account, org),
    staleTime: Infinity,
    gcTime: 0,
  })
  const [filled, setFilled] = useState(false)
  if (!filled && first.data) {
    setFilled(true)
    if (username === "") setValue("username", first.data.username)
    if (password === "") setValue("password", first.data.password)
  }
  const fresh = useMutation({
    mutationFn: () => suggestMemberLogin(account, org),
    onError: (x) => toast.error(errorText(t, x)),
  })
  const fill = (which: "username" | "password") =>
    fresh.mutate(undefined, {
      onSuccess: (s) =>
        setValue(which, s[which], { shouldValidate: true, shouldDirty: true }),
    })
  // Whether the username is free, a moment after typing stops.
  const name = username.trim()
  const [debounced, setDebounced] = useState(name)
  useEffect(() => {
    const id = setTimeout(() => setDebounced(name), 300)
    return () => clearTimeout(id)
  }, [name])
  const check = useQuery({
    queryKey: ["portal", "logins", "check", debounced],
    queryFn: ({ signal }) => checkMemberLogin(debounced, signal, account, org),
    enabled: debounced !== "",
    staleTime: 5_000,
  })
  const settled = debounced === name && check.data
  const taken =
    settled && !check.data.free
      ? check.data.problem === "taken"
        ? t("accounts.form.usernameTaken", { name })
        : t("members.form.usernameHint")
      : null
  const free = Boolean(settled && check.data.free)

  // Saved: the login, to copy and hand over.
  const [made, setMade] = useState<{
    username: string
    password: string
  } | null>(null)
  const save = useMutation({
    mutationFn: (v: Values) =>
      createAccountMember(base, {
        username: v.username.trim(),
        password: v.password,
        role: v.role,
        display_name: v.displayName.trim() || null,
        period_quota:
          v.period === "none"
            ? null
            : { period: v.period, quota: micro(v.periodQuota) },
      }),
    onSuccess: (saved, v) => {
      toast.success(t("members.created", { name: saved.username }))
      setMade({ username: saved.username, password: v.password })
    },
  })
  const loginText = (u: string, p: string) =>
    `${t("auth.username")}: ${u}\n${t("accounts.form.ownerPassword")}: ${p}`
  const copy = (text: string) =>
    void navigator.clipboard
      .writeText(text)
      .then(() => toast.success(t("accounts.form.loginCopied")))

  if (made)
    return (
      <Dialog open onOpenChange={(o) => !o && onClose()}>
        <DialogContent className="sm:max-w-md">
          <DialogHeader>
            <DialogTitle>
              {t("portal.members.addedTitle", { name: made.username })}
            </DialogTitle>
            <DialogDescription>
              {t("portal.members.addedHint")}
            </DialogDescription>
          </DialogHeader>
          <pre className="rounded-md border bg-muted/40 p-3 font-mono text-sm whitespace-pre-wrap select-all">
            {loginText(made.username, made.password)}
          </pre>
          <DialogFooter>
            <Button
              variant="outline"
              onClick={() => copy(loginText(made.username, made.password))}
            >
              <Copy data-icon="inline-start" />
              {t("accounts.form.copyLogin")}
            </Button>
            <Button onClick={onClose}>{t("common.done")}</Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    )

  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="max-h-[90svh] overflow-y-auto sm:max-w-lg">
        <form
          noValidate
          className="flex flex-col gap-5"
          onSubmit={form.handleSubmit((v) => save.mutate(v))}
        >
          <DialogHeader>
            <DialogTitle>{t("portal.members.addTitle")}</DialogTitle>
            <DialogDescription>{t("portal.members.addHint")}</DialogDescription>
          </DialogHeader>
          <FieldGroup>
            <div className="grid gap-4 sm:grid-cols-2">
              <Field data-invalid={Boolean(e.username || taken)}>
                <FieldLabel htmlFor="pm-username">
                  {t("auth.username")}
                </FieldLabel>
                <div className="flex gap-2">
                  <Input
                    id="pm-username"
                    autoComplete="off"
                    spellCheck={false}
                    className="font-mono"
                    aria-invalid={Boolean(e.username || taken)}
                    {...register("username")}
                  />
                  <Button
                    type="button"
                    variant="outline"
                    size="icon"
                    disabled={fresh.isPending}
                    aria-label={t("accounts.form.regenerate")}
                    title={t("accounts.form.regenerate")}
                    onClick={() => fill("username")}
                  >
                    <RefreshCw />
                  </Button>
                </div>
                {e.username ? (
                  <FieldError>{err(e.username.message)}</FieldError>
                ) : taken ? (
                  <FieldError>{taken}</FieldError>
                ) : (
                  <FieldDescription className={cn(free && "text-success")}>
                    {free && <Check className="mr-1 inline size-3.5" />}
                    {t(
                      free
                        ? "accounts.form.usernameFree"
                        : "members.form.usernameHint"
                    )}
                  </FieldDescription>
                )}
              </Field>
              <Field data-invalid={Boolean(e.password)}>
                <FieldLabel htmlFor="pm-password">
                  {t("accounts.form.ownerPassword")}
                </FieldLabel>
                <div className="flex gap-2">
                  {/* Shown: it is made to be handed over. */}
                  <Input
                    id="pm-password"
                    autoComplete="off"
                    spellCheck={false}
                    className="font-mono"
                    aria-invalid={Boolean(e.password)}
                    {...register("password")}
                  />
                  <Button
                    type="button"
                    variant="outline"
                    size="icon"
                    disabled={fresh.isPending}
                    aria-label={t("accounts.form.regenerate")}
                    title={t("accounts.form.regenerate")}
                    onClick={() => fill("password")}
                  >
                    <RefreshCw />
                  </Button>
                </div>
                {e.password ? (
                  <FieldError>{err(e.password.message)}</FieldError>
                ) : (
                  <FieldDescription>
                    {t("accounts.form.ownerPasswordHint")}
                  </FieldDescription>
                )}
              </Field>
            </div>
            <Field>
              <FieldLabel htmlFor="pm-display">
                {t("members.form.displayName")}
              </FieldLabel>
              <Input
                id="pm-display"
                placeholder={t("members.form.displayNamePlaceholder")}
                {...register("displayName")}
              />
            </Field>
            <Field>
              <FieldLabel>{t("members.form.role")}</FieldLabel>
              <Controller
                control={control}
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
                control={control}
                name="period"
                render={({ field }) => (
                  <div className="flex flex-wrap gap-1.5">
                    {(["none", "day", "week", "month"] as const).map((p) => (
                      <Button
                        key={p}
                        type="button"
                        size="sm"
                        variant={field.value === p ? "default" : "outline"}
                        onClick={() => field.onChange(p)}
                      >
                        {p === "none"
                          ? t("accounts.form.periodNone")
                          : t(`accounts.periodName.${p}`)}
                      </Button>
                    ))}
                  </div>
                )}
              />
              <FieldDescription>
                {t("accountMembers.form.quotaHint")}
              </FieldDescription>
            </Field>
            {period !== "none" && (
              <Field
                data-invalid={Boolean(e.periodQuota)}
                className="sm:max-w-56"
              >
                <FieldLabel htmlFor="pm-pq">
                  {t("accounts.form.periodQuota")}
                </FieldLabel>
                <Input
                  id="pm-pq"
                  inputMode="decimal"
                  className="tabular-nums"
                  aria-invalid={Boolean(e.periodQuota)}
                  {...register("periodQuota")}
                />
                {e.periodQuota && (
                  <FieldError>{err(e.periodQuota.message)}</FieldError>
                )}
              </Field>
            )}
            {save.error && (
              <p role="alert" className="text-sm text-destructive">
                {errorText(t, save.error)}
              </p>
            )}
          </FieldGroup>
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose}>
              {t("common.cancel")}
            </Button>
            <Button type="submit" disabled={save.isPending || Boolean(taken)}>
              {save.isPending && <Spinner data-icon="inline-start" />}
              {t("portal.members.add")}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
