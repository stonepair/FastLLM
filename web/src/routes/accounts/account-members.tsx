import { useMemo, useState } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import {
  Link2,
  MoreHorizontal,
  Pencil,
  Plus,
  Search,
  Trash2,
  UserRound,
} from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import {
  inAccount,
  accountMembersQuery,
  deleteAccountMember,
  type MembersBase,
  updateAccountMember,
} from "@/api/accounts"
import type { AccountMember } from "@/api/types"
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
import { Input } from "@/components/ui/input"
import { Button } from "@/components/ui/button"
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
import { Skeleton } from "@/components/ui/skeleton"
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
import { relativeTime, usd } from "@/lib/format"
import { cn } from "@/lib/utils"
import { showFrom, stickyEnd } from "@/components/responsive"
import { Pager, usePages } from "@/components/pager"
import { PeriodCell } from "@/components/period-cell"
import { MemberDialog } from "./member-dialog"
import { AddMemberDialog } from "./add-member-dialog"
import { InviteDialog, PendingInvites } from "./invite-dialog"
import { type CustomerRole } from "@/lib/roles"

/**
 * A customer account's members: who signs in to it, their role, and what
 * the API keys each creates may spend together. The platform sees it in
 * the account editor and adds people by username; the account's owners
 * and admins see it in the portal and invite people with a link.
 */
export function AccountMembers({
  base,
  canManage,
  canManageOwners,
  canAdd = true,
  selfId,
  toolbar,
}: {
  base: MembersBase
  /** May add, change and remove members. */
  canManage: boolean
  /** May make, change or remove owners too. */
  canManageOwners: boolean
  /** Whether anyone can join (a personal account takes only its owner,
   * once it has one). */
  canAdd?: boolean
  /** The signed-in member, who cannot remove themselves. */
  selfId?: number
  /** Before the search box: e.g. which team is shown. */
  toolbar?: React.ReactNode
}) {
  const { t } = useTranslation()
  const members = useQuery(accountMembersQuery(base))
  const [editing, setEditing] = useState<AccountMember | "new" | null>(null)
  const [inviting, setInviting] = useState(false)
  const [adding, setAdding] = useState(false)
  const [deleting, setDeleting] = useState<AccountMember | null>(null)
  const all = useMemo(() => members.data ?? [], [members.data])
  const [q, setQ] = useState("")
  const shown = useMemo(() => {
    const f = q.trim().toLowerCase()
    return f
      ? all.filter(
          (m) =>
            m.username.toLowerCase().includes(f) ||
            (m.display_name?.toLowerCase().includes(f) ?? false)
        )
      : all
  }, [all, q])
  const page = usePages(shown, "accountMembers")
  const now = members.dataUpdatedAt
  const portal = base.kind === "portal"
  // An organization's admin adds people with a new login; invitations are
  // the team's own.
  const viaOrg = base.kind === "org"
  const touchable = (m: AccountMember) =>
    canManage && (canManageOwners || m.role !== "owner")

  const add =
    canManage &&
    (canAdd || all.length === 0) &&
    (viaOrg ? (
      <Button type="button" variant="outline" onClick={() => setAdding(true)}>
        <Plus data-icon="inline-start" />
        {t("portal.members.add")}
      </Button>
    ) : portal ? (
      // At once with a new login, or by a link for someone who has one.
      <div className="flex flex-wrap gap-2">
        <Button type="button" variant="outline" onClick={() => setAdding(true)}>
          <Plus data-icon="inline-start" />
          {t("portal.members.add")}
        </Button>
        <Button
          type="button"
          variant="outline"
          onClick={() => setInviting(true)}
        >
          <Link2 data-icon="inline-start" />
          {t("invites.create")}
        </Button>
      </div>
    ) : (
      <Button type="button" variant="outline" onClick={() => setEditing("new")}>
        <Plus data-icon="inline-start" />
        {t("accountMembers.add")}
      </Button>
    ))

  if (members.error)
    return <QueryError error={members.error} retry={members.refetch} />
  if (members.isPending) return <Skeleton className="h-32 w-full" />

  return (
    <div className="flex flex-col gap-3">
      {all.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <UserRound />
            </EmptyMedia>
            <EmptyTitle>{t("accountMembers.emptyTitle")}</EmptyTitle>
            <EmptyDescription>
              {t("accountMembers.emptyDescription")}
            </EmptyDescription>
          </EmptyHeader>
          {add && <EmptyContent>{add}</EmptyContent>}
        </Empty>
      ) : (
        <>
          <div className="flex flex-wrap items-center gap-2">
            {toolbar}
            <div className="relative w-full sm:w-64">
              <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
              <Input
                className="h-8 pl-8"
                placeholder={t("accountMembers.search")}
                aria-label={t("common.search")}
                value={q}
                onChange={(e) => setQ(e.target.value)}
              />
            </div>
            {add && <div className="ml-auto">{add}</div>}
          </div>
          <div className="rounded-md border bg-card" {...page.frame}>
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>{t("members.col.member")}</TableHead>
                  <TableHead>{t("members.col.role")}</TableHead>
                  <TableHead className={showFrom("md")}>
                    {t("accountMembers.col.quota")}
                  </TableHead>
                  <TableHead className={showFrom("lg")}>
                    {t("accountMembers.col.spent")}
                  </TableHead>
                  <TableHead className={showFrom("lg")}>
                    {t("members.col.lastLogin")}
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
                {shown.length === 0 && (
                  <TableRow>
                    <TableCell
                      colSpan={canManage ? 7 : 5}
                      className="h-16 text-center text-muted-foreground"
                    >
                      {t("accountMembers.noMatch")}
                    </TableCell>
                  </TableRow>
                )}
                {page.rows.map((m) => (
                  <MemberRow
                    key={m.id}
                    base={base}
                    member={m}
                    self={m.id === selfId}
                    canManage={canManage}
                    touchable={touchable(m)}
                    now={now}
                    onEdit={setEditing}
                    onDelete={setDeleting}
                  />
                ))}
              </TableBody>
            </Table>
          </div>
          <Pager pages={page} />
        </>
      )}
      {portal && canManage && <PendingInvites account={inAccount(base)} />}
      {editing && (
        <MemberDialog
          base={base}
          member={editing === "new" ? undefined : editing}
          first={all.length === 0}
          canManageOwners={canManageOwners}
          onClose={() => setEditing(null)}
        />
      )}
      {adding && (
        <AddMemberDialog
          base={base.kind === "platform" ? { kind: "portal" } : base}
          canManageOwners={canManageOwners}
          onClose={() => setAdding(false)}
        />
      )}
      {inviting && (
        <InviteDialog
          base={base}
          canManageOwners={canManageOwners}
          onClose={() => setInviting(false)}
        />
      )}
      <DeleteDialog
        base={base}
        member={deleting}
        onClose={() => setDeleting(null)}
      />
    </div>
  )
}

function MemberRow({
  base,
  member: m,
  self,
  canManage,
  touchable,
  now,
  onEdit,
  onDelete,
}: {
  base: MembersBase
  member: AccountMember
  self: boolean
  canManage: boolean
  touchable: boolean
  now: number
  onEdit: (m: AccountMember) => void
  onDelete: (m: AccountMember) => void
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const toggle = useMutation({
    mutationFn: (enabled: boolean) =>
      updateAccountMember(base, m.id, { enabled }),
    onSuccess: (saved) => {
      toast.success(t("members.saved", { name: saved.username }))
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  return (
    <TableRow className={cn(!m.enabled && "text-muted-foreground")}>
      <TableCell>
        <div className="flex flex-col">
          <span className="flex items-center gap-2 font-medium">
            {m.display_name ?? (
              <span className="font-normal text-muted-foreground">
                {t("orgs.noDisplayName")}
              </span>
            )}
            {self && <Badge variant="secondary">{t("members.you")}</Badge>}
            {!m.enabled && (
              <Badge variant="outline" className="text-muted-foreground">
                {t("members.disabled")}
              </Badge>
            )}
          </span>
          <span className="font-mono text-xs text-muted-foreground">
            {m.username}
          </span>
        </div>
      </TableCell>
      <TableCell>
        <Badge
          variant="outline"
          className={cn(m.role === "owner" && "border-primary/40 text-primary")}
        >
          {t(`accountMembers.role.${m.role as CustomerRole}`)}
        </Badge>
      </TableCell>
      <TableCell className={showFrom("md")}>
        {m.period !== null ? (
          <PeriodCell account={m} now={now} />
        ) : (
          <span className="text-sm text-muted-foreground">
            {t("accountMembers.noQuota")}
          </span>
        )}
      </TableCell>
      <TableCell className={cn("text-sm tabular-nums", showFrom("lg"))}>
        {usd(m.spent, lang)}
        {m.quota !== null && (
          <span className="text-muted-foreground"> / {usd(m.quota, lang)}</span>
        )}
        <span className="block text-xs text-muted-foreground">
          {t("accountMembers.apiKeyCount", { count: m.api_keys })}
        </span>
      </TableCell>
      <TableCell
        className={cn("text-sm text-muted-foreground", showFrom("lg"))}
      >
        {m.last_login_at === null
          ? t("members.never")
          : relativeTime(m.last_login_at * 1000, lang, now)}
      </TableCell>
      {canManage && (
        <>
          <TableCell className={showFrom("sm")}>
            <Switch
              checked={m.enabled}
              disabled={toggle.isPending || self || !touchable}
              onCheckedChange={(on) => toggle.mutate(on)}
              aria-label={t(m.enabled ? "members.disable" : "members.enable")}
            />
          </TableCell>
          <TableCell className={stickyEnd}>
            {touchable && (
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <Button
                    type="button"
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
                          {t("accountMembers.remove")}
                        </DropdownMenuItem>
                      </DropdownMenuGroup>
                    </>
                  )}
                </DropdownMenuContent>
              </DropdownMenu>
            )}
          </TableCell>
        </>
      )}
    </TableRow>
  )
}

function DeleteDialog({
  base,
  member,
  onClose,
}: {
  base: MembersBase
  member: AccountMember | null
  onClose: () => void
}) {
  const { t } = useTranslation()
  const remove = useMutation({
    mutationFn: (m: AccountMember) => deleteAccountMember(base, m.id),
    onSuccess: async (_, m) => {
      toast.success(t("accountMembers.removed", { name: m.username }))
      onClose()
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  return (
    <AlertDialog open={member !== null} onOpenChange={(o) => !o && onClose()}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>
            {t("accountMembers.removeTitle", { name: member?.username ?? "" })}
          </AlertDialogTitle>
          <AlertDialogDescription>
            {t("accountMembers.removeDescription", {
              count: member?.api_keys ?? 0,
            })}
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
            {t("accountMembers.remove")}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}
