import { useEffect, useMemo, useState } from "react"
import { zodResolver } from "@hookform/resolvers/zod"
import { useMutation, useQuery } from "@tanstack/react-query"
import {
  FolderKanban,
  KeyRound,
  MoreHorizontal,
  Pencil,
  Plus,
  Trash2,
} from "lucide-react"
import { Controller, useForm, useWatch } from "react-hook-form"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"
import { z } from "zod"

import { accountMembersQuery } from "@/api/accounts"
import {
  createPortalApiKey,
  portalAccountInQuery,
  deletePortalApiKey,
  portalAccountQuery,
  portalApiKeysQuery,
  portalApiKeyModelsQuery,
  portalReachQuery,
  updatePortalApiKey,
  portalApiKeySecret,
  regeneratePortalApiKey,
} from "@/api/portal"
import { meQuery } from "@/api/session"
import type { ApiKey, CreatedApiKeyResponse, PortalGroup } from "@/api/types"
import { usePortalCan } from "@/app/can"
import { PageHeader } from "@/components/page-header"
import { Pager, usePages } from "@/components/pager"
import { QueryError } from "@/components/query-error"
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
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from "@/components/ui/empty"
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldError,
  FieldGroup,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { Switch } from "@/components/ui/switch"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { errorText } from "@/i18n/errors"
import { relativeTime, usd } from "@/lib/format"
import { cn } from "@/lib/utils"
import { dollars, micro } from "@/lib/money"
import { SecretDialog } from "@/routes/api-keys/secret-dialog"
import { showFrom, stickyEnd } from "@/components/responsive"
import { CopySecret } from "@/routes/api-keys/copy-secret"
import {
  optionalMoney,
  PERIODS,
  periodField,
  periodHasQuota,
  periodQuotaError,
} from "@/lib/quota-form"
import {
  accountInSettingsQuery,
  settingValue,
  settingsQuery,
} from "@/api/settings"
import { accountAllows } from "@/app/can"
import { AccountKindIcon } from "@/components/account-kind"
import { PortalGroupTag } from "@/routes/groups/group-models"
import { ReachTable } from "./reach-table"
import { projectsQuery } from "@/api/projects"

/**
 * `/portal/api-keys`: the member's API keys (or the account's, for roles that
 * see them all). Every API key is billed to the account and may only use
 * the account's groups; it counts against the member who made it, unless
 * it is a team's own (made by an owner or admin, for a service), which
 * counts against nobody's quota and stays when its maker leaves.
 */
export function PortalApiKeysPage() {
  const { t } = useTranslation()
  const apiKeys = useQuery(portalApiKeysQuery)
  const account = useQuery(portalAccountQuery)
  const me = useQuery(meQuery)
  const seeAll = usePortalCan("seeAllApiKeys")
  const canCreate = usePortalCan("writeOwnApiKeys")
  const writeAll = usePortalCan("writeAllApiKeys")
  // Names of who made each API key, for roles that see the whole account.
  const members = useQuery({
    ...accountMembersQuery({ kind: "portal" }),
    enabled: seeAll,
  })
  const [editing, setEditing] = useState<ApiKey | "new" | null>(null)
  const [deleting, setDeleting] = useState<ApiKey | null>(null)
  const [created, setCreated] = useState<CreatedApiKeyResponse | null>(null)
  const createdModels = useQuery({
    ...portalApiKeyModelsQuery(
      created?.api_key.id ?? 0,
      created?.api_key.user_id ?? 0
    ),
    enabled: created !== null,
  })
  const now = apiKeys.dataUpdatedAt
  const myId = me.data?.member?.id
  const groups = useMemo(
    () => new Map((account.data?.groups ?? []).map((g) => [g.id, g])),
    [account.data]
  )
  // Names of the projects its keys belong to.
  const projectList = useQuery({
    ...projectsQuery("portal"),
    enabled: (apiKeys.data ?? []).some((k) => k.project_id !== null),
  })
  const projectNames = useMemo(
    () => new Map((projectList.data ?? []).map((x) => [x.id, x.name])),
    [projectList.data]
  )
  const names = useMemo(
    () =>
      new Map(
        (members.data ?? []).map((m) => [m.id, m.display_name ?? m.username])
      ),
    [members.data]
  )
  const all = useMemo(
    () => [...(apiKeys.data ?? [])].sort((a, b) => b.created_at - a.created_at),
    [apiKeys.data]
  )
  const page = usePages(all, "portalApiKeys")
  const canWrite = (tk: ApiKey) =>
    writeAll || (canCreate && tk.member_id === myId)

  const create = canCreate && (
    <Button onClick={() => setEditing("new")}>
      <Plus data-icon="inline-start" />
      {t("apiKeys.create")}
    </Button>
  )

  return (
    <div className="flex flex-col gap-6">
      <PageHeader
        title={t("nav.portalApiKeys")}
        description={t(
          seeAll
            ? "portal.apiKeys.descriptionAll"
            : "portal.apiKeys.description"
        )}
        actions={all.length > 0 && create}
      />
      {apiKeys.error ? (
        <QueryError error={apiKeys.error} retry={apiKeys.refetch} />
      ) : apiKeys.isPending ? (
        <Skeleton className="h-40 w-full" />
      ) : all.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <KeyRound />
            </EmptyMedia>
            <EmptyTitle>{t("apiKeys.emptyTitle")}</EmptyTitle>
            <EmptyDescription>
              {t("portal.apiKeys.emptyDescription")}
            </EmptyDescription>
          </EmptyHeader>
          {create && <EmptyContent>{create}</EmptyContent>}
        </Empty>
      ) : (
        <div className="flex flex-col gap-3">
          <div className="rounded-md border bg-card" {...page.frame}>
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>{t("apiKeys.col.apiKey")}</TableHead>
                  <TableHead className={showFrom("lg")}>
                    {t("apiKeys.col.access")}
                  </TableHead>
                  {seeAll && (
                    <TableHead className={showFrom("md")}>
                      {t("portal.apiKeys.col.member")}
                    </TableHead>
                  )}
                  <TableHead className={showFrom("xl")}>
                    {t("portal.apiKeys.col.spent")}
                  </TableHead>
                  <TableHead className={showFrom("lg")}>
                    {t("apiKeys.col.usage")}
                  </TableHead>
                  <TableHead className={showFrom("sm")}>
                    {t("apiKeys.col.lastUsed")}
                  </TableHead>
                  <TableHead className={cn("w-0", showFrom("sm"))}>
                    <span className="sr-only">
                      {t("upstreams.col.enabled")}
                    </span>
                  </TableHead>
                  <TableHead className={cn("w-0", stickyEnd)}>
                    <span className="sr-only">{t("upstreams.actions")}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {page.rows.map((tk) => (
                  <ApiKeyRow
                    key={tk.id}
                    apiKey={tk}
                    now={now}
                    groups={tk.groups
                      .map((id) => groups.get(id))
                      .filter((g): g is PortalGroup => g !== undefined)}
                    member={
                      seeAll
                        ? tk.member_id === null
                          ? t("portal.apiKeys.shared")
                          : (names.get(tk.member_id) ?? `#${tk.member_id}`)
                        : undefined
                    }
                    project={
                      tk.project_id === null
                        ? undefined
                        : (projectNames.get(tk.project_id) ??
                          `#${tk.project_id}`)
                    }
                    canWrite={canWrite(tk)}
                    onEdit={setEditing}
                    onDelete={setDeleting}
                  />
                ))}
              </TableBody>
            </Table>
          </div>
          <Pager pages={page} />
        </div>
      )}
      {editing && account.data && (
        <ApiKeyDialog
          apiKey={editing === "new" ? undefined : editing}
          groups={account.data.groups}
          onClose={() => setEditing(null)}
          onCreated={(c) => {
            setEditing(null)
            setCreated(c)
          }}
        />
      )}
      {created && (
        <SecretDialog
          name={created.api_key.name}
          secret={created.secret}
          examples={createdModels}
          onDone={() => setCreated(null)}
        />
      )}
      <DeleteDialog apiKey={deleting} onClose={() => setDeleting(null)} />
    </div>
  )
}

function ApiKeyRow({
  apiKey: tk,
  now,
  groups,
  member,
  project,
  canWrite,
  onEdit,
  onDelete,
}: {
  apiKey: ApiKey
  now: number
  groups: PortalGroup[]
  member?: string
  /** The project it belongs to, by name. */
  project?: string
  canWrite: boolean
  onEdit: (tk: ApiKey) => void
  onDelete: (tk: ApiKey) => void
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const toggle = useMutation({
    mutationFn: (enabled: boolean) => updatePortalApiKey(tk.id, { enabled }),
    onSuccess: (saved) => {
      toast.success(
        t(saved.enabled ? "apiKeys.enabledToast" : "apiKeys.disabledToast", {
          name: saved.name,
        })
      )
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  const expired = tk.expires_at !== null && tk.expires_at * 1000 <= now
  const muted = !tk.enabled || expired
  const u = tk.usage
  return (
    <TableRow className={cn(muted && "text-muted-foreground")}>
      <TableCell>
        <div className="flex min-w-0 flex-col">
          <span className="flex min-w-0 items-center gap-1.5">
            <span className="truncate font-medium">{tk.name}</span>
            {project && (
              <Badge
                variant="outline"
                className="shrink-0 font-normal text-muted-foreground"
              >
                <FolderKanban />
                {project}
              </Badge>
            )}
          </span>
          <span className="flex items-center gap-2 text-xs text-muted-foreground">
            <span className="flex items-center gap-0.5">
              <span className="font-mono">{tk.hint}</span>
              {canWrite && (
                <CopySecret
                  name={tk.name}
                  copyable={tk.copyable}
                  fetch={() => portalApiKeySecret(tk.id)}
                  regenerate={() => regeneratePortalApiKey(tk.id)}
                />
              )}
            </span>
            {expired ? (
              <Badge variant="outline" className="text-destructive">
                {t("apiKeys.expired")}
              </Badge>
            ) : (
              tk.expires_at !== null && (
                <span>
                  {t("apiKeys.expires", {
                    when: relativeTime(tk.expires_at * 1000, lang, now),
                  })}
                </span>
              )
            )}
          </span>
        </div>
      </TableCell>
      <TableCell className={showFrom("lg")}>
        {groups.length === 0 ? (
          <span className="text-sm text-destructive">
            {t("apiKeys.noGroups")}
          </span>
        ) : (
          <div className="flex flex-wrap items-center gap-1">
            {groups.map((g) => (
              <PortalGroupTag key={g.id} group={g} />
            ))}
          </div>
        )}
      </TableCell>
      {member !== undefined && (
        <TableCell className={cn("text-sm", showFrom("md"))}>
          {member}
        </TableCell>
      )}
      <TableCell className={cn("text-sm tabular-nums", showFrom("xl"))}>
        {tk.spend_limit !== null
          ? t("apiKeys.spentOf", {
              spent: usd(tk.spent, lang),
              limit: usd(tk.spend_limit, lang),
            })
          : usd(tk.spent, lang)}
        {tk.period !== null && tk.period_quota !== null && (
          <span className="block text-xs text-muted-foreground">
            {t("accounts.periodOf", {
              period: t(
                `accounts.periodName.${tk.period as "day" | "week" | "month"}`
              ),
              spent: usd(tk.period_spent, lang),
              quota: usd(tk.period_quota, lang),
            })}
          </span>
        )}
      </TableCell>
      <TableCell className={cn("text-sm tabular-nums", showFrom("lg"))}>
        {u.requests === 0 ? (
          <span className="text-muted-foreground">{t("apiKeys.idle")}</span>
        ) : (
          <>
            {t("apiKeys.requests", { count: u.requests })}
            <span className="text-muted-foreground">
              {" · "}
              {usd(u.cost, lang)}
            </span>
          </>
        )}
      </TableCell>
      <TableCell
        className={cn("text-sm text-muted-foreground", showFrom("sm"))}
      >
        {tk.last_used_at === null
          ? t("apiKeys.never")
          : relativeTime(tk.last_used_at * 1000, lang, now)}
      </TableCell>
      <TableCell className={showFrom("sm")}>
        <Switch
          checked={tk.enabled}
          disabled={toggle.isPending || !canWrite}
          onCheckedChange={(on) => toggle.mutate(on)}
          aria-label={t(tk.enabled ? "apiKeys.disable" : "apiKeys.enable")}
        />
      </TableCell>
      <TableCell className={stickyEnd}>
        {canWrite && (
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button
                variant="ghost"
                size="icon-sm"
                aria-label={t("upstreams.actions")}
              >
                <MoreHorizontal />
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end">
              <DropdownMenuGroup>
                <DropdownMenuItem onSelect={() => onEdit(tk)}>
                  <Pencil />
                  {t("apiKeys.edit")}
                </DropdownMenuItem>
              </DropdownMenuGroup>
              <DropdownMenuSeparator />
              <DropdownMenuGroup>
                <DropdownMenuItem
                  variant="destructive"
                  onSelect={() => onDelete(tk)}
                >
                  <Trash2 />
                  {t("common.delete")}
                </DropdownMenuItem>
              </DropdownMenuGroup>
            </DropdownMenuContent>
          </DropdownMenu>
        )}
      </TableCell>
    </TableRow>
  )
}

const schema = z
  .object({
    name: z.string().trim().min(1, "apiKeys.form.nameRequired"),
    groups: z.array(z.string()).min(1, "apiKeys.form.groupsRequired"),
    expiry: z.enum(["never", "30", "90", "365"]),
    spendLimit: optionalMoney,
    period: periodField,
    periodQuota: optionalMoney,
  })
  .refine(periodHasQuota, periodQuotaError)

type Values = z.infer<typeof schema>

/** Create an API key, or change one: its name, groups and limits. A
 * new one goes to the account picked at the top: one's personal account
 * or a team one is in, this one at first. */
function ApiKeyDialog({
  apiKey,
  groups: hereGroups,
  onClose,
  onCreated,
}: {
  apiKey?: ApiKey
  /** The groups of the account this tab acts in. */
  groups: PortalGroup[]
  onClose: () => void
  onCreated: (c: CreatedApiKeyResponse) => void
}) {
  const { t } = useTranslation()
  const creating = apiKey === undefined
  const me = useQuery(meQuery).data
  const here = me?.current?.account_id
  // Where a new key may go: every account one may make API keys in.
  const targets = (me?.accounts ?? [])
    .filter(
      (a) => a.enabled && accountAllows(a.role, a.kind, "writeOwnApiKeys")
    )
    .sort(
      (a, b) =>
        Number(b.kind === "personal") - Number(a.kind === "personal") ||
        a.account_name.localeCompare(b.account_name)
    )
  // A new key is one's own at first: the personal account, else here.
  const personal = targets.find((a) => a.kind === "personal")
  const inTeam = targets.some((a) => a.kind === "team")
  const [target, setTarget] = useState<number | undefined>(
    personal?.account_id ?? here
  )
  const there = creating && target !== undefined && target !== here
  const into = there ? target : undefined
  const chosen = targets.find((a) => a.account_id === target) ?? me?.current
  // Another account's groups and defaults, when the key goes there.
  const elsewhere = useQuery({
    ...portalAccountInQuery(target ?? 0),
    enabled: there,
  })
  const groups = there ? (elsewhere.data?.groups ?? []) : hereGroups
  // A team's owners and admins may make the team's own API key, for a
  // service: nobody's quota bounds it, and it stays when they leave.
  const canShare =
    chosen?.kind === "team" &&
    accountAllows(chosen.role, chosen.kind, "writeAllApiKeys")
  const [shared, setShared] = useState(false)
  // A team's key may belong to one of the team's enabled projects.
  const projects = useQuery({
    ...projectsQuery("portal"),
    enabled: creating && chosen?.kind === "team",
  })
  const teamProjects = (projects.data ?? []).filter(
    (x) => x.enabled && x.teams.some((tm) => tm.id === chosen?.account_id)
  )
  const [project, setProject] = useState("none")
  // The account's default groups (its settings), those still usable.
  const hereSettings = useQuery({
    ...settingsQuery("account"),
    enabled: !there,
  })
  const thereSettings = useQuery({
    ...accountInSettingsQuery(target ?? 0),
    enabled: there,
  })
  const settings = there ? thereSettings : hereSettings
  const usable = new Set(groups.map((g) => g.id))
  const preset = settingValue<number[]>(
    settings.data,
    "default_api_key_groups",
    []
  ).filter((id) => usable.has(id))
  // "Now" for the expiry, fixed when the dialog opens.
  const [opened] = useState(() => Math.floor(Date.now() / 1000))
  const form = useForm<Values>({
    resolver: zodResolver(schema),
    defaultValues: {
      name: apiKey?.name ?? "",
      // The account's default groups; else, with one group, that one.
      groups:
        apiKey?.groups.map(String) ??
        (preset.length > 0
          ? preset.map(String)
          : groups.length === 1
            ? [String(groups[0].id)]
            : []),
      expiry: "never",
      spendLimit: dollars(apiKey?.spend_limit),
      period: (apiKey?.period as Values["period"] | null) ?? "none",
      periodQuota: dollars(apiKey?.period_quota),
    },
  })
  // The account's defaults may arrive after the dialog opens: apply them
  // then, to a new key whose groups have not been touched.
  const presetKey = preset.join(",")
  useEffect(() => {
    if (creating && presetKey && !form.formState.dirtyFields.groups)
      form.setValue("groups", presetKey.split(","))
  }, [creating, presetKey, form])
  // Another account: its groups, its defaults (else its one group).
  const groupsKey = groups.map((g) => g.id).join(",")
  const pick = (id: number) => {
    setTarget(id)
    setShared(false)
    setProject("none")
    form.resetField("groups", { defaultValue: [] })
  }
  useEffect(() => {
    if (!creating || form.formState.dirtyFields.groups) return
    const ids = groupsKey ? groupsKey.split(",") : []
    if (presetKey) form.setValue("groups", presetKey.split(","))
    else if (ids.length === 1) form.setValue("groups", ids)
  }, [creating, groupsKey, presetKey, form])
  const e = form.formState.errors
  const err = (m?: string) =>
    m ? t(m as "apiKeys.form.nameRequired") : undefined
  const period = useWatch({ control: form.control, name: "period" })
  const pickedGroups = useWatch({ control: form.control, name: "groups" })
  const picked = useMemo(
    () => pickedGroups.map(Number).sort((a, b) => a - b),
    [pickedGroups]
  )
  // What the key would pay per model, for the groups picked now.
  const prices = useQuery(portalReachQuery(picked, into))
  const save = useMutation({
    mutationFn: async (v: Values) => {
      const limits = {
        spend_limit: v.spendLimit === "" ? null : micro(v.spendLimit),
        period_quota:
          v.period === "none"
            ? null
            : { period: v.period, quota: micro(v.periodQuota) },
      }
      const groupIds = v.groups.map(Number)
      if (!creating) {
        await updatePortalApiKey(apiKey.id, {
          name: v.name.trim(),
          groups: groupIds,
          ...limits,
        })
        return null
      }
      return createPortalApiKey(
        {
          name: v.name.trim(),
          groups: groupIds,
          ...(canShare && shared && { shared: true }),
          ...(project !== "none" && { project: Number(project) }),
          expires_at:
            v.expiry === "never" ? null : opened + Number(v.expiry) * 86_400,
          ...limits,
        },
        into
      )
    },
    onSuccess: async (made) => {
      if (made) onCreated(made)
      else {
        toast.success(t("apiKeys.saved", { name: form.getValues("name") }))
        onClose()
      }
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
                ? t("apiKeys.form.createTitle")
                : t("members.form.editTitle", { name: apiKey.name })}
            </DialogTitle>
            <DialogDescription>
              {t(
                !creating && apiKey.member_id === null
                  ? "portal.apiKeys.sharedHint"
                  : creating && shared
                    ? "portal.apiKeys.sharedHint"
                    : "portal.apiKeys.dialogHint"
              )}
            </DialogDescription>
          </DialogHeader>
          <FieldGroup>
            {/* Only for someone in a team: personal or one of their teams. */}
            {creating && inTeam && (
              <Field>
                <FieldLabel htmlFor="pt-owner">
                  {t("portal.apiKeys.owner")}
                </FieldLabel>
                <Select
                  value={target === undefined ? "" : String(target)}
                  onValueChange={(v) => pick(Number(v))}
                >
                  <SelectTrigger id="pt-owner" className="w-full sm:w-64">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectGroup>
                      {targets.map((a) => (
                        <SelectItem
                          key={a.account_id}
                          value={String(a.account_id)}
                        >
                          <AccountKindIcon kind={a.kind} className="size-3.5" />
                          {a.kind === "personal"
                            ? t("accountSwitch.kind.personal")
                            : a.account_name}
                        </SelectItem>
                      ))}
                    </SelectGroup>
                  </SelectContent>
                </Select>
                <FieldDescription>
                  {t(
                    chosen?.kind === "team"
                      ? "portal.apiKeys.ownerTeam"
                      : "portal.apiKeys.ownerPersonal"
                  )}
                </FieldDescription>
              </Field>
            )}
            {creating && teamProjects.length > 0 && (
              <Field>
                <FieldLabel htmlFor="pt-project">
                  {t("projects.owner")}
                </FieldLabel>
                <Select value={project} onValueChange={setProject}>
                  <SelectTrigger id="pt-project" className="w-full sm:w-64">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectGroup>
                      <SelectItem value="none">
                        {t("projects.ownerNone")}
                      </SelectItem>
                      {teamProjects.map((x) => (
                        <SelectItem key={x.id} value={String(x.id)}>
                          {x.name}
                        </SelectItem>
                      ))}
                    </SelectGroup>
                  </SelectContent>
                </Select>
                <FieldDescription>{t("projects.ownerHint")}</FieldDescription>
              </Field>
            )}
            {creating && canShare && (
              <Field orientation="horizontal">
                <FieldContent>
                  <FieldLabel htmlFor="pt-shared">
                    {t("portal.apiKeys.sharedLabel")}
                  </FieldLabel>
                  <FieldDescription>
                    {t("portal.apiKeys.sharedOption")}
                  </FieldDescription>
                </FieldContent>
                <Switch
                  id="pt-shared"
                  checked={shared}
                  onCheckedChange={setShared}
                />
              </Field>
            )}
            <Field data-invalid={Boolean(e.name)}>
              <FieldLabel htmlFor="pt-name">
                {t("apiKeys.form.name")}
              </FieldLabel>
              <Input
                id="pt-name"
                autoComplete="off"
                aria-invalid={Boolean(e.name)}
                {...form.register("name")}
              />
              {e.name ? (
                <FieldError>{err(e.name.message)}</FieldError>
              ) : (
                <FieldDescription>
                  {t("apiKeys.form.nameHint")}
                </FieldDescription>
              )}
            </Field>
            <Field data-invalid={Boolean(e.groups)}>
              <FieldLabel>{t("apiKeys.form.pickGroups")}</FieldLabel>
              {groups.length === 0 ? (
                <p className="text-sm text-muted-foreground">
                  {t("portal.overview.noGroups")}
                </p>
              ) : (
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
                      {groups.map((g) => (
                        <ToggleGroupItem
                          key={g.id}
                          value={String(g.id)}
                          className="h-auto border-dashed p-0.5 opacity-60 data-[state=on]:border-solid data-[state=on]:border-transparent data-[state=on]:bg-transparent data-[state=on]:opacity-100"
                        >
                          <PortalGroupTag group={g} />
                        </ToggleGroupItem>
                      ))}
                    </ToggleGroup>
                  )}
                />
              )}
              {e.groups && <FieldError>{err(e.groups.message)}</FieldError>}
            </Field>
            {groups.length > 0 && (
              <Field>
                <FieldLabel>{t("reach.preview")}</FieldLabel>
                {picked.length === 0 ? (
                  <p className="text-sm text-muted-foreground">
                    {t("reach.previewEmpty")}
                  </p>
                ) : prices.error ? (
                  <p className="text-sm text-destructive">
                    {errorText(t, prices.error)}
                  </p>
                ) : prices.data ? (
                  <ReachTable rows={prices.data} empty={t("reach.none")} />
                ) : (
                  <div className="h-16 animate-pulse rounded-md bg-muted" />
                )}
              </Field>
            )}
            {creating && (
              <Field>
                <FieldLabel>{t("apiKeys.form.expiry")}</FieldLabel>
                <Controller
                  control={form.control}
                  name="expiry"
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
                      <ToggleGroupItem value="never">
                        {t("apiKeys.form.expiryNever")}
                      </ToggleGroupItem>
                      {(["30", "90", "365"] as const).map((d) => (
                        <ToggleGroupItem key={d} value={d}>
                          {t("apiKeys.form.expiryIn", { days: d })}
                        </ToggleGroupItem>
                      ))}
                    </ToggleGroup>
                  )}
                />
              </Field>
            )}
            <Field>
              <FieldLabel>{t("portal.apiKeys.periodQuota")}</FieldLabel>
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
                  <FieldLabel htmlFor="pt-pq">
                    {t("accounts.form.periodQuota")}
                  </FieldLabel>
                  <Input
                    id="pt-pq"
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
              <Field data-invalid={Boolean(e.spendLimit)}>
                <FieldLabel htmlFor="pt-limit">
                  {t("apiKeys.form.spendLimit")}
                </FieldLabel>
                <Input
                  id="pt-limit"
                  inputMode="decimal"
                  className="tabular-nums"
                  aria-invalid={Boolean(e.spendLimit)}
                  {...form.register("spendLimit")}
                />
                {e.spendLimit && (
                  <FieldError>{err(e.spendLimit.message)}</FieldError>
                )}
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
              {t(creating ? "apiKeys.create" : "common.save")}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

function DeleteDialog({
  apiKey,
  onClose,
}: {
  apiKey: ApiKey | null
  onClose: () => void
}) {
  const { t } = useTranslation()
  const remove = useMutation({
    mutationFn: (tk: ApiKey) => deletePortalApiKey(tk.id),
    onSuccess: async (_, tk) => {
      toast.success(t("apiKeys.deleted", { name: tk.name }))
      onClose()
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  return (
    <AlertDialog open={apiKey !== null} onOpenChange={(o) => !o && onClose()}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>
            {t("apiKeys.deleteTitle", { name: apiKey?.name ?? "" })}
          </AlertDialogTitle>
          <AlertDialogDescription>
            {t("apiKeys.deleteDescription")}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            disabled={remove.isPending}
            onClick={(ev) => {
              ev.preventDefault()
              if (apiKey) remove.mutate(apiKey)
            }}
          >
            {t("common.delete")}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}
