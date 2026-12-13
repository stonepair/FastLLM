import { zodResolver } from "@hookform/resolvers/zod"
import { useMutation, useQuery } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { TriangleAlert } from "lucide-react"
import { Controller, useForm, useWatch } from "react-hook-form"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import {
  createUser,
  tagKeysQuery,
  updateUser,
  usersQuery,
  checkLogin,
} from "@/api/accounts"
import { groupsQuery } from "@/api/groups"
import { useCanWrite } from "@/app/can"
import { useCrumbs } from "@/app/crumbs"
import { listView } from "@/app/last-list"
import { FormSection } from "@/components/form-section"
import { useUnsavedChanges } from "@/hooks/use-unsaved-changes"
import { QueryError } from "@/components/query-error"
import { Alert, AlertDescription } from "@/components/ui/alert"
import { Button } from "@/components/ui/button"
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldError,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { Switch } from "@/components/ui/switch"
import { Textarea } from "@/components/ui/textarea"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { errorText } from "@/i18n/errors"
import { cn } from "@/lib/utils"
import { TagEditor } from "@/components/tag-editor"
import { micro } from "@/lib/money"
import { defaults, schema, toUpdate, type Values } from "./account-form"
import { PERIODS } from "@/lib/quota-form"
import { OwnerFields } from "./owner-fields"
import { orgsQuery } from "@/api/orgs"
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { GroupModelsTag } from "@/routes/groups/group-models"

/** The select's value for "no organization" (a select needs one). */
const NO_ORG = "none"

/**
 * `/users/new` and `/teams/new`. An account is edited on its own page
 * (`account-settings.tsx`), not through this form.
 */
export function AccountEditorPage({ kind }: { kind: "personal" | "team" }) {
  const users = useQuery(usersQuery)
  if (users.error)
    return <QueryError error={users.error} retry={users.refetch} />
  if (!users.data)
    return (
      <div className="mx-auto flex w-full max-w-5xl flex-col gap-4">
        <Skeleton className="h-8 w-48" />
        <Skeleton className="h-64 w-full" />
      </div>
    )
  return <AccountForm kind={kind} />
}

/** The new-account form: every part at once, with its owner's login. */
function AccountForm({ kind: startKind }: { kind: "personal" | "team" }) {
  const { t } = useTranslation()
  // A new account's kind is fixed by where it is made (`/users/new` or
  // `/teams/new`) and never changes after.
  const team = startKind === "team"
  const list = team ? "/teams" : "/users"
  const createTitle = t(
    team ? "accounts.form.createTeamTitle" : "accounts.form.createTitle"
  )
  useCrumbs({ label: createTitle })
  const canWrite = useCanWrite("accounts")
  const navigate = useNavigate()
  const groups = useQuery(groupsQuery)
  const tagKeys = useQuery(tagKeysQuery)
  const orgs = useQuery(orgsQuery("platform"))
  const form = useForm<Values>({
    resolver: zodResolver(schema(true)),
    defaultValues: { ...defaults(), kind: startKind },
  })
  const { register, control, formState } = form
  const errors = formState.errors
  const err = (m?: string) =>
    m ? t(m as "accounts.form.nameRequired") : undefined
  const kind = useWatch({ control, name: "kind" })
  const [billing, period, periodQuota, quota, picked] = useWatch({
    control,
    name: ["billing", "period", "periodQuota", "quota", "groups"],
  })
  const unlimited =
    billing === "postpaid" &&
    (period === "none" || periodQuota === "") &&
    quota === ""

  // Up a level: back to the list as it was left.
  const back = () => void navigate(listView(list))
  // Leaving with changes asks first; saving lets the page go.
  const unsaved = useUnsavedChanges(formState.isDirty)

  const save = useMutation({
    mutationFn: async (v: Values) => {
      const settings = toUpdate(v)
      // Checked once more right before saving: the name may have been
      // taken since it was typed. The server checks too.
      {
        const c = await checkLogin(v.ownerUsername.trim())
        if (!c.free) {
          form.setError("ownerUsername", {
            message:
              c.problem === "taken"
                ? "accounts.form.usernameTakenShort"
                : "members.form.usernameHint",
          })
          throw new Error(t("accounts.form.fixUsername"))
        }
      }
      const made = await createUser({
        name: settings.name ?? "",
        balance: v.balance === "" ? null : micro(v.balance),
        kind: v.kind,
        ...(v.kind === "team" && v.org !== "" && { org_id: Number(v.org) }),
        owner: {
          username: v.ownerUsername,
          password: v.ownerPassword,
        },
      })
      // Create takes only the name and balance; the rest is an update.
      const { name: _, ...rest } = settings
      void _
      return updateUser(made.id, rest)
    },
    onSuccess: async (saved) => {
      unsaved.release()
      toast.success(t("accounts.created", { name: saved.name }))
      await navigate({
        to: "/users/$id",
        params: { id: saved.sid },
        replace: true,
      })
    },
  })

  const publicGroups = (groups.data ?? []).filter(
    (g) => g.visibility === "public"
  )

  return (
    <form
      noValidate
      className="mx-auto flex w-full max-w-5xl flex-col"
      onSubmit={form.handleSubmit((v) => save.mutate(v))}
    >
      <div className="flex flex-col gap-1 pb-6">
        <h1 className="truncate text-xl font-semibold tracking-tight">
          {createTitle}
        </h1>
        <p className="text-sm text-muted-foreground">
          {t(
            team ? "accounts.form.descriptionTeam" : "accounts.form.description"
          )}
        </p>
      </div>

      <FormSection
        id="section-basics"
        title={t("accounts.form.sectionBasics")}
        description={t("accounts.form.sectionBasicsHint")}
      >
        <Field data-invalid={Boolean(errors.name)} className="sm:max-w-sm">
          <FieldLabel htmlFor="a-name">
            {t(team ? "accounts.form.teamName" : "accounts.form.name")}
          </FieldLabel>
          <Input
            id="a-name"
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
        {kind === "team" && (
          <Field
            data-invalid={Boolean(errors.memberLimit)}
            className="sm:max-w-56"
          >
            <FieldLabel htmlFor="a-members">
              {t("accounts.form.memberLimit")}
            </FieldLabel>
            <Input
              id="a-members"
              inputMode="numeric"
              className="tabular-nums"
              aria-invalid={Boolean(errors.memberLimit)}
              {...register("memberLimit")}
            />
            {errors.memberLimit ? (
              <FieldError>{err(errors.memberLimit.message)}</FieldError>
            ) : (
              <FieldDescription>
                {t("accounts.form.memberLimitNew")}
              </FieldDescription>
            )}
          </Field>
        )}
        {kind === "team" && (
          <Field className="sm:max-w-sm">
            <FieldLabel htmlFor="a-org">{t("accounts.form.org")}</FieldLabel>
            <Controller
              control={control}
              name="org"
              render={({ field }) => (
                <Select
                  value={field.value === "" ? NO_ORG : field.value}
                  onValueChange={(v) => field.onChange(v === NO_ORG ? "" : v)}
                  disabled={!canWrite}
                >
                  <SelectTrigger id="a-org" className="w-full">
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
            <FieldDescription>{t("accounts.form.orgHint")}</FieldDescription>
          </Field>
        )}
        <OwnerFields
          control={control}
          register={register}
          errors={errors}
          setValue={form.setValue}
          team={kind === "team"}
        />
        <Field>
          <FieldLabel htmlFor="a-remark">
            {t("accounts.form.remark")}
          </FieldLabel>
          <Textarea
            id="a-remark"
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
                disabled={!canWrite}
              />
            )}
          />
          <FieldDescription>{t("tags.accountHint")}</FieldDescription>
        </Field>
      </FormSection>

      <FormSection
        id="section-billing"
        title={t("accounts.form.sectionBilling")}
        description={t("accounts.form.sectionBillingHint")}
      >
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
        {billing === "prepaid" && (
          <Field data-invalid={Boolean(errors.balance)} className="sm:max-w-56">
            <FieldLabel htmlFor="a-balance">
              {t("accounts.form.initialBalance")}
            </FieldLabel>
            <Input
              id="a-balance"
              inputMode="decimal"
              className="tabular-nums"
              aria-invalid={Boolean(errors.balance)}
              {...register("balance")}
            />
            {errors.balance ? (
              <FieldError>{err(errors.balance.message)}</FieldError>
            ) : (
              <FieldDescription>
                {t("accounts.form.initialBalanceHint")}
              </FieldDescription>
            )}
          </Field>
        )}
      </FormSection>

      <FormSection
        id="section-quota"
        title={t("accounts.form.sectionQuota")}
        description={t("accounts.form.sectionQuotaHint")}
      >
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
            <FieldLabel htmlFor="a-pq">
              {t("accounts.form.periodQuota")}
            </FieldLabel>
            <Input
              id="a-pq"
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
        <div className="grid gap-6 sm:grid-cols-2">
          <Field data-invalid={Boolean(errors.quota)}>
            <FieldLabel htmlFor="a-quota">
              {t("accounts.form.totalQuota")}
            </FieldLabel>
            <Input
              id="a-quota"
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
            <FieldLabel htmlFor="a-alert">
              {t("accounts.form.alertAt")}
            </FieldLabel>
            <div className="relative sm:max-w-32">
              <Input
                id="a-alert"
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
            <FieldLabel htmlFor="a-rpm">
              {t("accounts.form.rpmLimit")}
            </FieldLabel>
            <Input
              id="a-rpm"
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
            <FieldLabel htmlFor="a-tpm">
              {t("accounts.form.tpmLimit")}
            </FieldLabel>
            <Input
              id="a-tpm"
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
        <Controller
          control={control}
          name="enabled"
          render={({ field }) => (
            <Field orientation="horizontal">
              <FieldContent>
                <FieldLabel htmlFor="a-enabled">
                  {t("accounts.form.enabled")}
                </FieldLabel>
                <FieldDescription>
                  {t("accounts.form.enabledHint")}
                </FieldDescription>
              </FieldContent>
              <Switch
                id="a-enabled"
                checked={field.value}
                onCheckedChange={field.onChange}
              />
            </Field>
          )}
        />
      </FormSection>

      <FormSection
        id="section-groups"
        title={t("accounts.form.sectionGroups")}
        description={t("accounts.form.sectionGroupsHint")}
      >
        <Field>
          <FieldLabel>{t("accounts.form.groups")}</FieldLabel>
          {groups.data && groups.data.some((g) => g.visibility !== "public") ? (
            <Controller
              control={control}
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
                  disabled={!canWrite}
                >
                  {groups.data
                    .filter((g) => g.visibility !== "public")
                    .map((g) => (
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
      </FormSection>

      {canWrite && (
        <div className="sticky bottom-0 flex items-center justify-end gap-2 border-t bg-background/95 py-3 backdrop-blur">
          {save.error && (
            <p
              role="alert"
              className="mr-auto line-clamp-2 text-sm text-destructive"
            >
              {errorText(t, save.error)}
            </p>
          )}
          <Button
            type="button"
            variant="outline"
            onClick={() => {
              unsaved.release()
              back()
            }}
          >
            {t("common.cancel")}
          </Button>
          <Button type="submit" disabled={save.isPending}>
            {save.isPending && <Spinner data-icon="inline-start" />}
            {t("accounts.create")}
          </Button>
        </div>
      )}

      {unsaved.guard}
    </form>
  )
}
