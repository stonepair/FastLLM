import { useState, type ReactNode } from "react"
import { zodResolver } from "@hookform/resolvers/zod"
import { useMutation, useQuery } from "@tanstack/react-query"
import { TriangleAlert, ChevronDown, ChevronsUpDown } from "lucide-react"
import { Controller, useForm, useWatch } from "react-hook-form"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import {
  createUser,
  tagKeysQuery,
  updateUser,
  checkLogin,
} from "@/api/accounts"
import { groupsQuery } from "@/api/groups"
import { useCanWrite } from "@/app/can"
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from "@/components/ui/collapsible"
import {
  Command,
  CommandInput,
  CommandList,
  CommandItem,
  CommandEmpty,
} from "@/components/ui/command"
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover"
import { useUnsavedChanges } from "@/hooks/use-unsaved-changes"
import { Alert, AlertDescription } from "@/components/ui/alert"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Button } from "@/components/ui/button"
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldError,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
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
import { GroupModelsTag } from "@/routes/groups/group-models"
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

/** The select's value for "no organization" (a select needs one). */
const NO_ORG = "none"

export function CreateAccountDialog({
  kind: startKind,
  onClose,
}: {
  kind: "personal" | "team"
  onClose: () => void
}) {
  const { t } = useTranslation()
  const team = startKind === "team"
  const createTitle = t(
    team ? "accounts.form.createTeamTitle" : "accounts.form.createTitle"
  )
  const canWrite = useCanWrite("accounts")
  const groups = useQuery(groupsQuery)
  const tagKeys = useQuery(tagKeysQuery)
  const orgs = useQuery({ ...orgsQuery("platform"), enabled: team })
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
    onSuccess: (saved) => {
      unsaved.release()
      toast.success(t("accounts.created", { name: saved.name }))
      onClose()
    },
  })

  const [limitsOpen, setLimitsOpen] = useState(false)
  const [moreOpen, setMoreOpen] = useState(false)
  const [rpm, tpm, enabled, members, tags, remark] = useWatch({
    control,
    name: ["rpmLimit", "tpmLimit", "enabled", "memberLimit", "tags", "remark"],
  })
  const allGroups = groups.data ?? []
  const available = allGroups.filter(
    (g) => g.visibility === "public" || picked.includes(String(g.id))
  )
  const limits = [
    period !== "none" &&
      t(`accounts.periodName.${period}`) + " $" + periodQuota,
    quota && "$" + quota,
    rpm && rpm + " RPM",
    tpm && tpm + " TPM",
  ]
    .filter(Boolean)
    .join(" · ")
  const more = [
    enabled ? t("accounts.form.enabled") : t("accounts.disabled"),
    team && members && t("accounts.form.memberLimit") + " " + members,
    tags.length > 0 && t("tags.title"),
    remark && t("accounts.form.remark"),
  ]
    .filter(Boolean)
    .join(" · ")
  const fields = (
    <>
      <div className={cn("grid gap-4", team && "sm:grid-cols-2")}>
        <Field data-invalid={Boolean(errors.name)}>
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
          ) : null}
        </Field>
        {kind === "team" && (
          <Field>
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
          </Field>
        )}
      </div>
      <OwnerFields
        control={control}
        register={register}
        errors={errors}
        setValue={form.setValue}
        team={kind === "team"}
      />
      <div className="grid gap-4 sm:grid-cols-2">
        <Field>
          <FieldLabel id="billing-label">
            {t("accounts.form.sectionBilling")}
          </FieldLabel>
          <Controller
            control={control}
            name="billing"
            render={({ field }) => (
              <ToggleGroup
                aria-labelledby="billing-label"
                type="single"
                variant="outline"
                className="w-full"
                value={field.value}
                onValueChange={(v) => v && field.onChange(v)}
              >
                {(["prepaid", "postpaid"] as const).map((b) => (
                  <ToggleGroupItem
                    key={b}
                    value={b}
                    className="flex-1"
                    title={t(`accounts.${b}Hint`)}
                  >
                    {t(`accounts.${b}`)}
                  </ToggleGroupItem>
                ))}
              </ToggleGroup>
            )}
          />
        </Field>
        {(billing === "prepaid" || errors.balance) && (
          <Field data-invalid={Boolean(errors.balance)}>
            <FieldLabel htmlFor="a-balance">
              {t("accounts.form.initialBalance")}
            </FieldLabel>
            <Input
              id="a-balance"
              placeholder="0.00"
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
      </div>
      {unlimited && (
        <Alert>
          <TriangleAlert />
          <AlertDescription>
            {t("accounts.form.postpaidUnlimited")}
          </AlertDescription>
        </Alert>
      )}
      <Field>
        <FieldLabel htmlFor="a-groups">
          {t("accounts.form.sectionGroups")}
        </FieldLabel>
        <Controller
          control={control}
          name="groups"
          render={({ field }) => (
            <Popover>
              <PopoverTrigger asChild>
                <Button
                  id="a-groups"
                  type="button"
                  variant="outline"
                  className="w-full min-w-0 justify-between font-normal"
                  disabled={!canWrite || !allGroups.length}
                >
                  <span className="truncate">
                    {groups.isPending
                      ? t("common.loading")
                      : available
                          .map((g) => g.name)
                          .join(t("common.listSep")) ||
                        t("accounts.form.groups")}
                  </span>
                  <ChevronsUpDown className="text-muted-foreground" />
                </Button>
              </PopoverTrigger>
              <PopoverContent
                align="start"
                className="max-h-[var(--radix-popover-content-available-height)] w-[var(--radix-popover-trigger-width)] gap-0 overflow-y-auto p-0"
              >
                <Command>
                  <CommandInput placeholder={t("common.search")} />
                  <CommandList className="max-h-52">
                    <CommandEmpty>{t("common.noData")}</CommandEmpty>
                    {allGroups.map((g) => {
                      const id = String(g.id)
                      const included = field.value.includes(id)
                      const isPublic = g.visibility === "public"
                      return (
                        <CommandItem
                          key={id}
                          value={id}
                          keywords={[g.name]}
                          disabled={isPublic}
                          className="data-[checked=true]:[&>svg]:opacity-100"
                          data-checked={isPublic || included}
                          onSelect={() =>
                            field.onChange(
                              included
                                ? field.value.filter((v) => v !== id)
                                : [...field.value, id]
                            )
                          }
                        >
                          <span className="truncate">{g.name}</span>
                          {isPublic && (
                            <span className="text-xs">
                              {t("accounts.form.publicAccess")}
                            </span>
                          )}
                        </CommandItem>
                      )
                    })}
                  </CommandList>
                </Command>
                {available.length > 0 && (
                  <div className="flex max-h-24 flex-wrap gap-1 overflow-auto border-t p-2">
                    {available.map((g) => (
                      <GroupModelsTag key={g.id} id={g.id} name={g.name} />
                    ))}
                  </div>
                )}
              </PopoverContent>
            </Popover>
          )}
        />
        {groups.error ? (
          <FieldError>{errorText(t, groups.error)}</FieldError>
        ) : (
          groups.data &&
          !available.length && (
            <FieldDescription>{t("accounts.form.groupsNone")}</FieldDescription>
          )
        )}
      </Field>
      <div className="divide-y border-t">
        <Options
          title={t("accounts.form.limits")}
          summary={limits || t("accounts.unlimited")}
          open={limitsOpen}
          onOpenChange={setLimitsOpen}
        >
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
          <div className="grid gap-4 sm:grid-cols-2">
            {(period !== "none" || errors.periodQuota) && (
              <Field data-invalid={Boolean(errors.periodQuota)}>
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
            {(period !== "none" || errors.alertAt) && (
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
            )}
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
          </div>
          <div className="grid gap-4 sm:grid-cols-2">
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
        </Options>
        <Options
          title={t("accounts.form.more")}
          summary={more}
          open={moreOpen}
          onOpenChange={setMoreOpen}
        >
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
        </Options>
      </div>
    </>
  )
  const actions = canWrite && (
    <div className="flex shrink-0 items-center justify-end gap-2 border-t px-4 py-3 sm:px-6">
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
        disabled={save.isPending}
        onClick={() => {
          unsaved.release()
          onClose()
        }}
      >
        {t("common.cancel")}
      </Button>
      <Button type="submit" disabled={save.isPending}>
        {save.isPending && <Spinner data-icon="inline-start" />}
        {t(team ? "accounts.createTeam" : "accounts.create")}
      </Button>
    </div>
  )
  const submit = form.handleSubmit(
    (v) => save.mutate(v),
    (invalid, event) => {
      if (
        invalid.periodQuota ||
        invalid.quota ||
        invalid.alertAt ||
        invalid.rpmLimit ||
        invalid.tpmLimit
      )
        setLimitsOpen(true)
      if (invalid.memberLimit || invalid.tags) setMoreOpen(true)
      const target = event?.target
      if (target instanceof HTMLFormElement)
        requestAnimationFrame(() =>
          target
            ?.querySelector<HTMLElement>('input[aria-invalid="true"]')
            ?.focus()
        )
    }
  )
  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open && !save.isPending) onClose()
      }}
    >
      <DialogContent
        className="max-h-[85svh] gap-0 overflow-hidden p-0 sm:max-w-[560px]"
        showCloseButton={!save.isPending}
      >
        <form
          noValidate
          onSubmit={submit}
          className="flex max-h-[85svh] min-w-0 flex-col"
        >
          <DialogHeader className="shrink-0 border-b p-4 pr-12 sm:px-6">
            <DialogTitle>{createTitle}</DialogTitle>
            <DialogDescription className="sr-only">
              {t(
                team
                  ? "accounts.form.descriptionTeam"
                  : "accounts.form.description"
              )}
            </DialogDescription>
          </DialogHeader>
          <div className="min-h-0 space-y-4 overflow-y-auto px-4 pt-4 pb-1 sm:px-6">
            {fields}
          </div>
          {actions}
          {unsaved.guard}
        </form>
      </DialogContent>
    </Dialog>
  )
}

function Options({
  title,
  summary,
  open,
  onOpenChange,
  children,
}: {
  title: string
  summary: string
  open: boolean
  onOpenChange: (open: boolean) => void
  children: ReactNode
}) {
  return (
    <Collapsible open={open} onOpenChange={onOpenChange}>
      <CollapsibleTrigger
        type="button"
        className="group flex w-full items-center gap-2 rounded-sm py-3 text-sm font-medium hover:text-primary focus-visible:ring-2 focus-visible:ring-ring"
      >
        <ChevronDown className="size-4 shrink-0 -rotate-90 text-muted-foreground transition-transform group-data-[state=open]:rotate-0" />
        <span className="shrink-0">{title}</span>
        <span className="ml-auto truncate text-xs font-normal text-muted-foreground">
          {summary}
        </span>
      </CollapsibleTrigger>
      <CollapsibleContent className="space-y-4 pb-4">
        {children}
      </CollapsibleContent>
    </Collapsible>
  )
}
