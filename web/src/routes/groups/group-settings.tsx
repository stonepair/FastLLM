/**
 * Editing a group from its page: who may use it, in a tab, each change
 * saved at once; its name, price and Claude Code approval in a dialog from the header. The
 * upstreams and their order are changed on the overview, also saved at
 * once. A new group is made with the whole form at
 * `/groups/new` instead.
 */

import { useMemo, useState } from "react"
import { zodResolver } from "@hookform/resolvers/zod"
import { useMutation, useQuery } from "@tanstack/react-query"
import { Globe, Landmark, Lock } from "lucide-react"
import { useForm, useWatch } from "react-hook-form"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"
import { z } from "zod"

import { apiKeysQuery } from "@/api/api-keys"
import { usersQuery } from "@/api/accounts"
import { updateClaudeApproval, updateGroup } from "@/api/groups"
import { orgsQuery } from "@/api/orgs"
import type {
  ApiKey,
  ClaudeApprovalSettings,
  Group,
  Upstream,
} from "@/api/types"
import { useCanWrite } from "@/app/can"
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog"
import { Button } from "@/components/ui/button"
import {
  Card,
  CardContent,
  CardDescription,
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
  FieldDescription,
  FieldError,
  FieldGroup,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { Spinner } from "@/components/ui/spinner"
import { Textarea } from "@/components/ui/textarea"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { errorText } from "@/i18n/errors"
import { usd } from "@/lib/format"
import {
  type AccountsTyped,
  type GrantRow,
  GrantPicker,
  RATIO,
  accountsInput,
  toPpm,
  useAccountRows,
} from "./group-editor"

/** The group in a form's units: a multiplier as typed ("1.5"). */
const ratioText = (ppm: number) => String(ppm / 1_000_000)

const basicsSchema = z.object({
  name: z.string().trim().min(1, "groups.form.nameRequired"),
  description: z.string(),
  ratio: z.string().trim().regex(RATIO, "groups.form.ratioInvalid"),
})
type Basics = z.infer<typeof basicsSchema>

/**
 * Group settings opened from the page header. Each form starts from the
 * saved group when the dialog opens.
 */
export function GroupSettingsDialog({
  group,
  upstreams,
  open,
  onOpenChange,
}: {
  group: Group
  upstreams: Upstream[]
  open: boolean
  onOpenChange: (open: boolean) => void
}) {
  const { t } = useTranslation()
  const showApproval =
    group.claude_approval_available || group.claude_approval.mode !== "off"
  const close = () => onOpenChange(false)
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[calc(100dvh-2rem)] overflow-y-auto sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>{t("groupSettings.title")}</DialogTitle>
          <DialogDescription className={showApproval ? "sr-only" : undefined}>
            {t(
              showApproval
                ? "groupSettings.dialogHint"
                : "groupSettings.basicsHint"
            )}
          </DialogDescription>
        </DialogHeader>
        {open &&
          (showApproval ? (
            <Tabs defaultValue="basics" className="gap-4">
              <TabsList variant="line" aria-label={t("groupSettings.title")}>
                <TabsTrigger value="basics">
                  {t("groupSettings.basicsTitle")}
                </TabsTrigger>
                <TabsTrigger value="approval">
                  {t("claudeApproval.title")}
                </TabsTrigger>
              </TabsList>
              <TabsContent
                value="basics"
                forceMount
                className="data-[state=inactive]:hidden"
              >
                <BasicsForm group={group} onDone={close} />
              </TabsContent>
              <TabsContent
                value="approval"
                forceMount
                className="data-[state=inactive]:hidden"
              >
                <ClaudeApprovalForm
                  group={group}
                  upstreams={upstreams}
                  onDone={close}
                />
              </TabsContent>
            </Tabs>
          ) : (
            <BasicsForm group={group} onDone={close} />
          ))}
      </DialogContent>
    </Dialog>
  )
}

function BasicsForm({
  group: g,
  onDone,
}: {
  group: Group
  onDone: () => void
}) {
  const { t, i18n } = useTranslation()
  const form = useForm<Basics>({
    resolver: zodResolver(basicsSchema),
    defaultValues: {
      name: g.name,
      description: g.description ?? "",
      ratio: ratioText(g.price_ratio),
    },
  })
  const save = useMutation({
    mutationFn: (v: Basics) =>
      updateGroup(g.id, {
        name: v.name.trim(),
        description: v.description.trim(),
        price_ratio: toPpm(v.ratio),
      }),
    onSuccess: (saved) => {
      toast.success(t("groups.saved", { name: saved.name }))
      onDone()
    },
  })
  const { register, control } = form
  const errors = form.formState.errors
  const dirty = form.formState.isDirty
  const err = (m?: string) =>
    m ? t(m as "groups.form.nameRequired") : undefined
  const ratio = useWatch({ control, name: "ratio" })
  const ratioOk = RATIO.test(ratio.trim())
  return (
    <form
      noValidate
      className="flex flex-col gap-4"
      onSubmit={form.handleSubmit((v) => save.mutate(v))}
    >
      <FieldGroup>
        <Field data-invalid={Boolean(errors.name)}>
          <FieldLabel htmlFor="gs-name">{t("groups.form.name")}</FieldLabel>
          <Input
            id="gs-name"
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
          <FieldLabel htmlFor="gs-desc">
            {t("groups.form.descriptionLabel")}
          </FieldLabel>
          <Textarea
            id="gs-desc"
            rows={2}
            placeholder={t("groups.form.descriptionPlaceholder")}
            {...register("description")}
          />
        </Field>
        <Field data-invalid={Boolean(errors.ratio)}>
          <FieldLabel htmlFor="gs-ratio">{t("groups.form.ratio")}</FieldLabel>
          <div className="flex flex-wrap items-center gap-3">
            <div className="relative">
              <Input
                id="gs-ratio"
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
                  price: usd(toPpm(ratio), i18n.language),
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
        <Button type="submit" disabled={!dirty || save.isPending}>
          {save.isPending && <Spinner data-icon="inline-start" />}
          {t("common.save")}
        </Button>
      </DialogFooter>
    </form>
  )
}

/** An account's ratio as typed, as the API takes it, or why not. */
const ratioOk = (r: string) => r.trim() === "" || RATIO.test(r.trim())

/** Assignments as the picker types them: a ratio as typed, blank for
 * the group's. */
const typed = (rows: { id: number; price_ratio: number | null }[]) =>
  rows.map((a) => ({
    id: a.id,
    ratio: a.price_ratio === null ? "" : ratioText(a.price_ratio),
  }))

/** Who a private group is granted to, as typed. */
type Grants = { accounts: AccountsTyped; orgs: AccountsTyped }
const grantsOf = (g: Group): Grants => ({
  accounts: typed(g.accounts),
  orgs: typed(g.orgs),
})

type GrantTab = "personal" | "team" | "org"

/**
 * The group's 权限 tab: public or private, and for a private group who
 * may use it, granted to people, to teams, or to whole organizations
 * (every team in one), each in its own tab. A team whose organization
 * has the group is left out of the teams: it has it already. Each box
 * saves at once; a ratio once left.
 */
export function AccessTab({ group: g }: { group: Group }) {
  const { t } = useTranslation()
  const users = useQuery(usersQuery)
  const orgs = useQuery(orgsQuery("platform"))
  const apiKeys = useQuery(apiKeysQuery)
  const vis = g.visibility === "public" ? "public" : "private"
  const [tab, setTab] = useState<GrantTab>("personal")
  // The grants as shown: the group's, with a ratio being typed.
  const [draft, setDraft] = useState(() => grantsOf(g))
  // A change waiting for its confirmation, with the API keys it unbinds.
  const [asking, setAsking] = useState<{
    visibility: "public" | "private"
    grants: Grants
    losing: ApiKey[]
  } | null>(null)
  const save = useMutation({
    mutationFn: (next: { visibility: "public" | "private"; grants: Grants }) =>
      updateGroup(g.id, {
        visibility: next.visibility,
        accounts: accountsInput(next.grants.accounts),
        orgs: accountsInput(next.grants.orgs),
      }),
    onSuccess: (saved) => {
      setAsking(null)
      setDraft(grantsOf(saved))
      toast.success(t("groups.saved", { name: saved.name }))
    },
    onError: (e) => {
      // Back to what is saved.
      setDraft(grantsOf(g))
      toast.error(errorText(t, e))
    },
  })
  const customers = useMemo(
    () => (users.data ?? []).filter((u) => !u.admin),
    [users.data]
  )
  // An admin's own account may use every group.
  const admins = new Set(
    (users.data ?? []).filter((u) => u.admin).map((u) => u.id)
  )
  const orgOf = new Map(customers.map((u) => [u.id, u.org?.id ?? null]))
  /** Whether `account` may use the group under `grants`: itself, or
   * through its organization. */
  const covered = (grants: Grants, account: number) => {
    const org = orgOf.get(account)
    return (
      grants.accounts.some((a) => a.id === account) ||
      (org != null && grants.orgs.some((o) => o.id === org))
    )
  }
  /** The API keys `next` takes the group from: those of accounts that
   * may no longer use it. */
  const losingWith = (visibility: "public" | "private", grants: Grants) =>
    visibility === "public"
      ? []
      : (apiKeys.data ?? []).filter(
          (tk) =>
            tk.groups.includes(g.id) &&
            !admins.has(tk.user_id) &&
            !covered(grants, tk.user_id)
        )
  const commit = (visibility: "public" | "private", grants: Grants) => {
    if ([...grants.accounts, ...grants.orgs].some((a) => !ratioOk(a.ratio)))
      return
    const losing = losingWith(visibility, grants)
    if (losing.length > 0) setAsking({ visibility, grants, losing })
    else save.mutate({ visibility, grants })
  }
  const canWrite = useCanWrite("upstreams")
  const disabled = !canWrite || save.isPending

  // Teams already covered by their organization's grant are not offered.
  const grantedOrgs = new Set(draft.orgs.map((o) => o.id))
  const personal = customers.filter((u) => u.kind !== "team")
  const teams = customers.filter(
    (u) => u.kind === "team" && !(u.org && grantedOrgs.has(u.org.id))
  )
  const personalRows = useAccountRows(personal, customers)
  const teamRows = useAccountRows(teams, customers)
  const orgRows: GrantRow[] = (orgs.data ?? [])
    .slice()
    .sort((a, b) => a.name.localeCompare(b.name))
    .map((o) => ({
      id: o.id,
      name: o.name,
      sid: o.sid,
      icon: <Landmark aria-hidden className="size-4 text-muted-foreground" />,
      meta: (
        <span className="text-xs text-muted-foreground tabular-nums">
          {t("orgs.teamCount", { count: o.teams })}
        </span>
      ),
    }))

  /** Changes one kind of grant: a box saves now; a ratio once left. */
  const pick = (kind: keyof Grants) => ({
    value: draft[kind],
    groupRatio: ratioText(g.price_ratio),
    disabled,
    onChange: (next: AccountsTyped) => {
      const before = new Set(draft[kind].map((a) => a.id))
      const changed =
        next.length !== draft[kind].length ||
        next.some((a) => !before.has(a.id))
      const grants = { ...draft, [kind]: next }
      setDraft(grants)
      if (changed) commit(vis, grants)
    },
    onRatioDone: (id: number) => {
      const now = draft[kind].find((a) => a.id === id)
      const saved = grantsOf(g)[kind].find((a) => a.id === id)
      if (!now || now.ratio.trim() === saved?.ratio) return
      commit(vis, draft)
    },
  })
  const count = (kind: keyof Grants, rows: GrantRow[]) => {
    const ids = new Set(rows.map((r) => r.id))
    return draft[kind].filter((a) => ids.has(a.id)).length
  }
  const tabs: { value: GrantTab; label: string; n: number }[] = [
    {
      value: "personal",
      label: t("groupSettings.grantPersonal"),
      n: count("accounts", personalRows),
    },
    {
      value: "team",
      label: t("groupSettings.grantTeams"),
      n: count("accounts", teamRows),
    },
    { value: "org", label: t("groupSettings.grantOrgs"), n: draft.orgs.length },
  ]

  return (
    <Card>
      <CardHeader>
        <CardTitle>{t("groups.form.sectionAccess")}</CardTitle>
        <CardDescription>{t("groups.form.sectionAccessHint")}</CardDescription>
      </CardHeader>
      <CardContent>
        <FieldGroup>
          <Field>
            <ToggleGroup
              type="single"
              variant="outline"
              size="sm"
              className="justify-start"
              value={vis}
              disabled={disabled}
              onValueChange={(v) =>
                v && v !== vis && commit(v as "public" | "private", draft)
              }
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
            {vis === "public" && (
              <FieldDescription>{t("groups.form.publicHint")}</FieldDescription>
            )}
          </Field>
          {vis === "private" && (
            <Tabs value={tab} onValueChange={(v) => setTab(v as GrantTab)}>
              <TabsList>
                {tabs.map((x) => (
                  <TabsTrigger key={x.value} value={x.value}>
                    {x.label}
                    {x.n > 0 && (
                      <span className="text-xs text-muted-foreground tabular-nums">
                        {x.n}
                      </span>
                    )}
                  </TabsTrigger>
                ))}
              </TabsList>
              <TabsContent value="personal">
                <GrantPicker
                  rows={personalRows}
                  searchLabel={t("groups.form.searchAccounts")}
                  empty={t("groupSettings.noPersonal")}
                  pageKey="group-grant-personal"
                  ratioLabel={(name) => t("groups.form.accountRatio", { name })}
                  {...pick("accounts")}
                />
              </TabsContent>
              <TabsContent value="team">
                <GrantPicker
                  rows={teamRows}
                  searchLabel={t("groupSettings.searchTeams")}
                  pageKey="group-grant-teams"
                  empty={t(
                    customers.some((u) => u.kind === "team")
                      ? "groupSettings.allTeamsByOrg"
                      : "groupSettings.noTeams"
                  )}
                  ratioLabel={(name) => t("groups.form.accountRatio", { name })}
                  {...pick("accounts")}
                />
              </TabsContent>
              <TabsContent value="org">
                <GrantPicker
                  rows={orgRows}
                  searchLabel={t("groupSettings.searchOrgs")}
                  empty={t("groupSettings.noOrgs")}
                  pageKey="group-grant-orgs"
                  ratioLabel={(name) => t("groups.form.accountRatio", { name })}
                  {...pick("orgs")}
                />
              </TabsContent>
            </Tabs>
          )}
        </FieldGroup>
      </CardContent>
      <AlertDialog
        open={asking !== null}
        onOpenChange={(o) => {
          if (o) return
          setAsking(null)
          setDraft(grantsOf(g))
        }}
      >
        <AlertDialogContent size="sm">
          <AlertDialogHeader>
            <AlertDialogTitle>
              {t("groupSettings.unbindTitle")}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {asking &&
                t("groupSettings.unbindDescription", {
                  count: asking.losing.length,
                  names: asking.losing
                    .map((tk) => tk.name)
                    .join(t("common.listSep")),
                })}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              disabled={save.isPending}
              onClick={(e) => {
                // Stays open until saved.
                e.preventDefault()
                if (asking) save.mutate(asking)
              }}
            >
              {save.isPending && <Spinner data-icon="inline-start" />}
              {t("groupSettings.unbindConfirm")}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </Card>
  )
}

function ClaudeApprovalForm({
  group,
  upstreams,
  onDone,
}: {
  group: Group
  upstreams: Upstream[]
  onDone: () => void
}) {
  const { t } = useTranslation()
  const canWrite = useCanWrite("upstreams")
  const saved = group.claude_approval
  const [mode, setMode] = useState(saved.mode)
  const [target, setTarget] = useState(
    saved.mode === "model" ? JSON.stringify([saved.upstream, saved.model]) : ""
  )
  const choices = upstreams
    .filter(
      (upstream) =>
        upstream.enabled &&
        upstream.key &&
        upstream.protocol !== "openai_embeddings" &&
        upstream.protocol !== "rerank"
    )
    .flatMap((upstream) =>
      upstream.models
        .filter((model) => !group.disabled_models.includes(model.model))
        .map((model) => ({
          id: JSON.stringify([upstream.id, model.model]),
          upstream: upstream.id,
          model: model.model,
          label: `${upstream.name} · ${model.model}`,
        }))
    )
  const selected = choices.find((choice) => choice.id === target)
  const edit = useMutation({
    mutationFn: (settings: ClaudeApprovalSettings) =>
      updateClaudeApproval(group.id, settings),
    onSuccess: () => {
      toast.success(t("groups.saved", { name: group.name }))
      onDone()
    },
  })
  const save = () => {
    if (mode !== "model") {
      edit.mutate({ mode })
    } else if (selected) {
      edit.mutate({ mode, upstream: selected.upstream, model: selected.model })
    }
  }
  return (
    <form
      className="flex flex-col gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        if (canWrite) save()
      }}
    >
      <p className="text-sm text-muted-foreground">
        {t(
          group.claude_approval_available
            ? "claudeApproval.description"
            : "claudeApproval.unavailable"
        )}
      </p>
      <FieldGroup>
        <Field>
          <FieldLabel htmlFor="claude-approval-mode">
            {t("claudeApproval.mode")}
          </FieldLabel>
          <Select
            value={mode}
            onValueChange={(value) => setMode(value as typeof mode)}
            disabled={!canWrite || edit.isPending}
          >
            <SelectTrigger id="claude-approval-mode">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="off">{t("claudeApproval.off")}</SelectItem>
              <SelectItem
                value="allow"
                disabled={!group.claude_approval_available}
              >
                {t("claudeApproval.allow")}
              </SelectItem>
              <SelectItem
                value="model"
                disabled={!group.claude_approval_available}
              >
                {t("claudeApproval.model")}
              </SelectItem>
            </SelectContent>
          </Select>
          {mode === "allow" && (
            <FieldDescription>{t("claudeApproval.allowHint")}</FieldDescription>
          )}
        </Field>
        {mode === "model" && (
          <Field>
            <FieldLabel htmlFor="claude-approval-target">
              {t("claudeApproval.target")}
            </FieldLabel>
            <Select
              value={target}
              onValueChange={setTarget}
              disabled={
                !canWrite || edit.isPending || !group.claude_approval_available
              }
            >
              <SelectTrigger id="claude-approval-target">
                <SelectValue placeholder={t("claudeApproval.selectTarget")} />
              </SelectTrigger>
              <SelectContent>
                {choices.map((choice) => (
                  <SelectItem key={choice.id} value={choice.id}>
                    {choice.label}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <FieldDescription>{t("claudeApproval.modelHint")}</FieldDescription>
          </Field>
        )}
        {mode !== "off" && group.claude_approval_available && (
          <FieldDescription>
            {t("claudeApproval.groupHeader", { group: group.sid })}
          </FieldDescription>
        )}
      </FieldGroup>
      {edit.error && <FieldError>{errorText(t, edit.error)}</FieldError>}
      <DialogFooter>
        <Button type="button" variant="outline" onClick={onDone}>
          {t("common.cancel")}
        </Button>
        {canWrite && (
          <Button
            type="submit"
            disabled={
              edit.isPending ||
              (mode !== "off" && !group.claude_approval_available) ||
              (mode === "model" && !selected) ||
              (mode === saved.mode &&
                (mode !== "model" ||
                  (saved.mode === "model" &&
                    saved.upstream === selected?.upstream &&
                    saved.model === selected?.model)))
            }
          >
            {edit.isPending && <Spinner data-icon="inline-start" />}
            {t("common.save")}
          </Button>
        )}
      </DialogFooter>
    </form>
  )
}
