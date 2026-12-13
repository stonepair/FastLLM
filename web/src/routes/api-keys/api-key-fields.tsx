/**
 * The API key form's field groups, shared by the dialogs that make and
 * edit API keys, and an API key's change history.
 */

import { useMemo, useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { ChevronRight } from "lucide-react"
import { Controller, type useForm, useWatch } from "react-hook-form"
import type { TFunction } from "i18next"
import { useTranslation } from "react-i18next"

import { upstreamsQuery } from "@/api/upstreams"
import { groupsQuery } from "@/api/groups"
import { apiKeyHistoryQuery } from "@/api/api-keys"
import type { ApiKey, Upstream, Group, User } from "@/api/types"
import {
  type FieldLabels,
  PagedAuditHistory,
} from "@/components/audit-timeline"
import { TitleHelp } from "@/components/title-help"
import { Button } from "@/components/ui/button"
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from "@/components/ui/collapsible"
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldError,
  FieldLabel,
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
import { Switch } from "@/components/ui/switch"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { usd } from "@/lib/format"
import { MONEY, micro } from "@/lib/money"
import { cn } from "@/lib/utils"
import {
  GroupModelsTag,
  ModelListDialog,
  offeredModelStates,
} from "@/routes/groups/group-models"
import {
  dayOf,
  endOfDay,
  EXPIRY_DAYS,
  LIMITS,
  type Values,
} from "./api-key-form"

/** The form's controls and its errors, as the field groups take them. */
type FormOf = ReturnType<typeof useForm<Values>>

function useFieldText(form: FormOf) {
  const { t } = useTranslation()
  const errors = form.formState.errors
  const err = (m?: string) =>
    m ? t(m as "apiKeys.form.nameRequired") : undefined
  return { t, errors, err, register: form.register, control: form.control }
}

/** A field's label: its name, a star when required, and what it is for
 * behind an ⓘ rather than under the field. */
function Label({
  htmlFor,
  children,
  required,
  help,
}: {
  htmlFor?: string
  children: string
  required?: boolean
  help?: string
}) {
  return (
    <span className="flex items-center gap-1.5">
      <FieldLabel htmlFor={htmlFor}>
        {children}
        {required && (
          <span aria-hidden className="text-destructive">
            *
          </span>
        )}
      </FieldLabel>
      {help && (
        <TitleHelp label={children}>
          <span className="block">{help}</span>
        </TitleHelp>
      )}
    </span>
  )
}

/** When the chosen expiry falls, to the minute, in the browser's time. */
export function expiresOn(
  v: Pick<Values, "expiry" | "expiryDate">,
  keep: number | null | undefined,
  lang: string
): string | null {
  let secs: number | null
  if (v.expiry === "never") secs = null
  else if (v.expiry === "keep") secs = keep ?? null
  else if (v.expiry === "custom")
    secs = v.expiryDate === "" ? null : endOfDay(v.expiryDate)
  else secs = Math.floor(Date.now() / 1000) + Number(v.expiry) * 86_400
  if (secs === null) return null
  // Named fields: `dateStyle`/`timeStyle` cannot be combined with
  // `timeZoneName` (the browser throws).
  return new Intl.DateTimeFormat(lang, {
    year: "numeric",
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
    timeZoneName: "short",
  }).format(new Date(secs * 1000))
}

/** Name and expiry. `keep` is an existing API key's expiry, offered as
 * the choice that leaves it. */
export function BasicsFields({
  form,
  today,
  keep,
}: {
  form: FormOf
  today: number
  keep?: number | null
}) {
  const { t, errors, err, register, control } = useFieldText(form)
  const { i18n } = useTranslation()
  const [expiry, expiryDate] = useWatch({
    control,
    name: ["expiry", "expiryDate"],
  })
  const on = expiresOn({ expiry, expiryDate }, keep, i18n.language)
  return (
    <>
      <Field data-invalid={Boolean(errors.name)}>
        <Label htmlFor="t-name" required help={t("apiKeys.form.nameHint")}>
          {t("apiKeys.form.name")}
        </Label>
        <Input
          id="t-name"
          autoComplete="off"
          placeholder={t("apiKeys.form.namePlaceholder")}
          aria-invalid={Boolean(errors.name)}
          {...register("name")}
        />
        {errors.name && <FieldError>{err(errors.name.message)}</FieldError>}
      </Field>
      <Field data-invalid={Boolean(errors.expiryDate)}>
        <Label htmlFor="t-expiry" required help={t("apiKeys.form.expiryHint")}>
          {t("apiKeys.form.expiry")}
        </Label>
        <Controller
          control={control}
          name="expiry"
          render={({ field }) => (
            <Select value={field.value} onValueChange={field.onChange}>
              <SelectTrigger id="t-expiry" className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectGroup>
                  {keep !== null && keep !== undefined && (
                    <SelectItem value="keep">
                      {t("apiKeys.form.expiryKeep")}
                    </SelectItem>
                  )}
                  <SelectItem value="never">
                    {t("apiKeys.form.expiryNever")}
                  </SelectItem>
                  {EXPIRY_DAYS.map((d) => (
                    <SelectItem key={d} value={String(d)}>
                      {t("apiKeys.form.expiryIn", { days: d })}
                    </SelectItem>
                  ))}
                  <SelectItem value="custom">
                    {t("apiKeys.form.expiryCustom")}
                  </SelectItem>
                </SelectGroup>
              </SelectContent>
            </Select>
          )}
        />
        {expiry === "custom" && (
          <Input
            type="date"
            aria-label={t("apiKeys.form.expiryDate")}
            aria-invalid={Boolean(errors.expiryDate)}
            min={dayOf(today)}
            {...register("expiryDate")}
          />
        )}
        {errors.expiryDate ? (
          <FieldError>{err(errors.expiryDate.message)}</FieldError>
        ) : (
          // "Never" already says it all; a date is worth spelling out.
          on && (
            <FieldDescription>
              {t("apiKeys.form.expiresOn", { when: on })}
            </FieldDescription>
          )
        )}
      </Field>
    </>
  )
}

/** The groups it may use, and what they reach. `account` is the paying
 * account, whose groups bound the choice; an admin's own may use all. */
export function AccessFields({
  form,
  account: found,
}: {
  form: FormOf
  account?: User
}) {
  const { t, errors, err, control } = useFieldText(form)
  const groups = useQuery(groupsQuery)
  const upstreams = useQuery(upstreamsQuery)
  const picked = useWatch({ control, name: "groups" })
  const chosen = (groups.data ?? []).filter((g) =>
    picked.includes(String(g.id))
  )
  const account = found?.admin ? undefined : found
  const outside = account
    ? chosen.filter((g) => !account.groups.includes(g.id))
    : []
  return (
    <>
      <Field data-invalid={Boolean(errors.groups)}>
        <Label
          required
          help={
            account
              ? t("apiKeys.form.groupsOfAccount", { account: account.name })
              : t("apiKeys.form.groupsHint")
          }
        >
          {t("apiKeys.form.pickGroups")}
        </Label>
        {groups.data && groups.data.length > 0 ? (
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
              >
                {groups.data.map((g) => (
                  <ToggleGroupItem
                    key={g.id}
                    value={String(g.id)}
                    disabled={
                      account !== undefined &&
                      !account.groups.includes(g.id) &&
                      !field.value.includes(String(g.id))
                    }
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
        {errors.groups ? (
          <FieldError>{err(errors.groups.message)}</FieldError>
        ) : (
          outside.length > 0 &&
          account && (
            <FieldError>
              {t("apiKeys.form.groupsOutside", {
                account: account.name,
                groups: outside.map((g) => g.name).join("、"),
              })}
            </FieldError>
          )
        )}
      </Field>
      <Reach
        groups={chosen}
        upstreams={upstreams.data ?? []}
        now={upstreams.dataUpdatedAt}
      />
    </>
  )
}

/** What the credit limit does, said once: the amount, how often it
 * starts again, and when. */
function limitText(
  t: TFunction,
  amount: string,
  reset: Values["reset"]
): string {
  return reset === "never"
    ? t("apiKeys.form.limitEffectTotal", { amount })
    : t(`apiKeys.form.limitEffect.${reset}`, { amount })
}

/**
 * Spend and rate limits. The credit limit is a preset (or typed) amount
 * and how often it starts again: never (a total over the API key's life)
 * or each day, week or month in the gateway's time zone. Under an
 * "Advanced" fold when `folded`, closed unless something is set or wrong.
 * `withEnabled` adds the on/off switch (the edit page; a new key is on).
 */
export function LimitsFields({
  form,
  folded = false,
  withEnabled = true,
}: {
  form: FormOf
  folded?: boolean
  withEnabled?: boolean
}) {
  const { t, errors, err, register, control } = useFieldText(form)
  const { i18n } = useTranslation()
  const [limit, spend, reset, rpm, tpm] = useWatch({
    control,
    name: ["limit", "spendLimit", "reset", "rpmLimit", "tpmLimit"],
  })
  const set = limit !== "none" || rpm !== "" || tpm !== ""
  const wrong = Boolean(errors.spendLimit || errors.rpmLimit || errors.tpmLimit)
  const [open, setOpen] = useState(set)
  const amount =
    limit === "none"
      ? null
      : limit === "custom"
        ? spend !== "" && MONEY.test(spend.trim())
          ? usd(micro(spend), i18n.language)
          : null
        : usd(micro(limit), i18n.language)
  const body = (
    <div className="flex flex-col gap-5 rounded-lg border p-4">
      <span className="text-sm font-medium">{t("apiKeys.form.keyLimit")}</span>
      <Field data-invalid={Boolean(errors.spendLimit)}>
        <Label htmlFor="t-limit" help={t("apiKeys.form.spendLimitHint")}>
          {t("apiKeys.form.spendLimit")}
        </Label>
        <Controller
          control={control}
          name="limit"
          render={({ field }) => (
            <Select value={field.value} onValueChange={field.onChange}>
              <SelectTrigger id="t-limit" className="w-full">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectGroup>
                  <SelectItem value="none">
                    {t("apiKeys.form.limitNone")}
                  </SelectItem>
                  {LIMITS.map((d) => (
                    <SelectItem key={d} value={d}>
                      {usd(micro(d), i18n.language)}
                    </SelectItem>
                  ))}
                  <SelectItem value="custom">
                    {t("apiKeys.form.limitCustom")}
                  </SelectItem>
                </SelectGroup>
              </SelectContent>
            </Select>
          )}
        />
        {limit === "custom" && (
          <Input
            inputMode="decimal"
            className="tabular-nums"
            placeholder={t("apiKeys.form.limitCustomPlaceholder")}
            aria-label={t("apiKeys.form.spendLimit")}
            aria-invalid={Boolean(errors.spendLimit)}
            {...register("spendLimit")}
          />
        )}
        {errors.spendLimit ? (
          <FieldError>{err(errors.spendLimit.message)}</FieldError>
        ) : (
          amount && (
            <FieldDescription>{limitText(t, amount, reset)}</FieldDescription>
          )
        )}
      </Field>
      {limit !== "none" && (
        <Field>
          <Label htmlFor="t-reset" help={t("apiKeys.form.resetHint")}>
            {t("apiKeys.form.reset")}
          </Label>
          <Controller
            control={control}
            name="reset"
            render={({ field }) => (
              <Select value={field.value} onValueChange={field.onChange}>
                <SelectTrigger id="t-reset" className="w-full">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectGroup>
                    {(["never", "day", "week", "month"] as const).map((r) => (
                      <SelectItem key={r} value={r}>
                        {t(`apiKeys.form.resetEvery.${r}`)}
                      </SelectItem>
                    ))}
                  </SelectGroup>
                </SelectContent>
              </Select>
            )}
          />
        </Field>
      )}
      <div className="grid gap-5 sm:grid-cols-2">
        <Field data-invalid={Boolean(errors.rpmLimit)}>
          <Label htmlFor="t-rpm" help={t("apiKeys.form.rpmLimitHint")}>
            {t("apiKeys.form.rpmLimit")}
          </Label>
          <Input
            id="t-rpm"
            inputMode="numeric"
            className="tabular-nums"
            placeholder={t("apiKeys.form.noLimit")}
            aria-invalid={Boolean(errors.rpmLimit)}
            {...register("rpmLimit")}
          />
          {errors.rpmLimit && (
            <FieldError>{err(errors.rpmLimit.message)}</FieldError>
          )}
        </Field>
        <Field data-invalid={Boolean(errors.tpmLimit)}>
          <Label htmlFor="t-tpm" help={t("apiKeys.form.tpmLimitHint")}>
            {t("apiKeys.form.tpmLimit")}
          </Label>
          <Input
            id="t-tpm"
            inputMode="numeric"
            className="tabular-nums"
            placeholder={t("apiKeys.form.noLimit")}
            aria-invalid={Boolean(errors.tpmLimit)}
            {...register("tpmLimit")}
          />
          {errors.tpmLimit && (
            <FieldError>{err(errors.tpmLimit.message)}</FieldError>
          )}
        </Field>
      </div>
    </div>
  )
  return (
    <>
      {folded ? (
        <Collapsible open={open || wrong} onOpenChange={setOpen}>
          <CollapsibleTrigger asChild>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="gap-1.5 px-2 text-muted-foreground"
            >
              <ChevronRight
                className={cn(
                  "size-4 transition-transform",
                  (open || wrong) && "rotate-90"
                )}
              />
              {t("apiKeys.form.advanced")}
              {!open && set && (
                <span className="text-xs">{t("apiKeys.form.advancedSet")}</span>
              )}
            </Button>
          </CollapsibleTrigger>
          <CollapsibleContent className="pt-3">{body}</CollapsibleContent>
        </Collapsible>
      ) : (
        body
      )}
      {withEnabled && (
        <Controller
          control={control}
          name="enabled"
          render={({ field }) => (
            <Field orientation="horizontal">
              <FieldContent>
                <FieldLabel htmlFor="t-enabled">
                  {t("apiKeys.form.enabled")}
                </FieldLabel>
                <FieldDescription>
                  {t("apiKeys.form.enabledHint")}
                </FieldDescription>
              </FieldContent>
              <Switch
                id="t-enabled"
                checked={field.value}
                onCheckedChange={field.onChange}
              />
            </Field>
          )}
        />
      )}
    </>
  )
}

/**
 * Which models the API key can ask for as configured, in a line, with
 * the list a click away. Upstreams and multipliers are left out: they are
 * the gateway's business, and with several groups the multiplier depends
 * on the upstream that serves each request.
 */
function Reach({
  groups,
  upstreams,
  now,
}: {
  groups: Group[]
  upstreams: Upstream[]
  now: number
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  // What the key can ask for (withheld models left out), each with its
  // state on the best upstream it may go to.
  const states = useMemo(
    () => offeredModelStates(groups, upstreams, now),
    [groups, upstreams, now]
  )
  const models = useMemo(() => {
    const ids = new Set(groups.flatMap((g) => g.upstreams.map((m) => m.id)))
    const released = new Map<string, string>()
    for (const c of upstreams.filter((c) => ids.has(c.id)))
      for (const m of c.models) {
        if (!states.has(m.model)) continue
        const d = c.released[m.model] ?? ""
        if (!released.has(m.model) || d > released.get(m.model)!)
          released.set(m.model, d)
      }
    // Newest release first; models the catalog does not date last, by name.
    return [...released.keys()].sort(
      (a, b) =>
        released.get(b)!.localeCompare(released.get(a)!) || a.localeCompare(b)
    )
  }, [groups, upstreams, states])
  if (groups.length === 0) return null
  return (
    <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border bg-muted/30 px-3 py-2">
      <span className="text-sm">
        {t("apiKeys.form.canUse", { count: models.length })}
      </span>
      {models.length > 0 && (
        <Button
          type="button"
          variant="ghost"
          size="sm"
          className="-my-1 -mr-2 h-7 text-xs"
          onClick={() => setOpen(true)}
        >
          {t("apiKeys.form.seeModels")}
          <ChevronRight data-icon="inline-end" />
        </Button>
      )}
      {open && (
        <ModelListDialog
          title={t("apiKeys.form.modelsTitle")}
          models={models}
          states={states}
          now={now}
          onOpenChange={setOpen}
        />
      )}
    </div>
  )
}

export function ApiKeyHistory({
  apiKey,
  groups,
  users,
}: {
  apiKey: ApiKey
  groups: Group[]
  users: Map<number, string>
}) {
  const { t } = useTranslation()
  const names = useMemo(
    () => new Map(groups.map((g) => [g.id, g.name])),
    [groups]
  )
  const fields: FieldLabels = useMemo(
    () => ({
      labels: {
        name: "apiKeys.form.name",
        enabled: "apiKeys.form.enabled",
        expires_at: "apiKeys.form.expiry",
        groups: "apiKeys.form.sectionAccess",
        user_id: "apiKeys.form.owner",
        spend_limit: "apiKeys.form.spendLimit",
        rpm_limit: "apiKeys.form.rpmLimit",
        tpm_limit: "apiKeys.form.tpmLimit",
      },
      format: (field, v) => {
        if (field === "groups")
          return v === null
            ? t("apiKeys.allUpstreams")
            : Array.isArray(v)
              ? v.map((id) => names.get(id as number) ?? `#${id}`).join(", ") ||
                t("apiKeys.noGroups")
              : undefined
        if (field === "user_id")
          return v === null ? "—" : (users.get(v as number) ?? `#${v}`)
        if (field === "expires_at")
          return v === null ? t("apiKeys.form.expiryNever") : dayOf(v as number)
        if (field === "spend_limit" && typeof v === "number")
          return `$${v / 1_000_000}`
        return undefined
      },
    }),
    [names, users, t]
  )
  return (
    <PagedAuditHistory
      query={apiKeyHistoryQuery(apiKey.id)}
      fields={fields}
      pageKey="history-api-key"
    />
  )
}
