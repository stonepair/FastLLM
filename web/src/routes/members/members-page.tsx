import { useState } from "react"
import { zodResolver } from "@hookform/resolvers/zod"
import { useMutation, useQuery } from "@tanstack/react-query"
import {
  Check,
  KeyRound,
  MoreHorizontal,
  Pencil,
  Plus,
  Search,
  Trash2,
  UserRound,
} from "lucide-react"
import { Controller, useForm, useWatch } from "react-hook-form"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"
import { z } from "zod"

import {
  createMember,
  deleteMember,
  memberCandidatesQuery,
  membersQuery,
  updateMember,
} from "@/api/members"
import { meQuery } from "@/api/session"
import type { Member, MemberCandidate } from "@/api/types"
import { MemberAvatar } from "@/components/member-avatar"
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
  FieldDescription,
  FieldError,
  FieldGroup,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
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
import { errorText } from "@/i18n/errors"
import { relativeTime } from "@/lib/format"
import { cn } from "@/lib/utils"
import { showFrom, stickyEnd } from "@/components/responsive"

type Role = "owner" | "operator" | "viewer"
const ROLES: Role[] = ["owner", "operator", "viewer"]

export function MembersPage() {
  const { t } = useTranslation()
  const members = useQuery(membersQuery)
  const me = useQuery(meQuery)
  const [editing, setEditing] = useState<Member | "new" | null>(null)
  const [deleting, setDeleting] = useState<Member | null>(null)
  const canManage = me.data?.platform_role === "owner"
  const all = members.data ?? []
  const page = usePages(all, "members")
  const now = members.dataUpdatedAt

  const create = canManage && (
    <Button onClick={() => setEditing("new")}>
      <Plus data-icon="inline-start" />
      {t("members.create")}
    </Button>
  )

  return (
    <div className="flex flex-col gap-6">
      <PageHeader
        title={t("nav.members")}
        description={t("members.description")}
        actions={all.length > 0 && create}
      />
      {members.error ? (
        <QueryError error={members.error} retry={members.refetch} />
      ) : members.isPending ? (
        <Skeleton className="h-40 w-full" />
      ) : all.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <UserRound />
            </EmptyMedia>
            <EmptyTitle>{t("members.emptyTitle")}</EmptyTitle>
            <EmptyDescription>{t("members.emptyDescription")}</EmptyDescription>
          </EmptyHeader>
          <EmptyContent>{create}</EmptyContent>
        </Empty>
      ) : (
        <div className="flex flex-col gap-3">
          {!canManage && (
            <p className="text-sm text-muted-foreground">
              {t("members.readOnly")}
            </p>
          )}
          <div className="rounded-md border bg-card" {...page.frame}>
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>{t("members.col.admin")}</TableHead>
                  <TableHead>{t("members.col.role")}</TableHead>
                  <TableHead className={showFrom("md")}>
                    {t("members.col.lastLogin")}
                  </TableHead>
                  <TableHead className={showFrom("lg")}>
                    {t("members.col.created")}
                  </TableHead>
                  {canManage && (
                    <>
                      <TableHead className={cn("w-0", showFrom("sm"))}>
                        <span className="sr-only">
                          {t("upstreams.col.enabled")}
                        </span>
                      </TableHead>
                      <TableHead className={cn("w-0", stickyEnd)}>
                        <span className="sr-only">
                          {t("upstreams.actions")}
                        </span>
                      </TableHead>
                    </>
                  )}
                </TableRow>
              </TableHeader>
              <TableBody>
                {page.rows.map((m) => (
                  <MemberRow
                    key={m.id}
                    member={m}
                    self={me.data?.member?.id === m.id}
                    canManage={canManage}
                    now={now}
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
      {editing && (
        <MemberDialog
          member={editing === "new" ? undefined : editing}
          first={all.length === 0}
          onClose={() => setEditing(null)}
        />
      )}
      <DeleteMemberDialog member={deleting} onClose={() => setDeleting(null)} />
    </div>
  )
}

function MemberRow({
  member: m,
  self,
  canManage,
  now,
  onEdit,
  onDelete,
}: {
  member: Member
  self: boolean
  canManage: boolean
  now: number
  onEdit: (m: Member) => void
  onDelete: (m: Member) => void
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const toggle = useMutation({
    mutationFn: (enabled: boolean) => updateMember(m.id, { enabled }),
    onSuccess: (saved) => {
      toast.success(t("members.saved", { name: saved.username }))
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  return (
    <TableRow className={cn(!m.enabled && "text-muted-foreground")}>
      <TableCell>
        <div className="flex items-center gap-3">
          <MemberAvatar
            id={m.id}
            name={m.display_name ?? m.username}
            muted={!m.enabled}
          />
          <div className="flex min-w-0 flex-col">
            <span className="flex items-center gap-2 font-medium">
              {m.display_name ?? m.username}
              {self && <Badge variant="secondary">{t("members.you")}</Badge>}
              {!m.enabled && (
                <Badge variant="outline" className="text-muted-foreground">
                  {t("members.disabled")}
                </Badge>
              )}
            </span>
            {m.display_name && (
              <span className="font-mono text-xs text-muted-foreground">
                {m.username}
              </span>
            )}
          </div>
        </div>
      </TableCell>
      <TableCell>
        <Badge
          variant="outline"
          className={cn(m.role === "owner" && "border-primary/40 text-primary")}
        >
          {t(`members.role.${m.role as Role}`)}
        </Badge>
      </TableCell>
      <TableCell
        className={cn("text-sm text-muted-foreground", showFrom("md"))}
      >
        {m.last_login_at === null
          ? t("members.never")
          : relativeTime(m.last_login_at * 1000, lang, now)}
      </TableCell>
      <TableCell
        className={cn("text-sm text-muted-foreground", showFrom("lg"))}
      >
        {new Date(m.created_at * 1000).toLocaleDateString(lang)}
      </TableCell>
      {canManage && (
        <>
          <TableCell className={showFrom("sm")}>
            <Switch
              checked={m.enabled}
              disabled={toggle.isPending || self}
              onCheckedChange={(on) => toggle.mutate(on)}
              aria-label={t(m.enabled ? "members.disable" : "members.enable")}
            />
          </TableCell>
          <TableCell className={stickyEnd}>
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
                  <DropdownMenuItem onSelect={() => onEdit(m)}>
                    <Pencil />
                    {t("members.edit")}
                  </DropdownMenuItem>
                  <DropdownMenuItem onSelect={() => onEdit(m)}>
                    <KeyRound />
                    {t("members.resetPassword")}
                  </DropdownMenuItem>
                </DropdownMenuGroup>
                {!self && (
                  <>
                    <DropdownMenuSeparator />
                    <DropdownMenuGroup>
                      <DropdownMenuItem
                        variant="destructive"
                        onSelect={() => onDelete(m)}
                      >
                        <Trash2 />
                        {t("common.delete")}
                      </DropdownMenuItem>
                    </DropdownMenuGroup>
                  </>
                )}
              </DropdownMenuContent>
            </DropdownMenu>
          </TableCell>
        </>
      )}
    </TableRow>
  )
}

/** A new admin: a new login, or an existing one in no account. */
type Source = "new" | "existing"

const schema = (creating: boolean) =>
  z
    .object({
      source: z.enum(["new", "existing"]),
      username: z.string().trim(),
      displayName: z.string(),
      password: z.string(),
      role: z.enum(["owner", "operator", "viewer"]),
    })
    .superRefine((v, ctx) => {
      const existing = creating && v.source === "existing"
      if (v.username === "")
        ctx.addIssue({
          code: "custom",
          path: ["username"],
          message: existing
            ? "members.form.pickRequired"
            : "members.form.usernameRequired",
        })
      // An existing login keeps its password; an edit may keep it too.
      const ok = existing
        ? v.password === ""
        : (!creating && v.password === "") ||
          (v.password.length >= 8 && v.password.length <= 256)
      if (!ok)
        ctx.addIssue({
          code: "custom",
          path: ["password"],
          message: "auth.passwordInvalid",
        })
    })

/** Create a member, or edit one (role, name, and optionally a new password). */
function MemberDialog({
  member,
  first,
  onClose,
}: {
  member?: Member
  first: boolean
  onClose: () => void
}) {
  const { t } = useTranslation()
  const creating = member === undefined
  const candidates = useQuery({
    ...memberCandidatesQuery,
    enabled: creating && !first,
  })
  const form = useForm<z.infer<ReturnType<typeof schema>>>({
    resolver: zodResolver(schema(creating)),
    defaultValues: {
      source: "new",
      username: member?.username ?? "",
      displayName: member?.display_name ?? "",
      password: "",
      role:
        (member?.role as Role | undefined) ?? (first ? "owner" : "operator"),
    },
  })
  const source = useWatch({ control: form.control, name: "source" })
  const existing = creating && source === "existing"
  const e = form.formState.errors
  const err = (m?: string) => (m ? t(m as "auth.passwordInvalid") : undefined)
  const save = useMutation({
    mutationFn: (v: z.infer<ReturnType<typeof schema>>) =>
      creating
        ? createMember(
            existing
              ? { username: v.username.trim(), role: v.role }
              : {
                  username: v.username.trim(),
                  password: v.password,
                  role: v.role,
                  display_name: v.displayName.trim() || null,
                }
          )
        : updateMember(member.id, {
            display_name: v.displayName.trim() || null,
            role: v.role,
            ...(v.password !== "" && { password: v.password }),
          }),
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
      <DialogContent className="sm:max-w-md">
        <form
          noValidate
          className="flex flex-col gap-5"
          onSubmit={form.handleSubmit((v) => save.mutate(v))}
        >
          <DialogHeader>
            <DialogTitle>
              {creating
                ? t("members.form.createTitle")
                : t("members.form.editTitle", { name: member.username })}
            </DialogTitle>
            {first && (
              <DialogDescription>{t("members.firstOwner")}</DialogDescription>
            )}
          </DialogHeader>
          <FieldGroup>
            {creating && !first && (
              <ToggleGroup
                type="single"
                variant="outline"
                size="sm"
                className="w-full"
                value={source}
                onValueChange={(v) => {
                  if (!v) return
                  form.reset({
                    ...form.getValues(),
                    source: v as Source,
                    username: "",
                    password: "",
                  })
                }}
              >
                <ToggleGroupItem value="new" className="flex-1">
                  {t("members.form.sourceNew")}
                </ToggleGroupItem>
                <ToggleGroupItem value="existing" className="flex-1">
                  {t("members.form.sourceExisting")}
                </ToggleGroupItem>
              </ToggleGroup>
            )}
            {existing ? (
              <Field data-invalid={Boolean(e.username)}>
                <FieldLabel>{t("members.form.pickLogin")}</FieldLabel>
                <Controller
                  control={form.control}
                  name="username"
                  render={({ field }) => (
                    <LoginList
                      logins={candidates.data ?? []}
                      loading={candidates.isPending}
                      value={field.value}
                      onChange={field.onChange}
                    />
                  )}
                />
                {e.username ? (
                  <FieldError>{err(e.username.message)}</FieldError>
                ) : (
                  <FieldDescription>
                    {t("members.form.pickHint")}
                  </FieldDescription>
                )}
              </Field>
            ) : (
              <>
                <Field data-invalid={Boolean(e.username)}>
                  <FieldLabel htmlFor="m-username">
                    {t("members.form.username")}
                  </FieldLabel>
                  <Input
                    id="m-username"
                    autoComplete="off"
                    disabled={!creating}
                    aria-invalid={Boolean(e.username)}
                    {...form.register("username")}
                  />
                  {e.username ? (
                    <FieldError>{err(e.username.message)}</FieldError>
                  ) : (
                    <FieldDescription>
                      {t("members.form.usernameHint")}
                    </FieldDescription>
                  )}
                </Field>
                <Field>
                  <FieldLabel htmlFor="m-display">
                    {t("members.form.displayName")}
                  </FieldLabel>
                  <Input
                    id="m-display"
                    placeholder={t("members.form.displayNamePlaceholder")}
                    {...form.register("displayName")}
                  />
                </Field>
                <Field data-invalid={Boolean(e.password)}>
                  <FieldLabel htmlFor="m-password">
                    {t(
                      creating
                        ? "members.form.password"
                        : "members.form.newPassword"
                    )}
                  </FieldLabel>
                  <Input
                    id="m-password"
                    type="password"
                    autoComplete="new-password"
                    aria-invalid={Boolean(e.password)}
                    {...form.register("password")}
                  />
                  {e.password ? (
                    <FieldError>{err(e.password.message)}</FieldError>
                  ) : (
                    <FieldDescription>
                      {t(
                        creating
                          ? "members.form.passwordHint"
                          : "members.form.newPasswordHint"
                      )}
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
                  <div className="flex flex-col gap-2">
                    {ROLES.map((r) => (
                      <button
                        key={r}
                        type="button"
                        disabled={first && r !== "owner"}
                        aria-pressed={field.value === r}
                        onClick={() => field.onChange(r)}
                        className={cn(
                          "flex flex-col gap-0.5 rounded-md border bg-card p-2.5 text-left transition-colors hover:bg-muted/50 disabled:opacity-50",
                          field.value === r && "border-primary bg-primary/5"
                        )}
                      >
                        <span className="text-sm font-medium">
                          {t(`members.role.${r}`)}
                        </span>
                        <span className="text-xs text-muted-foreground">
                          {t(`members.roleHint.${r}`)}
                        </span>
                      </button>
                    ))}
                  </div>
                )}
              />
            </Field>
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
              {t("common.save")}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

/** Logins in no account to pick one from, searchable by username or
 * name: the username on top, the name under it. */
function LoginList({
  logins,
  loading,
  value,
  onChange,
}: {
  logins: MemberCandidate[]
  loading: boolean
  value: string
  onChange: (username: string) => void
}) {
  const { t } = useTranslation()
  const [q, setQ] = useState("")
  const f = q.trim().toLowerCase()
  const shown = f
    ? logins.filter(
        (l) =>
          l.username.toLowerCase().includes(f) ||
          (l.display_name ?? "").toLowerCase().includes(f)
      )
    : logins
  if (loading) return <Skeleton className="h-24 w-full" />
  if (logins.length === 0)
    return (
      <p className="rounded-md border border-dashed px-3 py-6 text-center text-sm text-muted-foreground">
        {t("members.form.noCandidates")}
      </p>
    )
  return (
    <div className="flex flex-col gap-2">
      <div className="relative">
        <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
        <Input
          className="h-8 pl-8"
          placeholder={t("members.form.searchLogins")}
          value={q}
          onChange={(e) => setQ(e.target.value)}
        />
      </div>
      <div
        role="radiogroup"
        className="max-h-56 divide-y overflow-y-auto rounded-md border bg-card"
      >
        {shown.length === 0 ? (
          <p className="px-3 py-4 text-center text-sm text-muted-foreground">
            {t("members.form.noLoginMatch")}
          </p>
        ) : (
          shown.map((l) => {
            const on = value === l.username
            return (
              <button
                key={l.username}
                type="button"
                role="radio"
                aria-checked={on}
                onClick={() => onChange(l.username)}
                className={cn(
                  "flex w-full items-center gap-3 px-3 py-2 text-left transition-colors hover:bg-muted/50",
                  on && "bg-primary/5"
                )}
              >
                <span className="flex min-w-0 flex-1 flex-col">
                  <span className="truncate text-sm font-medium">
                    {l.username}
                  </span>
                  {l.display_name && (
                    <span className="truncate text-xs text-muted-foreground">
                      {l.display_name}
                    </span>
                  )}
                </span>
                {on && <Check className="size-4 shrink-0 text-primary" />}
              </button>
            )
          })
        )}
      </div>
    </div>
  )
}

function DeleteMemberDialog({
  member,
  onClose,
}: {
  member: Member | null
  onClose: () => void
}) {
  const { t } = useTranslation()
  const remove = useMutation({
    mutationFn: (m: Member) => deleteMember(m.id),
    onSuccess: async (_, m) => {
      toast.success(t("members.deleted", { name: m.username }))
      onClose()
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  return (
    <AlertDialog open={member !== null} onOpenChange={(o) => !o && onClose()}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>
            {t("members.deleteTitle", { name: member?.username ?? "" })}
          </AlertDialogTitle>
          <AlertDialogDescription>
            {t("members.deleteDescription")}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            disabled={remove.isPending}
            onClick={(ev) => {
              ev.preventDefault()
              if (member) remove.mutate(member)
            }}
          >
            {t("common.delete")}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}
