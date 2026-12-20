import { useMemo, useState } from "react"
import { zodResolver } from "@hookform/resolvers/zod"
import { useMutation, useQuery } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { Globe, Landmark, Lock, Search, Users } from "lucide-react"
import { Controller, useForm, useWatch } from "react-hook-form"
import { useTranslation } from "react-i18next"
import type { TFunction } from "i18next"
import { toast } from "sonner"
import { z } from "zod"

import { upstreamsQuery } from "@/api/upstreams"
import { createGroup, groupHistoryQuery } from "@/api/groups"
import { usersQuery } from "@/api/accounts"
import type { Upstream, Group, User } from "@/api/types"
import { AccountKindIcon, MemberCount } from "@/components/account-kind"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { useCanWrite } from "@/app/can"
import { healthOf } from "@/routes/upstreams/health"
import { ModelsCell } from "@/routes/upstreams/models-cell"
import { useCrumbs } from "@/app/crumbs"
import { listView } from "@/app/last-list"
import { FormSection } from "@/components/form-section"
import { Pager, usePages } from "@/components/pager"
import { useUnsavedChanges } from "@/hooks/use-unsaved-changes"
import { QueryError } from "@/components/query-error"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
import {
  Field,
  FieldDescription,
  FieldError,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { Textarea } from "@/components/ui/textarea"
import { VendorIcon } from "@/components/vendor-icon"
import { errorText } from "@/i18n/errors"
import { usd } from "@/lib/format"
import { cn } from "@/lib/utils"
import { hostOf } from "@/lib/vendors"
import {
  type FieldLabels,
  PagedAuditHistory,
} from "@/components/audit-timeline"
import { isLive } from "@/routes/upstreams/health"
import {
  type ModelOrders,
  type Typed,
  modelsOf,
  servingIn,
  startOrder,
  unordered,
} from "./model-order"
import { DEFAULT, ModelOrderPicker } from "./model-order-picker"
import { OrderEditor } from "./order-editor"
import { WEIGHT, tierOf } from "./tiers"
import { toLevels } from "./levels"
import { placeLast } from "./levels"

/** A multiplier as typed: 0, 1, 1.5, at most 3 decimals. */
export const RATIO = /^\d+(\.\d{1,3})?$/

/** A member as typed: its id and its place in the group's order. */
const member = z.object({
  id: z.number(),
  priority: z
    .string()
    .trim()
    .regex(/^-?\d+$/, "groups.form.orderInvalid"),
  weight: z.string().trim().regex(/^\d+$/, "groups.form.orderInvalid"),
})

const schema = z.object({
  name: z.string().trim().min(1, "groups.form.nameRequired"),
  description: z.string(),
  upstreams: z.array(member),
  // Models with their own order, as typed; `null` sends one back to the
  // group's order.
  orders: z.record(z.string(), z.array(member).nullable()),
  ratio: z.string().trim().regex(RATIO, "groups.form.ratioInvalid"),
  visibility: z.enum(["public", "private"]),
  // Each assigned account, with its own ratio as typed ("" for the
  // group's).
  accounts: z.array(
    z.object({
      id: z.number(),
      ratio: z
        .string()
        .trim()
        .refine((v) => v === "" || RATIO.test(v), "groups.form.ratioInvalid"),
    })
  ),
})

type Member = z.infer<typeof member>

type Values = z.infer<typeof schema>

/** Assigned accounts as typed. */
export type AccountsTyped = Values["accounts"]

export const toPpm = (s: string) => Math.round(Number(s) * 1_000_000)

/**
 * `/groups/new`. A group is edited on its own page, a tab per part
 * (`group-settings.tsx`), not through this form.
 */
export function GroupEditorPage({ fromSetup }: { fromSetup?: boolean }) {
  const upstreams = useQuery(upstreamsQuery)
  if (upstreams.error)
    return <QueryError error={upstreams.error} retry={upstreams.refetch} />
  if (!upstreams.data)
    return (
      <div className="mx-auto flex w-full max-w-5xl flex-col gap-4">
        <Skeleton className="h-8 w-48" />
        <Skeleton className="h-64 w-full" />
      </div>
    )
  return <GroupForm upstreams={upstreams.data} fromSetup={fromSetup} />
}

/** The new-group form: every part at once, so a group starts complete. */
function GroupForm({
  upstreams,
  fromSetup,
}: {
  upstreams: Upstream[]
  fromSetup?: boolean
}) {
  const { t, i18n } = useTranslation()
  useCrumbs({ label: t("groups.form.createTitle") })
  const canWrite = useCanWrite("upstreams")
  const navigate = useNavigate()
  const form = useForm<Values>({
    resolver: zodResolver(schema),
    defaultValues: {
      name: "",
      description: "",
      upstreams: [],
      orders: {},
      ratio: "1",
      visibility: "private",
      accounts: [],
    },
  })
  const { register, control, formState } = form
  const errors = formState.errors
  const err = (m?: string) =>
    m ? t(m as "groups.form.nameRequired") : undefined
  const [picked, ratioText, vis] = useWatch({
    control,
    name: ["upstreams", "ratio", "visibility"],
  })
  const users = useQuery(usersQuery)

  // Up a level: back to the list as it was left.
  const back = () =>
    void navigate(fromSetup ? { to: "/", replace: true } : listView("/groups"))
  // Leaving with changes asks first; saving lets the page go.
  const unsaved = useUnsavedChanges(formState.isDirty)

  const save = useMutation({
    mutationFn: (v: Values) =>
      createGroup({
        name: v.name.trim(),
        description: v.description.trim(),
        upstreams: membersInput(v.upstreams),
        price_ratio: toPpm(v.ratio),
        visibility: v.visibility,
        accounts: accountsInput(v.accounts),
      }),
    onSuccess: async (saved) => {
      unsaved.release()
      toast.success(t("groups.created", { name: saved.name }))
      await navigate(
        fromSetup
          ? { to: "/", replace: true }
          : {
              to: "/groups/$id",
              params: { id: saved.sid },
              replace: true,
            }
      )
    },
  })

  const ratioOk = RATIO.test(ratioText.trim())

  return (
    <form
      noValidate
      className="mx-auto flex w-full max-w-5xl flex-col"
      onSubmit={form.handleSubmit((v) => save.mutate(v))}
    >
      <div className="flex flex-col gap-1 pb-6">
        <h1 className="truncate text-xl font-semibold tracking-tight">
          {t("groups.form.createTitle")}
        </h1>
        <p className="text-sm text-muted-foreground">
          {t("groups.form.description")}
        </p>
      </div>

      <FormSection
        id="section-basics"
        title={t("groups.form.sectionBasics")}
        description={t("groups.form.sectionBasicsHint")}
      >
        <Field data-invalid={Boolean(errors.name)} className="sm:max-w-sm">
          <FieldLabel htmlFor="g-name">{t("groups.form.name")}</FieldLabel>
          <Input
            id="g-name"
            autoComplete="off"
            aria-invalid={Boolean(errors.name)}
            {...register("name")}
          />
          {errors.name ? (
            <FieldError>{err(errors.name.message)}</FieldError>
          ) : (
            <FieldDescription>{t("groups.form.nameHint")}</FieldDescription>
          )}
        </Field>
        <Field>
          <FieldLabel htmlFor="g-desc">
            {t("groups.form.descriptionLabel")}
          </FieldLabel>
          <Textarea
            id="g-desc"
            rows={2}
            placeholder={t("groups.form.descriptionPlaceholder")}
            {...register("description")}
          />
        </Field>
      </FormSection>

      <FormSection
        id="section-access"
        title={t("groups.form.sectionAccess")}
        description={t("groups.form.sectionAccessHint")}
      >
        <Controller
          control={control}
          name="visibility"
          render={({ field }) => (
            <ToggleGroup
              type="single"
              variant="outline"
              size="sm"
              className="justify-start"
              value={field.value}
              onValueChange={(v) => v && field.onChange(v)}
              disabled={!canWrite}
            >
              <ToggleGroupItem value="private">
                <Lock data-icon="inline-start" />
                {t("groups.visibility.private")}
              </ToggleGroupItem>
              <ToggleGroupItem value="public">
                <Globe data-icon="inline-start" />
                {t("groups.visibility.public")}
              </ToggleGroupItem>
            </ToggleGroup>
          )}
        />
        {vis === "public" && (
          <FieldDescription>{t("groups.form.publicHint")}</FieldDescription>
        )}
        {vis === "private" && (
          <Controller
            control={control}
            name="accounts"
            render={({ field }) => (
              <AccountPicker
                accounts={(users.data ?? []).filter((u) => !u.admin)}
                value={field.value}
                onChange={field.onChange}
                groupRatio={ratioText}
                disabled={!canWrite}
              />
            )}
          />
        )}
      </FormSection>

      <FormSection
        id="section-upstreams"
        title={t("groups.form.sectionUpstreams")}
        description={t("groups.form.sectionUpstreamsHint")}
      >
        <Controller
          control={control}
          name="upstreams"
          render={({ field }) => (
            <UpstreamPicker
              upstreams={upstreams}
              value={field.value.map((m) => m.id)}
              onChange={(ids) => {
                // Kept members keep their place; new ones join the
                // group's first level.
                const now = new Map(field.value.map((m) => [m.id, m]))
                const top = firstLevelOf(field.value, upstreams)
                field.onChange(
                  ids.map(
                    (id) =>
                      now.get(id) ?? {
                        id,
                        priority: String(top),
                        weight: String(WEIGHT.standard),
                      }
                  )
                )
              }}
            />
          )}
        />
        <ServedModels
          upstreams={upstreams.filter((c) => picked.some((m) => m.id === c.id))}
        />
      </FormSection>

      <FormSection
        id="section-order"
        title={t("groups.form.sectionOrder")}
        description={t("groups.form.sectionOrderHint")}
      >
        <Controller
          control={control}
          name="orders"
          render={({ field: orders, fieldState: ordersState }) => (
            <Controller
              control={control}
              name="upstreams"
              render={({ field, fieldState }) => (
                <ModelOrdering
                  upstreams={upstreams}
                  members={field.value}
                  onMembers={field.onChange}
                  orders={orders.value}
                  onOrders={orders.onChange}
                  invalid={Boolean(fieldState.error || ordersState.error)}
                />
              )}
            />
          )}
        />
        {(errors.upstreams || errors.orders) && (
          <FieldError>{t("groups.form.orderInvalid")}</FieldError>
        )}
      </FormSection>

      <FormSection
        id="section-pricing"
        title={t("groups.form.sectionPricing")}
        description={t("groups.form.sectionPricingHint")}
      >
        <Field data-invalid={Boolean(errors.ratio)}>
          <FieldLabel htmlFor="g-ratio">{t("groups.form.ratio")}</FieldLabel>
          <div className="flex flex-wrap items-center gap-3">
            <div className="relative">
              <Input
                id="g-ratio"
                inputMode="decimal"
                className="w-28 pr-7 tabular-nums"
                aria-invalid={Boolean(errors.ratio)}
                {...register("ratio")}
              />
              <span className="pointer-events-none absolute top-1/2 right-2.5 -translate-y-1/2 text-sm text-muted-foreground">
                ×
              </span>
            </div>
            {ratioOk && (
              <span className="text-sm text-muted-foreground">
                {t("groups.form.ratioExample", {
                  price: usd(toPpm(ratioText), i18n.language),
                })}
              </span>
            )}
          </div>
          {errors.ratio ? (
            <FieldError>{err(errors.ratio.message)}</FieldError>
          ) : (
            <FieldDescription>{t("groups.form.ratioHint")}</FieldDescription>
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
            {t("groups.create")}
          </Button>
        </div>
      )}

      {unsaved.guard}
    </form>
  )
}

/** The members as the API takes them. */
const membersInput = (members: Member[]) =>
  members.map((m) => ({
    id: m.id,
    priority: Number(m.priority),
    weight: Number(m.weight),
  }))

/** Assigned accounts as the API takes them: a blank ratio is the
 * group's. */
export const accountsInput = (accounts: Values["accounts"]) =>
  accounts.map((a) => ({
    id: a.id,
    price_ratio: a.ratio.trim() === "" ? null : toPpm(a.ratio),
  }))

/**
 * Every upstream as a checklist row, searchable by name, host or model.
 * Checked ones first in their own order would jump around as the box is
 * ticked, so the order stays the upstream list's.
 */
/** Upstreams to check, searchable by name, address or model: the group
 * editor's upstream list, and the detail page's "Add upstreams". */
export function UpstreamPicker({
  upstreams,
  value,
  onChange,
}: {
  upstreams: Upstream[]
  value: number[]
  onChange: (ids: number[]) => void
}) {
  const { t } = useTranslation()
  const [q, setQ] = useState("")
  const [now] = useState(() => Date.now())
  const shown = useMemo(() => {
    const f = q.trim().toLowerCase()
    const sorted = [...upstreams].sort((a, b) => a.name.localeCompare(b.name))
    return f
      ? sorted.filter(
          (c) =>
            c.name.toLowerCase().includes(f) ||
            c.base_url.toLowerCase().includes(f) ||
            c.models.some((m) => m.model.toLowerCase().includes(f))
        )
      : sorted
  }, [upstreams, q])
  const set = new Set(value)
  const toggle = (id: number, on: boolean) =>
    onChange(on ? [...value, id] : value.filter((x) => x !== id))

  if (upstreams.length === 0)
    return (
      <p className="text-sm text-muted-foreground">
        {t("groups.form.noUpstreamsYet")}
      </p>
    )

  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center gap-2">
        <div className="relative w-full sm:w-64">
          <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
          <Input
            className="h-8 pl-8"
            placeholder={t("groups.form.searchUpstreams")}
            value={q}
            onChange={(e) => setQ(e.target.value)}
          />
        </div>
        <span className="text-sm text-muted-foreground tabular-nums">
          {t("groups.form.selected", { count: value.length })}
        </span>
        <div className="ml-auto flex gap-1">
          <Button
            type="button"
            variant="ghost"
            size="sm"
            onClick={() =>
              onChange([...new Set([...value, ...shown.map((c) => c.id)])])
            }
          >
            {t("groups.form.selectShown")}
          </Button>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            disabled={value.length === 0}
            onClick={() => {
              const hide = new Set(shown.map((c) => c.id))
              onChange(value.filter((id) => !hide.has(id)))
            }}
          >
            {t("groups.form.clearSelected")}
          </Button>
        </div>
      </div>
      <ul className="max-h-96 divide-y overflow-y-auto rounded-md border bg-card">
        {shown.map((c) => (
          <li key={c.id}>
            <Label
              className={cn(
                "flex cursor-pointer items-center gap-3 px-3 py-2.5 font-normal hover:bg-muted/50",
                set.has(c.id) && "bg-primary/5"
              )}
            >
              <Checkbox
                checked={set.has(c.id)}
                onCheckedChange={(v) => toggle(c.id, v === true)}
              />
              <VendorIcon
                name={c.name}
                provider={c.provider}
                baseUrl={c.base_url}
                size="sm"
                className={cn(!c.runtime.serving && "opacity-40")}
              />
              <div className="flex min-w-0 flex-1 flex-col">
                <span
                  className={cn(
                    "truncate text-sm font-medium",
                    !c.enabled && "text-muted-foreground"
                  )}
                >
                  {c.name}
                </span>
                <span className="truncate font-mono text-xs text-muted-foreground">
                  {hostOf(c.base_url) ?? c.base_url}
                </span>
              </div>
              {!c.enabled && (
                <Badge variant="outline" className="text-muted-foreground">
                  {t("upstreams.status.disabled")}
                </Badge>
              )}
              {/* The upstream's models, in a dialog with tests; a click
                  there does not check the row. In a slot of one width at
                  the row's end, the pill at its left: every row's pill
                  starts in the same column, whatever its count. */}
              <span className="flex w-24 shrink-0">
                <ModelsCell upstream={c} health={healthOf(c, now)} now={now} />
              </span>
            </Label>
          </li>
        ))}
      </ul>
    </div>
  )
}

/** One row a private group can be granted to: an account or an
 * organization. */
export type GrantRow = {
  id: number
  /** What it is called; blank when it has no name, and the short id
   * stands alone. */
  name: string
  /** Its short public id, under the name. */
  sid: string
  icon: React.ReactNode
  /** What follows the name: how many people, how many teams. */
  meta?: React.ReactNode
  muted?: boolean
}

/** Rows a private group can be granted to, searchable by name, each
 * with a box and, once checked, a ratio of its own (left blank: the
 * group's). */
export function GrantPicker({
  rows,
  value,
  onChange,
  groupRatio,
  disabled,
  onRatioDone,
  searchLabel,
  empty,
  ratioLabel,
  pageKey,
}: {
  rows: GrantRow[]
  value: AccountsTyped
  onChange: (next: AccountsTyped) => void
  /** The group's ratio as typed, shown where a row has none. */
  groupRatio: string
  disabled?: boolean
  /** A ratio was typed and left (blur or Enter): where a page that
   * saves at once saves it. */
  onRatioDone?: (id: number) => void
  searchLabel: string
  empty: string
  ratioLabel: (name: string) => string
  /** Remembers this list's page size. */
  pageKey: string
}) {
  const [q, setQ] = useState("")
  const f = q.trim().toLowerCase()
  const shown = f
    ? rows.filter(
        (r) =>
          r.name.toLowerCase().includes(f) || r.sid.toLowerCase().includes(f)
      )
    : rows
  const page = usePages(shown, pageKey)
  const byId = new Map(value.map((a) => [a.id, a]))
  const toggle = (id: number, on: boolean) =>
    onChange(
      on ? [...value, { id, ratio: "" }] : value.filter((x) => x.id !== id)
    )
  const setRatio = (id: number, ratio: string) =>
    onChange(value.map((x) => (x.id === id ? { ...x, ratio } : x)))

  if (rows.length === 0)
    return (
      <p className="py-6 text-center text-sm text-muted-foreground">{empty}</p>
    )

  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center gap-2">
        <div className="relative w-full sm:w-64">
          <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
          <Input
            className="h-8 pl-8"
            placeholder={searchLabel}
            value={q}
            onChange={(e) => setQ(e.target.value)}
          />
        </div>
      </div>
      {/* Kept the height of its tallest page, so the pager stays put. */}
      <div className="rounded-md border bg-card" {...page.frame}>
        <ul className="divide-y">
          {page.rows.map((r) => {
            const picked = byId.get(r.id)
            const bad =
              picked !== undefined &&
              picked.ratio.trim() !== "" &&
              !RATIO.test(picked.ratio.trim())
            return (
              <li
                key={r.id}
                className={cn(
                  "flex items-center gap-3 px-3 py-2 hover:bg-muted/50",
                  picked && "bg-primary/5"
                )}
              >
                <Label className="flex min-w-0 flex-1 cursor-pointer items-center gap-3 py-0.5 font-normal">
                  <Checkbox
                    checked={picked !== undefined}
                    disabled={disabled}
                    onCheckedChange={(v) => toggle(r.id, v === true)}
                  />
                  {r.icon}
                  <span className="flex min-w-0 flex-1 flex-col">
                    <span
                      className={cn(
                        "truncate text-sm font-medium",
                        r.muted && "text-muted-foreground"
                      )}
                    >
                      {r.name.trim() || r.sid}
                    </span>
                    {r.name.trim() && (
                      <span className="truncate font-mono text-xs text-muted-foreground">
                        {r.sid}
                      </span>
                    )}
                  </span>
                  {r.meta}
                </Label>
                {picked && (
                  <div className="relative">
                    <Input
                      inputMode="decimal"
                      aria-label={ratioLabel(r.name.trim() || r.sid)}
                      aria-invalid={bad}
                      placeholder={groupRatio.trim() || "1"}
                      className="h-8 w-24 pr-7 tabular-nums"
                      value={picked.ratio}
                      disabled={disabled}
                      onChange={(e) => setRatio(r.id, e.target.value)}
                      onBlur={() => onRatioDone?.(r.id)}
                      onKeyDown={(e) => {
                        if (e.key !== "Enter") return
                        // Not the form's submit: the ratio is saved alone.
                        e.preventDefault()
                        onRatioDone?.(r.id)
                      }}
                    />
                    <span className="pointer-events-none absolute top-1/2 right-2.5 -translate-y-1/2 text-sm text-muted-foreground">
                      ×
                    </span>
                  </div>
                )}
              </li>
            )
          })}
        </ul>
      </div>
      <Pager pages={page} />
    </div>
  )
}

/** Where an account belongs: a team's organization, or the teams a
 * personal account's person is in. The first name and how many more;
 * all of them on hover. */
function BelongsTo({ names, icon }: { names: string[]; icon: "org" | "team" }) {
  const { t } = useTranslation()
  if (names.length === 0) return null
  const Icon = icon === "org" ? Landmark : Users
  return (
    <Badge
      variant="outline"
      className="max-w-48 shrink font-normal text-muted-foreground"
      title={names.join(t("common.listSep"))}
    >
      <Icon aria-hidden />
      <span className="truncate">{names[0]}</span>
      {names.length > 1 && (
        <span className="shrink-0 tabular-nums">+{names.length - 1}</span>
      )}
    </Badge>
  )
}

/** Accounts as grant rows: their kind's mark, where they belong, their
 * people, and a badge when disabled. */
export function useAccountRows(
  accounts: User[],
  /** Every account, to find the organizations of a person's teams;
   * `accounts` when left out. */
  all: User[] = accounts
): GrantRow[] {
  const { t } = useTranslation()
  return useMemo(() => {
    const orgOf = new Map(all.map((u) => [u.id, u.org?.name]))
    /** A personal account's organizations: those of its person's teams,
     * each once. */
    const orgsOf = (a: User) => [
      ...new Set(
        a.teams.flatMap((x) => {
          const o = orgOf.get(x.id)
          return o ? [o] : []
        })
      ),
    ]
    return [...accounts]
      .sort(
        (a, b) =>
          Number(b.kind === "team") - Number(a.kind === "team") ||
          a.name.localeCompare(b.name)
      )
      .map((a) => ({
        id: a.id,
        name: a.name,
        sid: a.sid,
        muted: !a.enabled,
        icon: <AccountKindIcon kind={a.kind} />,
        meta: (
          <>
            {a.kind !== "team" && (
              <BelongsTo names={a.teams.map((x) => x.name)} icon="team" />
            )}
            <BelongsTo
              names={
                a.kind === "team" ? (a.org ? [a.org.name] : []) : orgsOf(a)
              }
              icon="org"
            />
            <MemberCount
              kind={a.kind}
              members={a.members}
              limit={a.member_limit}
            />
            {!a.enabled && (
              <Badge variant="outline" className="text-muted-foreground">
                {t("accounts.disabled")}
              </Badge>
            )}
          </>
        ),
      }))
  }, [accounts, all, t])
}

/** Customer accounts to assign a private group to, teams and people,
 * searchable by name; teams first. A checked account can be given a
 * ratio of its own; left blank it pays the group's. */
export function AccountPicker({
  accounts,
  ...rest
}: {
  accounts: User[]
  value: AccountsTyped
  onChange: (next: AccountsTyped) => void
  groupRatio: string
  disabled?: boolean
  onRatioDone?: (id: number) => void
}) {
  const { t } = useTranslation()
  const rows = useAccountRows(accounts)
  return (
    <GrantPicker
      rows={rows}
      searchLabel={t("groups.form.searchAccounts")}
      empty={t("groups.form.noAccountsYet")}
      ratioLabel={(name) => t("groups.form.accountRatio", { name })}
      pageKey="group-grant-accounts"
      {...rest}
    />
  )
}

/** The highest priority among `members` that take traffic: where a
 * upstream joining the group starts, sharing its first level. */
function firstLevelOf(members: Member[], upstreams: Upstream[]): number {
  const live = new Set(upstreams.filter(isLive).map((c) => c.id))
  const ps = members
    .filter((m) => live.has(m.id) && /^-?\d+$/.test(m.priority.trim()))
    .map((m) => Number(m.priority))
  return ps.length ? Math.max(...ps) : 0
}

/**
 * The order a request follows, picked by model: the group's default, or
 * one model's. A model following the default can be given its own order
 * (started from what it follows now); one with its own can go back. In
 * a model's own order, upstreams without a place are listed apart and go
 * last until moved into the order.
 */
function ModelOrdering({
  initialModel,
  upstreams,
  members,
  onMembers,
  orders,
  onOrders,
  invalid,
}: {
  initialModel?: string
  upstreams: Upstream[]
  members: Member[]
  onMembers: (next: Member[]) => void
  orders: ModelOrders
  onOrders: (next: ModelOrders) => void
  invalid: boolean
}) {
  const { t } = useTranslation()
  const [model, setModel] = useState(initialModel ?? DEFAULT)
  const models = modelsOf(
    members.map((m) => m.id),
    upstreams
  )
  const own = (m: string) => (orders[m] ?? null) !== null
  const picked = model !== DEFAULT && models.includes(model) ? model : DEFAULT
  const order = picked === DEFAULT ? null : (orders[picked] ?? null)
  const setOrder = (next: Typed[] | null) =>
    onOrders({ ...orders, [picked]: next })
  const waiting = order ? unordered(order, members, upstreams, picked) : []
  // Models whose own order leaves out upstreams serving them.
  const waitingModels = new Set(
    models.filter((m) => {
      const o = orders[m]
      return o && unordered(o, members, upstreams, m).length > 0
    })
  )

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2">
        <ModelOrderPicker
          models={models}
          own={new Set(models.filter(own))}
          waiting={waitingModels}
          value={picked}
          onChange={setModel}
        />
        {picked !== DEFAULT &&
          (order ? (
            <Button
              type="button"
              variant="ghost"
              size="sm"
              onClick={() => setOrder(null)}
            >
              {t("groups.form.orderReset")}
            </Button>
          ) : (
            <Button
              type="button"
              variant="outline"
              size="sm"
              onClick={() => setOrder(startOrder(members, upstreams, picked))}
            >
              {t("groups.form.orderMakeOwn")}
            </Button>
          ))}
      </div>
      <p className="text-sm text-muted-foreground">
        {picked === DEFAULT
          ? t("groups.form.orderDefaultHint", {
              count: models.filter((m) => !own(m)).length,
            })
          : order
            ? t("groups.form.orderOwnHint", { model: picked })
            : t("groups.form.orderFollowsHint", { model: picked })}
      </p>
      {picked === DEFAULT ? (
        <OrderEditor
          upstreams={upstreams}
          value={members}
          onChange={onMembers}
          invalid={invalid}
          showShares={false}
        />
      ) : order ? (
        <>
          <OrderEditor
            key={picked}
            upstreams={upstreams}
            value={order}
            onChange={setOrder}
            invalid={invalid}
          />
          {waiting.length > 0 && (
            <div className="flex flex-col gap-2 rounded-md border border-dashed p-3">
              <p className="text-sm text-warning">
                {t("groups.form.orderWaiting", { count: waiting.length })}
              </p>
              <ul className="flex flex-col gap-1.5">
                {waiting.map((m) => {
                  const c = upstreams.find((x) => x.id === m.id)
                  if (!c) return null
                  return (
                    <li key={m.id} className="flex items-center gap-3">
                      <VendorIcon
                        name={c.name}
                        provider={c.provider}
                        baseUrl={c.base_url}
                        size="sm"
                      />
                      <span className="min-w-0 flex-1 truncate text-sm">
                        {c.name}
                      </span>
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        onClick={() => setOrder(placeLast(order, m))}
                      >
                        {t("groups.form.orderPlace")}
                      </Button>
                    </li>
                  )
                })}
              </ul>
            </div>
          )}
        </>
      ) : (
        // Following the default: what the model gets, read-only.
        <OrderEditor
          key={picked}
          upstreams={upstreams}
          value={servingIn(members, upstreams, picked)}
          onChange={() => {}}
          invalid={false}
          readOnly
        />
      )}
    </div>
  )
}

/** What an API key bound to this group could request, as chips. */
function ServedModels({ upstreams }: { upstreams: Upstream[] }) {
  const { t } = useTranslation()
  const models = [
    ...new Set(upstreams.flatMap((c) => c.models.map((m) => m.model))),
  ].sort()
  if (models.length === 0)
    return (
      <p className="text-sm text-muted-foreground">
        {t("groups.form.servesNone")}
      </p>
    )
  return (
    <div className="flex flex-col gap-2">
      <span className="text-sm text-muted-foreground">
        {t("groups.form.serves", { count: models.length })}
      </span>
      <ul className="flex flex-wrap gap-1.5">
        {models.map((m) => (
          <li key={m}>
            <Badge variant="secondary" className="font-mono">
              {m}
            </Badge>
          </li>
        ))}
      </ul>
    </div>
  )
}

export function GroupHistory({
  group,
  upstreams,
}: {
  group: Group
  upstreams: Upstream[]
}) {
  const { t } = useTranslation()
  const names = useMemo(
    () => new Map(upstreams.map((c) => [c.id, c.name])),
    [upstreams]
  )
  const fields: FieldLabels = useMemo(
    () => ({
      labels: {
        name: "groups.form.name",
        description: "groups.form.descriptionLabel",
        upstreams: "groups.form.sectionUpstreams",
        api_keys: "groups.form.sectionApiKeys",
        price_ratio: "groups.form.ratio",
        model_orders: "groups.form.orderByModel",
      },
      format: (field, v) => {
        if (field === "price_ratio" && typeof v === "number")
          return `${v / 1_000_000}×`
        if (field === "api_keys" && Array.isArray(v))
          return v.length === 0 ? "—" : v.map((x) => `#${x}`).join(", ")
        if (field === "upstreams" && Array.isArray(v))
          return orderText(v, (id) => names.get(id) ?? `#${id}`, t)
        // A model's own order: `[{model, upstreams}]`, or none.
        if (field === "model_orders" && Array.isArray(v))
          return v.length === 0
            ? t("groups.form.orderNone")
            : v
                .map((o) => {
                  const x = o as { model: string; upstreams: unknown[] }
                  return `${x.model}: ${orderText(x.upstreams, (id) => names.get(id) ?? `#${id}`, t)}`
                })
                .join("; ")
        return undefined
      },
    }),
    [names, t]
  )
  return (
    <PagedAuditHistory
      query={groupHistoryQuery(group.id)}
      fields={fields}
      pageKey="history-group"
    />
  )
}

/**
 * Members as recorded in the audit log, by level: "Level 1: a (main), b
 * (standard); Level 2: c". Each is `{id, priority, weight}`; entries from
 * before groups had an order hold bare ids, listed as they are.
 */
function orderText(
  members: unknown[],
  name: (id: number) => string,
  t: TFunction
): string {
  if (members.length === 0) return "—"
  if (members.every((m) => typeof m === "number"))
    return (members as number[]).map(name).join(", ")
  const placed = members
    .filter((m): m is { id: number; priority: number; weight: number } =>
      Boolean(m && typeof m === "object")
    )
    .map((m) => ({
      id: m.id,
      priority: String(m.priority ?? 0),
      weight: String(m.weight ?? 2),
    }))
  return toLevels(placed)
    .map((level, i) => {
      const names = level
        .map((m) => {
          const tier = tierOf(m.weight)
          return level.length > 1
            ? `${name(m.id)} (${t(`groups.tier.${tier.tier}`)}${tier.custom ? "*" : ""})`
            : name(m.id)
        })
        .join(", ")
      return `${t("upstreams.level", { n: i + 1 })}: ${names}`
    })
    .join("; ")
}
