/**
 * `/orgs`: every organization, for the platform. An organization groups
 * team accounts and has admins, who make teams in it and manage its
 * teams' members.
 */

import { useCallback, useMemo, useState } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import {
  Eye,
  Landmark,
  MoreHorizontal,
  Pencil,
  Plus,
  Search,
  ShieldCheck,
  Trash2,
  Users,
} from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { createOrg, orgsQuery } from "@/api/orgs"
import type { LoginCheck, Org } from "@/api/types"
import { useCanWrite } from "@/app/can"
import { PageHeader } from "@/components/page-header"
import { QueryError } from "@/components/query-error"
import { CopyText } from "@/components/copy-text"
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
  FieldError,
  FieldGroup,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { Textarea } from "@/components/ui/textarea"
import { errorText } from "@/i18n/errors"
import { relativeTime } from "@/lib/format"
import { cn } from "@/lib/utils"
import { DeleteOrgDialog, EditOrgDialog } from "./org-detail"
import {
  emptyPick,
  type LoginPick,
  LoginPicker,
  pickProblem,
  toOwner,
} from "./login-picker"

export function OrgsPage() {
  const { t } = useTranslation()
  const canWrite = useCanWrite("accounts")
  const orgs = useQuery(orgsQuery("platform"))
  const navigate = useNavigate()
  const [q, setQ] = useState("")
  const [creating, setCreating] = useState(false)
  const [editing, setEditing] = useState<Org | null>(null)
  const [deleting, setDeleting] = useState<Org | null>(null)
  const all = useMemo(() => orgs.data ?? [], [orgs.data])
  const shown = useMemo(() => {
    const f = q.trim().toLowerCase()
    return f
      ? all.filter(
          (o) =>
            o.name.toLowerCase().includes(f) ||
            (o.remark?.toLowerCase().includes(f) ?? false)
        )
      : all
  }, [all, q])
  const open = (sid: string) =>
    void navigate({ to: "/orgs/$id", params: { id: sid } })
  const create = canWrite && (
    <Button onClick={() => setCreating(true)}>
      <Plus data-icon="inline-start" />
      {t("orgs.create")}
    </Button>
  )

  return (
    <div className="flex flex-col gap-6">
      <PageHeader
        title={t("nav.orgs")}
        description={t("orgs.description")}
        actions={all.length > 0 && create}
      />
      {orgs.error ? (
        <QueryError error={orgs.error} retry={orgs.refetch} />
      ) : orgs.isPending ? (
        <div
          aria-hidden="true"
          className="grid gap-3 @2xl/main:grid-cols-2 @5xl/main:grid-cols-3 @7xl/main:grid-cols-4"
        >
          {[0, 1, 2].map((item) => (
            <Skeleton key={item} className="h-36 rounded-lg" />
          ))}
        </div>
      ) : all.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <Landmark />
            </EmptyMedia>
            <EmptyTitle>{t("orgs.emptyTitle")}</EmptyTitle>
            <EmptyDescription>{t("orgs.emptyDescription")}</EmptyDescription>
          </EmptyHeader>
          <EmptyContent>{create}</EmptyContent>
        </Empty>
      ) : (
        <div className="flex flex-col gap-3">
          <div className="relative w-full sm:w-64">
            <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
            <Input
              className="h-8 pl-8"
              placeholder={t("orgs.search")}
              aria-label={t("common.search")}
              value={q}
              onChange={(e) => setQ(e.target.value)}
            />
          </div>
          {shown.length === 0 ? (
            <p className="rounded-lg border px-4 py-6 text-center text-sm text-muted-foreground">
              {t("orgs.noMatch")}
            </p>
          ) : (
            <ul className="grid gap-3 @2xl/main:grid-cols-2 @5xl/main:grid-cols-3 @7xl/main:grid-cols-4">
              {shown.map((o) => (
                <li key={o.id} className="min-w-0">
                  <OrgCard
                    org={o}
                    canWrite={canWrite}
                    onOpen={() => open(o.sid)}
                    onEdit={() => setEditing(o)}
                    onDelete={() => setDeleting(o)}
                  />
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
      {editing && (
        <EditOrgDialog org={editing} onClose={() => setEditing(null)} />
      )}
      <DeleteOrgDialog
        org={deleting}
        onClose={() => setDeleting(null)}
        onDeleted={() => {}}
      />
      {creating && (
        <CreateOrgDialog
          onClose={() => setCreating(false)}
          onCreated={(sid) => {
            setCreating(false)
            open(sid)
          }}
        />
      )}
    </div>
  )
}

/**
 * An organization as a card, like a group's: its tile, its name and
 * short id (each copied with the icon that shows on its hover), its
 * remark, and at the foot how many teams and admins it has on the left
 * and when it was made on the right. The menu sits at the top right.
 */
function OrgCard({
  org: o,
  canWrite,
  onOpen,
  onEdit,
  onDelete,
}: {
  org: Org
  canWrite: boolean
  onOpen: () => void
  onEdit: () => void
  onDelete: () => void
}) {
  const { t, i18n } = useTranslation()
  return (
    <div
      role="link"
      tabIndex={0}
      aria-labelledby={`org-name-${o.id}`}
      // A dialog opened from the menu is portalled out of the card, but
      // React still bubbles its clicks here: only a click on the card
      // itself opens the organization.
      onClick={(e) => {
        if (e.currentTarget.contains(e.target as Node)) onOpen()
      }}
      onKeyDown={(e) => {
        if (e.target !== e.currentTarget) return
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault()
          onOpen()
        }
      }}
      className="group/card flex h-full min-h-36 cursor-pointer flex-col gap-3 rounded-lg border bg-card p-4 transition-colors outline-none hover:border-foreground/20 hover:bg-muted/30 focus-visible:ring-2 focus-visible:ring-ring/50 has-aria-expanded:border-foreground/20"
    >
      <div className="flex items-center gap-3">
        <span className="flex size-8 shrink-0 items-center justify-center rounded-md border bg-muted/60 text-muted-foreground">
          <Landmark aria-hidden="true" className="size-4" />
        </span>
        <div className="flex min-w-0 flex-1 flex-col">
          <span className="group flex min-w-0 items-center gap-1">
            <span id={`org-name-${o.id}`} className="truncate font-medium">
              {o.name}
            </span>
            <CopyText
              text={o.name}
              label={t("orgs.copyName")}
              className="size-4 [&_svg]:size-3"
            />
          </span>
          <span className="group flex min-w-0 items-center gap-1">
            <span className="truncate font-mono text-xs text-muted-foreground">
              {o.sid}
            </span>
            <CopyText
              text={o.sid}
              label={t("orgs.copyId")}
              className="size-4 [&_svg]:size-3"
            />
          </span>
        </div>
        {/* A flex box, not a block: a block's line box would sit the
            inline button on its text baseline, below the name's middle. */}
        <div
          className="-mr-1.5 flex opacity-60 transition-opacity group-hover/card:opacity-100 has-focus-visible:opacity-100 has-aria-expanded:opacity-100"
          onClick={(e) => e.stopPropagation()}
        >
          <OrgMenu
            canWrite={canWrite}
            onOpen={onOpen}
            onEdit={onEdit}
            onDelete={onDelete}
          />
        </div>
      </div>
      <span className="line-clamp-2 text-xs wrap-anywhere text-muted-foreground">
        {o.remark ?? t("orgs.noRemark")}
      </span>
      <div className="mt-auto flex items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-1.5">
          <Badge
            variant="outline"
            className={cn(
              "font-normal tabular-nums",
              o.teams === 0 ? "text-warning" : "text-muted-foreground"
            )}
          >
            <Users />
            {o.teams === 0
              ? t("orgs.noTeamsShort")
              : t("orgs.teamCount", { count: o.teams })}
          </Badge>
          <Badge
            variant="outline"
            className={cn(
              "font-normal tabular-nums",
              o.admins === 0 ? "text-warning" : "text-muted-foreground"
            )}
            title={o.admins === 0 ? t("orgs.noAdmins") : undefined}
          >
            <ShieldCheck />
            {o.admins === 0
              ? t("orgs.noAdminsShort")
              : t("orgs.adminCount", { count: o.admins })}
          </Badge>
        </div>
        <time
          className="shrink-0 text-xs text-muted-foreground"
          dateTime={new Date(o.created_at * 1000).toISOString()}
          title={t("orgs.col.created")}
        >
          {relativeTime(o.created_at * 1000, i18n.language)}
        </time>
      </div>
    </div>
  )
}

/** An organization's actions: its page for everyone, editing and
 * deleting for those who may change accounts. */
function OrgMenu({
  canWrite,
  onOpen,
  onEdit,
  onDelete,
}: {
  canWrite: boolean
  onOpen: () => void
  onEdit: () => void
  onDelete: () => void
}) {
  const { t } = useTranslation()
  return (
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
          <DropdownMenuItem onSelect={onOpen}>
            <Eye />
            {t("common.details")}
          </DropdownMenuItem>
          {canWrite && (
            <DropdownMenuItem onSelect={onEdit}>
              <Pencil />
              {t("common.edit")}
            </DropdownMenuItem>
          )}
        </DropdownMenuGroup>
        {canWrite && (
          <>
            <DropdownMenuSeparator />
            <DropdownMenuGroup>
              <DropdownMenuItem variant="destructive" onSelect={onDelete}>
                <Trash2 />
                {t("common.delete")}
              </DropdownMenuItem>
            </DropdownMenuGroup>
          </>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

/** A new organization: its name, a remark, and who runs it. */
function CreateOrgDialog({
  onClose,
  onCreated,
}: {
  onClose: () => void
  /** The new organization's short id. */
  onCreated: (sid: string) => void
}) {
  const { t } = useTranslation()
  const [name, setName] = useState("")
  const [showNote, setShowNote] = useState(false)
  const [remark, setRemark] = useState("")
  const [admin, setAdmin] = useState<LoginPick>(emptyPick)
  const [check, setCheck] = useState<LoginCheck | undefined>()
  const onCheck = useCallback((c: LoginCheck | undefined) => setCheck(c), [])
  const [tried, setTried] = useState(false)
  const nameBad = name.trim() === ""
  const save = useMutation({
    mutationFn: () =>
      createOrg({
        name: name.trim(),
        remark: remark.trim() || null,
        admin: toOwner(admin),
      }),
    onSuccess: (o) => {
      toast.success(t("orgs.created", { name: o.name }))
      onCreated(o.sid)
    },
  })
  const submit = (e: React.FormEvent) => {
    e.preventDefault()
    setTried(true)
    if (nameBad || pickProblem(admin, check)) return
    save.mutate()
  }
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="max-h-[85svh] overflow-hidden p-0 sm:max-w-[480px]">
        <form
          noValidate
          className="flex max-h-[85svh] min-w-0 flex-col"
          onSubmit={submit}
        >
          <DialogHeader className="shrink-0 border-b p-4 pr-12 sm:px-6">
            <DialogTitle>{t("orgs.create")}</DialogTitle>
            <DialogDescription className="sr-only">
              {t("orgs.createHint")}
            </DialogDescription>
          </DialogHeader>
          <FieldGroup className="min-h-0 gap-4 overflow-y-auto p-4 sm:px-6">
            <Field data-invalid={tried && nameBad}>
              <FieldLabel htmlFor="org-name">{t("orgs.form.name")}</FieldLabel>
              <Input
                id="org-name"
                autoFocus
                autoComplete="off"
                value={name}
                aria-invalid={tried && nameBad}
                onChange={(e) => setName(e.target.value)}
              />
              {tried && nameBad ? (
                <FieldError>{t("orgs.form.nameRequired")}</FieldError>
              ) : null}
            </Field>
            <LoginPicker
              value={admin}
              onChange={setAdmin}
              onCheck={onCheck}
              label={t("orgs.form.admin")}
              showErrors={tried}
            />
            {showNote ? (
              <Field>
                <FieldLabel htmlFor="org-remark">
                  {t("accounts.form.remark")}
                </FieldLabel>
                <Textarea
                  id="org-remark"
                  autoFocus
                  rows={2}
                  value={remark}
                  onChange={(e) => setRemark(e.target.value)}
                />
              </Field>
            ) : (
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="w-fit text-muted-foreground"
                onClick={() => setShowNote(true)}
              >
                <Plus />
                {t("accounts.form.addNote")}
              </Button>
            )}
          </FieldGroup>
          {save.error && (
            <p
              role="alert"
              className="px-4 pb-2 text-sm text-destructive sm:px-6"
            >
              {errorText(t, save.error)}
            </p>
          )}
          <DialogFooter className="m-0 shrink-0 bg-transparent px-4 py-3 sm:px-6">
            <Button type="button" variant="outline" onClick={onClose}>
              {t("common.cancel")}
            </Button>
            <Button type="submit" disabled={save.isPending}>
              {save.isPending && <Spinner data-icon="inline-start" />}
              {t("orgs.create")}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
