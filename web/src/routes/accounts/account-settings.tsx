/**
 * Editing an account from its page: its billing, quotas and limits in
 * the "Quota" tab, the private groups it may use in the "Groups" tab,
 * each saved on its own; its name, notes, tags, member limit and
 * organization in the "Settings" dialog from the header. Top-ups have
 * their own dialog. A new account is made with the whole form at
 * `/users/new` or `/teams/new` instead.
 *
 * Every part starts from the account's values and sends only its own
 * fields (the update is a `PATCH`).
 */

import { type ReactNode } from "react"
import { zodResolver } from "@hookform/resolvers/zod"
import { useMutation, useQuery } from "@tanstack/react-query"
import { Info, TriangleAlert } from "lucide-react"
import {
  Controller,
  type UseFormReturn,
  useForm,
  useWatch,
} from "react-hook-form"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { tagKeysQuery, updateUser } from "@/api/accounts"
import { apiKeysQuery } from "@/api/api-keys"
import { groupsQuery } from "@/api/groups"
import { orgsQuery } from "@/api/orgs"
import type { UpdateUserRequest, User } from "@/api/types"
import { useCanWrite } from "@/app/can"
import { PeriodCell } from "@/components/period-cell"
import { TagEditor } from "@/components/tag-editor"
import { Alert, AlertDescription } from "@/components/ui/alert"
import { Button } from "@/components/ui/button"
import {
  Card,
  CardContent,
  CardDescription,
  CardFooter,
  CardHeader,
  CardTitle,
} from "@/components/ui/card"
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
  FieldContent,
  FieldDescription,
  FieldError,
  FieldGroup,
  FieldLabel,
  FieldSeparator,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { Spinner } from "@/components/ui/spinner"
import { Switch } from "@/components/ui/switch"
import { Textarea } from "@/components/ui/textarea"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { useUnsavedChanges } from "@/hooks/use-unsaved-changes"
import { errorText } from "@/i18n/errors"
import { balanceText } from "@/lib/balance"
import { usd } from "@/lib/format"
import { PERIODS } from "@/lib/quota-form"
import { cn } from "@/lib/utils"
import { GroupModelsTag } from "@/routes/groups/group-models"
import {
  billingSwitch,
  defaults,
  schema,
  toUpdate,
  type Values,
} from "./account-form"

/** The select's value for "no organization" (a select needs one). */
const NO_ORG = "none"

/** The fields each part of the page saves, from {@link toUpdate}. */
const BASICS = ["name", "remark", "tags", "member_limit", "org_id"] as const
const QUOTA = [
  "billing",
  "add_balance",
  "quota",
  "period_quota",
  "alert_at",
  "rpm_limit",
  "tpm_limit",
  "enabled",
] as const
const GROUPS = ["groups"] as const

/** `toUpdate` narrowed to `keys`: what one part of the page sends. */
function pick(
  update: UpdateUserRequest,
  keys: readonly (keyof UpdateUserRequest)[]
): UpdateUserRequest {
  return Object.fromEntries(
    keys.filter((k) => update[k] !== undefined).map((k) => [k, update[k]])
  )
}

/** A form over the whole account, though a part shows only its own
 * fields: the rules (a period needs an amount) span them. */
function useAccountForm(account: User) {
  return useForm<Values>({
    resolver: zodResolver(schema(false)),
    defaultValues: defaults(account),
  })
}

/** Saves one part of the account; the form then starts again from what
 * was saved. */
function useAccountSave(
  account: User,
  form: UseFormReturn<Values>,
  keys: readonly (keyof UpdateUserRequest)[],
  onSaved?: () => void
) {
  const { t } = useTranslation()
  return useMutation({
    mutationFn: (v: Values) =>
      updateUser(account.id, pick(toUpdate(v, account), keys)),
    onSuccess: (saved) => {
      form.reset(defaults(saved))
      toast.success(t("accounts.saved", { name: saved.name }))
      onSaved?.()
    },
  })
}

/**
 * One tab's form: a card with the fields, and Save at its foot, enabled
 * once something changed. Leaving the page with changes asks first.
 */
function SettingsCard({
  form,
  title,
  description,
  onSave,
  error,
  pending,
  children,
}: {
  form: UseFormReturn<Values>
  title: string
  description: string
  onSave: (v: Values) => void
  error: Error | null
  pending: boolean
  children: ReactNode
}) {
  const { t } = useTranslation()
  const canWrite = useCanWrite("accounts")
  const dirty = form.formState.isDirty
  const unsaved = useUnsavedChanges(dirty)
  return (
    <form noValidate onSubmit={form.handleSubmit(onSave)}>
      <Card>
        <CardHeader>
          <CardTitle>{title}</CardTitle>
          <CardDescription>{description}</CardDescription>
        </CardHeader>
        <CardContent>
          <fieldset disabled={!canWrite} className="contents">
            {children}
          </fieldset>
        </CardContent>
        {canWrite && (
          <CardFooter className="justify-end gap-2">
            {error && (
              <p
                role="alert"
                className="mr-auto line-clamp-2 text-sm text-destructive"
              >
                {errorText(t, error)}
              </p>
            )}
            <Button
              type="button"
              variant="outline"
              disabled={!dirty || pending}
              onClick={() => form.reset()}
            >
              {t("settings.discard")}
            </Button>
            <Button type="submit" disabled={!dirty || pending}>
              {pending && <Spinner data-icon="inline-start" />}
              {t("common.save")}
            </Button>
          </CardFooter>
        )}
      </Card>
      {unsaved.guard}
    </form>
  )
}

/**
 * The "Quota" tab: how the account pays, what it may spend and how fast,
 * and whether it is on.
 */
export function QuotaTab({ account: a, now }: { account: User; now: number }) {
  const { t } = useTranslation()
  const form = useAccountForm(a)
  const save = useAccountSave(a, form, QUOTA)
  const { register, control, formState } = form
  const errors = formState.errors
  const err = (m?: string) =>
    m ? t(m as "accounts.form.nameRequired") : undefined
  const [billing, period, periodQuota, quota] = useWatch({
    control,
    name: ["billing", "period", "periodQuota", "quota"],
  })
  const unlimited =
    billing === "postpaid" &&
    (period === "none" || periodQuota === "") &&
    quota === ""
  return (
    <SettingsCard
      form={form}
      title={t("accountSettings.quotaTitle")}
      description={t("accounts.form.sectionQuotaHint")}
      onSave={(v) => save.mutate(v)}
      error={save.error}
      pending={save.isPending}
    >
      <FieldGroup>
        <Field>
          <FieldLabel>{t("accounts.form.sectionBilling")}</FieldLabel>
          <Controller
            control={control}
            name="billing"
            render={({ field }) => (
              <div className="grid gap-2 sm:grid-cols-2">
                {(["prepaid", "postpaid"] as const).map((b) => (
                  <button
                    key={b}
                    type="button"
                    aria-pressed={field.value === b}
                    onClick={() => field.onChange(b)}
                    className={cn(
                      "flex flex-col gap-1 rounded-md border bg-card p-3 text-left transition-colors hover:bg-muted/50",
                      field.value === b && "border-primary bg-primary/5"
                    )}
                  >
                    <span className="text-sm font-medium">
                      {t(`accounts.${b}`)}
                    </span>
                    <span className="text-xs text-muted-foreground">
                      {t(`accounts.${b}Hint`)}
                    </span>
                  </button>
                ))}
              </div>
            )}
          />
          <FieldDescription>
            {t("accounts.form.sectionBillingHint")}
          </FieldDescription>
        </Field>
        <BillingNow
          account={a}
          to={billing}
          amount={
            <Field
              data-invalid={Boolean(errors.balance)}
              className="sm:max-w-56"
            >
              <FieldLabel htmlFor="as-balance">
                {t("accounts.form.payIn")}
              </FieldLabel>
              <Input
                id="as-balance"
                inputMode="decimal"
                className="tabular-nums"
                aria-invalid={Boolean(errors.balance)}
                {...register("balance")}
              />
              {errors.balance ? (
                <FieldError>{err(errors.balance.message)}</FieldError>
              ) : (
                <FieldDescription>
                  {t("accounts.form.payInHint")}
                </FieldDescription>
              )}
            </Field>
          }
        />

        <FieldSeparator />

        {unlimited && (
          <Alert>
            <TriangleAlert />
            <AlertDescription>
              {t("accounts.form.postpaidUnlimited")}
            </AlertDescription>
          </Alert>
        )}
        <Field>
          <FieldLabel>{t("accounts.form.period")}</FieldLabel>
          <Controller
            control={control}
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
        {period !== "none" && (
          <Field
            data-invalid={Boolean(errors.periodQuota)}
            className="sm:max-w-56"
          >
            <FieldLabel htmlFor="as-pq">
              {t("accounts.form.periodQuota")}
            </FieldLabel>
            <Input
              id="as-pq"
              inputMode="decimal"
              className="tabular-nums"
              aria-invalid={Boolean(errors.periodQuota)}
              {...register("periodQuota")}
            />
            {errors.periodQuota ? (
              <FieldError>{err(errors.periodQuota.message)}</FieldError>
            ) : (
              <FieldDescription>
                {t("accounts.form.periodQuotaHint")}
              </FieldDescription>
            )}
          </Field>
        )}
        {a.period !== null && <PeriodCell account={a} now={now} />}
        <div className="grid gap-6 sm:grid-cols-2">
          <Field data-invalid={Boolean(errors.quota)}>
            <FieldLabel htmlFor="as-quota">
              {t("accounts.form.totalQuota")}
            </FieldLabel>
            <Input
              id="as-quota"
              inputMode="decimal"
              className="tabular-nums"
              aria-invalid={Boolean(errors.quota)}
              {...register("quota")}
            />
            {errors.quota ? (
              <FieldError>{err(errors.quota.message)}</FieldError>
            ) : (
              <FieldDescription>
                {t("accounts.form.totalQuotaHint")}
              </FieldDescription>
            )}
          </Field>
          <Field data-invalid={Boolean(errors.alertAt)}>
            <FieldLabel htmlFor="as-alert">
              {t("accounts.form.alertAt")}
            </FieldLabel>
            <div className="relative sm:max-w-32">
              <Input
                id="as-alert"
                inputMode="numeric"
                className="pr-7 tabular-nums"
                aria-invalid={Boolean(errors.alertAt)}
                {...register("alertAt")}
              />
              <span className="pointer-events-none absolute top-1/2 right-2.5 -translate-y-1/2 text-sm text-muted-foreground">
                %
              </span>
            </div>
            {errors.alertAt ? (
              <FieldError>{err(errors.alertAt.message)}</FieldError>
            ) : (
              <FieldDescription>
                {t("accounts.form.alertAtHint")}
              </FieldDescription>
            )}
          </Field>
        </div>
        <div className="grid gap-6 sm:grid-cols-2">
          <Field data-invalid={Boolean(errors.rpmLimit)}>
            <FieldLabel htmlFor="as-rpm">
              {t("accounts.form.rpmLimit")}
            </FieldLabel>
            <Input
              id="as-rpm"
              inputMode="numeric"
              className="tabular-nums"
              aria-invalid={Boolean(errors.rpmLimit)}
              {...register("rpmLimit")}
            />
            {errors.rpmLimit ? (
              <FieldError>{err(errors.rpmLimit.message)}</FieldError>
            ) : (
              <FieldDescription>
                {t("accounts.form.rpmLimitHint")}
              </FieldDescription>
            )}
          </Field>
          <Field data-invalid={Boolean(errors.tpmLimit)}>
            <FieldLabel htmlFor="as-tpm">
              {t("accounts.form.tpmLimit")}
            </FieldLabel>
            <Input
              id="as-tpm"
              inputMode="numeric"
              className="tabular-nums"
              aria-invalid={Boolean(errors.tpmLimit)}
              {...register("tpmLimit")}
            />
            {errors.tpmLimit ? (
              <FieldError>{err(errors.tpmLimit.message)}</FieldError>
            ) : (
              <FieldDescription>
                {t("accounts.form.tpmLimitHint")}
              </FieldDescription>
            )}
          </Field>
        </div>

        <FieldSeparator />

        <Controller
          control={control}
          name="enabled"
          render={({ field }) => (
            <Field orientation="horizontal">
              <FieldContent>
                <FieldLabel htmlFor="as-enabled">
                  {t("accounts.form.enabled")}
                </FieldLabel>
                <FieldDescription>
                  {t("accounts.form.enabledHint")}
                </FieldDescription>
              </FieldContent>
              <Switch
                id="as-enabled"
                checked={field.value}
                onCheckedChange={field.onChange}
              />
            </Field>
          )}
        />
      </FieldGroup>
    </SettingsCard>
  )
}

/**
 * The account's balance as it stands, and what switching billing does
 * with it (see `billingSwitch`). Switching to prepaid with nothing left
 * offers to pay in, in the same save, so requests are not refused.
 */
function BillingNow({
  account,
  to,
  amount,
}: {
  account: User
  to: "prepaid" | "postpaid"
  /** The field to pay in with the switch. */
  amount: ReactNode
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const change = billingSwitch(account, to)
  return (
    <div className="flex flex-col gap-3">
      <p className="text-sm">
        {t("accounts.form.balanceNow", {
          balance: balanceText(t, account.balance, account.billing, lang),
        })}
      </p>
      {change.kind === "blocked" && (
        <>
          <Alert className="border-warning/40 text-warning">
            <TriangleAlert />
            <AlertDescription className="text-warning">
              {change.owed > 0
                ? t("accounts.form.toPrepaidOwed", {
                    owed: usd(change.owed, lang),
                  })
                : t("accounts.form.toPrepaidEmpty")}
            </AlertDescription>
          </Alert>
          {amount}
        </>
      )}
      {change.kind === "credit" && (
        <Alert>
          <Info />
          <AlertDescription>
            {t("accounts.form.toPostpaidCredit", {
              left: usd(change.left, lang),
            })}
          </AlertDescription>
        </Alert>
      )}
    </div>
  )
}

/** The "Groups" tab: the private groups the account may use. Public ones
 * are open to every account. */
export function GroupsTab({ account: a }: { account: User }) {
  const { t } = useTranslation()
  const groups = useQuery(groupsQuery)
  const apiKeys = useQuery(apiKeysQuery)
  const form = useAccountForm(a)
  const save = useAccountSave(a, form, GROUPS)
  const picked = useWatch({ control: form.control, name: "groups" })
  const publicGroups = (groups.data ?? []).filter(
    (g) => g.visibility === "public"
  )
  const privateGroups = (groups.data ?? []).filter(
    (g) => g.visibility !== "public"
  )
  // Groups being taken away that the account's API keys still use:
  // saving unbinds them. Public groups stay open whatever is assigned.
  const dropped = new Set(a.groups.filter((g) => !picked.includes(String(g))))
  for (const g of publicGroups) dropped.delete(g.id)
  const losing = (apiKeys.data ?? []).filter(
    (tk) => tk.user_id === a.id && tk.groups?.some((g) => dropped.has(g))
  )
  return (
    <SettingsCard
      form={form}
      title={t("accounts.form.sectionGroups")}
      description={t("accounts.form.sectionGroupsHint")}
      onSave={(v) => save.mutate(v)}
      error={save.error}
      pending={save.isPending}
    >
      <FieldGroup>
        <Field>
          {privateGroups.length > 0 ? (
            <Controller
              control={form.control}
              name="groups"
              render={({ field }) => (
                <ToggleGroup
                  type="multiple"
                  variant="outline"
                  size="sm"
                  spacing={2}
                  className="flex-wrap justify-start"
                  value={field.value}
                  onValueChange={field.onChange}
                >
                  {privateGroups.map((g) => (
                    <ToggleGroupItem
                      key={g.id}
                      value={String(g.id)}
                      className="h-auto border-dashed p-0.5 opacity-60 data-[state=on]:border-solid data-[state=on]:border-transparent data-[state=on]:bg-transparent data-[state=on]:opacity-100"
                    >
                      <GroupModelsTag id={g.id} name={g.name} />
                    </ToggleGroupItem>
                  ))}
                </ToggleGroup>
              )}
            />
          ) : (
            <p className="text-sm text-muted-foreground">
              {t("apiKeys.form.noGroupsYet")}
            </p>
          )}
          <FieldDescription>
            {picked.length === 0 && publicGroups.length === 0
              ? t("accounts.form.groupsNone")
              : t("accounts.form.groupsHint")}
          </FieldDescription>
          {publicGroups.length > 0 && (
            <div className="flex flex-wrap items-center gap-1.5 text-sm text-muted-foreground">
              {t("accounts.form.publicGroups")}
              {publicGroups.map((g) => (
                <GroupModelsTag key={g.id} id={g.id} name={g.name} />
              ))}
            </div>
          )}
        </Field>
        {losing.length > 0 && (
          <Alert>
            <TriangleAlert />
            <AlertDescription>
              {t("accounts.form.groupsLosing", {
                count: losing.length,
                names: losing.map((tk) => tk.name).join(t("common.listSep")),
              })}
            </AlertDescription>
          </Alert>
        )}
      </FieldGroup>
    </SettingsCard>
  )
}

/**
 * The account's name, notes and tags, and for a team its member limit
 * and organization, in a dialog from its page's header. It starts from
 * the account each time it opens; saving closes it.
 */
export function AccountSettingsDialog({
  account,
  open,
  onOpenChange,
}: {
  account: User
  open: boolean
  onOpenChange: (open: boolean) => void
}) {
  const { t } = useTranslation()
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>{t("accountSettings.title")}</DialogTitle>
          <DialogDescription>
            {t("accounts.form.sectionBasicsHint")}
          </DialogDescription>
        </DialogHeader>
        {open && (
          <BasicsForm account={account} onDone={() => onOpenChange(false)} />
        )}
      </DialogContent>
    </Dialog>
  )
}

function BasicsForm({
  account: a,
  onDone,
}: {
  account: User
  onDone: () => void
}) {
  const { t } = useTranslation()
  const tagKeys = useQuery(tagKeysQuery)
  const team = a.kind === "team"
  const orgs = useQuery({ ...orgsQuery("platform"), enabled: team })
  const form = useAccountForm(a)
  const save = useAccountSave(a, form, BASICS, onDone)
  const { register, control, formState } = form
  const errors = formState.errors
  const err = (m?: string) =>
    m ? t(m as "accounts.form.nameRequired") : undefined
  const org = useWatch({ control, name: "org" })
  return (
    <form
      noValidate
      className="flex flex-col gap-4"
      onSubmit={form.handleSubmit((v) => save.mutate(v))}
    >
      <FieldGroup>
        <Field data-invalid={Boolean(errors.name)}>
          <FieldLabel htmlFor="as-name">
            {t(team ? "accounts.form.teamName" : "accounts.form.name")}
          </FieldLabel>
          <Input
            id="as-name"
            autoComplete="off"
            aria-invalid={Boolean(errors.name)}
            {...register("name")}
          />
          {errors.name ? (
            <FieldError>{err(errors.name.message)}</FieldError>
          ) : (
            <FieldDescription>
              {t(
                team ? "accounts.form.teamNameHint" : "accounts.form.nameHint"
              )}
            </FieldDescription>
          )}
        </Field>
        {team && (
          <div className="grid gap-4 sm:grid-cols-2">
            <Field data-invalid={Boolean(errors.memberLimit)}>
              <FieldLabel htmlFor="as-members">
                {t("accounts.form.memberLimit")}
              </FieldLabel>
              <Input
                id="as-members"
                inputMode="numeric"
                className="tabular-nums"
                aria-invalid={Boolean(errors.memberLimit)}
                {...register("memberLimit")}
              />
              {errors.memberLimit ? (
                <FieldError>{err(errors.memberLimit.message)}</FieldError>
              ) : (
                <FieldDescription>
                  {t(
                    a.member_limit !== null && a.members > a.member_limit
                      ? "accounts.form.memberLimitOver"
                      : "accounts.form.memberLimitHint",
                    { count: a.members }
                  )}
                </FieldDescription>
              )}
            </Field>
            <Field>
              <FieldLabel htmlFor="as-org">{t("accounts.form.org")}</FieldLabel>
              <Controller
                control={control}
                name="org"
                render={({ field }) => (
                  <Select
                    value={field.value === "" ? NO_ORG : field.value}
                    onValueChange={(v) => field.onChange(v === NO_ORG ? "" : v)}
                  >
                    <SelectTrigger id="as-org" className="w-full">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectGroup>
                        <SelectItem value={NO_ORG}>
                          {t("accounts.form.noOrg")}
                        </SelectItem>
                        {(orgs.data ?? []).map((o) => (
                          <SelectItem key={o.id} value={String(o.id)}>
                            {o.name}
                          </SelectItem>
                        ))}
                      </SelectGroup>
                    </SelectContent>
                  </Select>
                )}
              />
              <FieldDescription>
                {a.org && org !== String(a.org.id)
                  ? t("orgs.removeTeamImpact")
                  : t("accounts.form.orgHint")}
              </FieldDescription>
            </Field>
          </div>
        )}
        <Field>
          <FieldLabel htmlFor="as-remark">
            {t("accounts.form.remark")}
          </FieldLabel>
          <Textarea
            id="as-remark"
            rows={2}
            placeholder={t("accounts.form.remarkPlaceholder")}
            {...register("remark")}
          />
        </Field>
        <Field>
          <FieldLabel>{t("tags.title")}</FieldLabel>
          <Controller
            control={control}
            name="tags"
            render={({ field }) => (
              <TagEditor
                value={field.value}
                onChange={field.onChange}
                suggestions={tagKeys.data}
              />
            )}
          />
          <FieldDescription>{t("tags.accountHint")}</FieldDescription>
        </Field>
      </FieldGroup>
      {save.error && (
        <p role="alert" className="line-clamp-2 text-sm text-destructive">
          {errorText(t, save.error)}
        </p>
      )}
      <DialogFooter>
        <Button type="button" variant="outline" onClick={onDone}>
          {t("common.cancel")}
        </Button>
        <Button type="submit" disabled={!formState.isDirty || save.isPending}>
          {save.isPending && <Spinner data-icon="inline-start" />}
          {t("common.save")}
        </Button>
      </DialogFooter>
    </form>
  )
}
