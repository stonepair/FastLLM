/**
 * `/orgs/$id`: one organization, for the platform. Its teams (put in or
 * taken out here; a team is in one organization at most), who runs it,
 * and, in a drawer from the header, its history. Billing stays on each team.
 */

import { useCallback, useMemo, useState } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import { Link, useNavigate } from "@tanstack/react-router"
import { Landmark, Plus, ShieldCheck, X } from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import {
  addOrgAdmin,
  deleteOrg,
  orgAdminsQuery,
  orgHistoryQuery,
  orgTeamsQuery,
  orgsQuery,
  removeOrgAdmin,
  removeOrgTeam,
  updateOrg,
} from "@/api/orgs"
import type { LoginCheck, Org, OrgAdmin } from "@/api/types"
import { useCanWrite } from "@/app/can"
import { useCrumbs } from "@/app/crumbs"
import { PagedAuditHistory } from "@/components/audit-timeline"
import {
  DeletePageButton,
  DetailHeader,
  DetailSkeleton,
  EditPageButton,
  HistoryPageButton,
  HistorySheet,
  StatStrip,
} from "@/components/detail-page"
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
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from "@/components/ui/empty"
import { Field, FieldGroup, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { Textarea } from "@/components/ui/textarea"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { errorText } from "@/i18n/errors"
import { relativeTime, usd } from "@/lib/format"
import { cn } from "@/lib/utils"
import { showFrom } from "@/components/responsive"
import { ProjectsPage } from "@/routes/projects/projects-page"
import { type ProjectTab, ProjectSheet } from "@/routes/projects/project-detail"
import { SpendReportPage } from "@/routes/reports/spend-report-page"
import {
  emptyPick,
  type LoginPick,
  LoginPicker,
  pickProblem,
  toOwner,
} from "./login-picker"

/** The organization page's tabs. Its changes are in a drawer from the
 * header (`?history=1`). */
export type OrgTab = "teams" | "projects" | "spend" | "admins"

/** The project open in the drawer over the page, and its tab. */
export type OrgProject = { sid: string; tab: ProjectTab } | null

export function OrgDetailPage({
  id,
  tab,
  onTab,
  project = null,
  onProject = () => {},
  history = false,
  onHistory = () => {},
}: {
  /** The organization's short id, from the address. */
  id: string
  tab: OrgTab
  onTab: (t: OrgTab) => void
  project?: OrgProject
  onProject?: (p: OrgProject) => void
  /** The history drawer is open (`?history=1`). */
  history?: boolean
  onHistory?: (open: boolean) => void
}) {
  const { t } = useTranslation()
  const orgs = useQuery(orgsQuery("platform"))
  if (orgs.error) return <QueryError error={orgs.error} retry={orgs.refetch} />
  if (!orgs.data) return <DetailSkeleton />
  const org = orgs.data.find((o) => o.sid === id)
  if (!org)
    return (
      <Empty>
        <EmptyHeader>
          <EmptyTitle>{t("notFound.title")}</EmptyTitle>
          <EmptyDescription>{t("orgs.noMatch")}</EmptyDescription>
        </EmptyHeader>
      </Empty>
    )
  return (
    <Detail
      org={org}
      tab={tab}
      onTab={onTab}
      project={project}
      onProject={onProject}
      history={history}
      onHistory={onHistory}
    />
  )
}

function Detail({
  org,
  tab,
  onTab,
  project,
  onProject,
  history,
  onHistory,
}: {
  org: Org
  tab: OrgTab
  onTab: (t: OrgTab) => void
  project: OrgProject
  onProject: (p: OrgProject) => void
  history: boolean
  onHistory: (open: boolean) => void
}) {
  const { t } = useTranslation()
  useCrumbs({ label: org.name })
  const canWrite = useCanWrite("accounts")
  const navigate = useNavigate()
  const [editing, setEditing] = useState(false)
  const [deleting, setDeleting] = useState(false)
  return (
    <div className="mx-auto flex w-full max-w-6xl flex-col gap-6">
      <DetailHeader
        icon={
          <span className="flex size-8 items-center justify-center rounded-md border bg-card">
            <Landmark className="size-4 text-muted-foreground" />
          </span>
        }
        title={org.name}
        subtitle={org.remark ?? t("orgs.noRemark")}
        actions={
          <>
            <HistoryPageButton onOpen={() => onHistory(true)} />
            {canWrite && (
              <>
                <EditPageButton onEdit={() => setEditing(true)} />
                <DeletePageButton onDelete={() => setDeleting(true)} />
              </>
            )}
          </>
        }
      />
      <StatStrip
        stats={[
          { label: t("orgs.col.teams"), value: org.teams },
          { label: t("orgs.col.admins"), value: org.admins },
        ]}
      />
      <Tabs value={tab} onValueChange={(v) => onTab(v as OrgTab)}>
        <TabsList variant="line">
          <TabsTrigger value="teams">{t("orgs.tabTeams")}</TabsTrigger>
          <TabsTrigger value="projects">{t("nav.projects")}</TabsTrigger>
          <TabsTrigger value="spend">{t("orgs.tabSpend")}</TabsTrigger>
          <TabsTrigger value="admins">{t("orgs.tabAdmins")}</TabsTrigger>
        </TabsList>
        <TabsContent value="teams" className="pt-4">
          <Teams org={org} canWrite={canWrite} />
        </TabsContent>
        <TabsContent value="projects" className="pt-4">
          <ProjectsPage
            org={org}
            onOpen={(sid) => onProject({ sid, tab: "overview" })}
          />
        </TabsContent>
        <TabsContent value="spend" className="pt-4">
          <SpendReportPage where="platform" org={org.id} />
        </TabsContent>
        <TabsContent value="admins" className="pt-4">
          <Admins org={org} canWrite={canWrite} />
        </TabsContent>
      </Tabs>
      <HistorySheet open={history} onOpenChange={onHistory}>
        <PagedAuditHistory
          query={orgHistoryQuery(org.id)}
          fields={{
            labels: {
              name: "orgs.form.name",
              remark: "accounts.form.remark",
              admin: "orgs.form.admin",
            },
          }}
          pageKey="history-org"
        />
      </HistorySheet>
      <ProjectSheet
        id={project?.sid ?? null}
        tab={project?.tab ?? "overview"}
        onTab={(next) => project && onProject({ ...project, tab: next })}
        onClose={() => onProject(null)}
      />
      {editing && <EditOrgDialog org={org} onClose={() => setEditing(false)} />}
      <DeleteOrgDialog
        org={deleting ? org : null}
        onClose={() => setDeleting(false)}
        onDeleted={() => void navigate({ to: "/orgs", replace: true })}
      />
    </div>
  )
}

/** The organization's teams, and putting others in. */
function Teams({ org, canWrite }: { org: Org; canWrite: boolean }) {
  const { t, i18n } = useTranslation()
  const [detaching, setDetaching] = useState<{
    id: number
    name: string
  } | null>(null)
  const teams = useQuery(orgTeamsQuery("platform", org.id))
  const remove = useMutation({
    mutationFn: (team: number) => removeOrgTeam(org.id, team),
    onSuccess: () => {
      setDetaching(null)
      toast.success(t("orgs.teamRemoved"))
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  if (teams.error)
    return <QueryError error={teams.error} retry={teams.refetch} />
  if (!teams.data) return <Skeleton className="h-32 w-full" />
  return (
    <div className="flex flex-col gap-3">
      <p className="text-sm text-muted-foreground">{t("orgs.teamsHint")}</p>
      {teams.data.length === 0 ? (
        <p className="rounded-md border px-3 py-6 text-center text-sm text-muted-foreground">
          {t("orgs.noTeams")}
        </p>
      ) : (
        <div className="rounded-md border bg-card">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>{t("orgs.col.team")}</TableHead>
                <TableHead className={showFrom("md")}>
                  {t("orgs.col.owners")}
                </TableHead>
                <TableHead className="text-right">
                  {t("orgs.col.members")}
                </TableHead>
                <TableHead className={`text-right ${showFrom("sm")}`}>
                  {t("accounts.col.spent")}
                </TableHead>
                <TableHead className={showFrom("lg")}>
                  {t("orgs.col.created")}
                </TableHead>
                {canWrite && <TableHead className="w-0" />}
              </TableRow>
            </TableHeader>
            <TableBody>
              {teams.data.map((x) => (
                <TableRow key={x.id}>
                  <TableCell className="font-medium">
                    <Link
                      to="/users/$id"
                      params={{ id: x.sid }}
                      className="hover:underline"
                    >
                      {x.name}
                    </Link>
                  </TableCell>
                  <TableCell
                    className={`font-mono text-sm text-muted-foreground ${showFrom("md")}`}
                  >
                    {x.owners.join(", ") || "—"}
                  </TableCell>
                  <TableCell className="text-right tabular-nums">
                    {x.member_limit === null
                      ? x.members
                      : `${x.members} / ${x.member_limit}`}
                  </TableCell>
                  <TableCell
                    className={`text-right tabular-nums ${showFrom("sm")}`}
                  >
                    {usd(x.spent, i18n.language)}
                  </TableCell>
                  <TableCell
                    className={`text-sm text-muted-foreground ${showFrom("lg")}`}
                  >
                    {relativeTime(x.created_at * 1000, i18n.language)}
                  </TableCell>
                  {canWrite && (
                    <TableCell>
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        aria-label={t("orgs.removeTeam", { name: x.name })}
                        title={t("orgs.removeTeam", { name: x.name })}
                        disabled={remove.isPending}
                        onClick={() => setDetaching(x)}
                      >
                        <X />
                      </Button>
                    </TableCell>
                  )}
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      )}
      <AlertDialog
        open={detaching !== null}
        onOpenChange={(open) =>
          !open && !remove.isPending && setDetaching(null)
        }
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              {t("orgs.removeTeam", { name: detaching?.name ?? "" })}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {t("orgs.removeTeamImpact")}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={remove.isPending}>
              {t("common.cancel")}
            </AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              disabled={remove.isPending}
              onClick={(event) => {
                event.preventDefault()
                if (detaching) remove.mutate(detaching.id)
              }}
            >
              {remove.isPending && <Spinner data-icon="inline-start" />}
              {t("orgs.removeTeamAction")}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  )
}

/** Who runs the organization: added ones, and the owners of the team
 * that opened it, who run it while that team is in it. */
function Admins({ org, canWrite }: { org: Org; canWrite: boolean }) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const admins = useQuery(orgAdminsQuery("platform", org.id))
  const [adding, setAdding] = useState(false)
  const [removing, setRemoving] = useState<OrgAdmin | null>(null)
  const remove = useMutation({
    mutationFn: (login: number) => removeOrgAdmin(org.id, login),
    onSuccess: () => {
      setRemoving(null)
      toast.success(t("orgs.adminRemoved"))
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  if (admins.error)
    return <QueryError error={admins.error} retry={admins.refetch} />
  if (!admins.data) return <Skeleton className="h-32 w-full" />
  const add = canWrite && (
    <Button variant="outline" onClick={() => setAdding(true)}>
      <Plus data-icon="inline-start" />
      {t("orgs.addAdmin")}
    </Button>
  )
  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="text-sm text-muted-foreground">{t("orgs.adminsHint")}</p>
        {admins.data.length > 0 && add}
      </div>
      {admins.data.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <ShieldCheck />
            </EmptyMedia>
            <EmptyTitle>{t("orgs.noAdmins")}</EmptyTitle>
          </EmptyHeader>
          {add && <EmptyContent>{add}</EmptyContent>}
        </Empty>
      ) : (
        <div className="rounded-md border bg-card">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>{t("orgs.col.admin")}</TableHead>
                <TableHead>{t("orgs.col.adminSource")}</TableHead>
                <TableHead className={showFrom("sm")}>
                  {t("orgs.col.adminSince")}
                </TableHead>
                {canWrite && (
                  <TableHead className="w-0">
                    <span className="sr-only">{t("upstreams.actions")}</span>
                  </TableHead>
                )}
              </TableRow>
            </TableHeader>
            <TableBody>
              {admins.data.map((a) => (
                <TableRow key={a.id}>
                  <TableCell>
                    <div className="flex min-w-0 flex-col">
                      {a.display_name ? (
                        <span className="truncate font-medium">
                          {a.display_name}
                        </span>
                      ) : (
                        <span className="text-muted-foreground">
                          {t("orgs.noDisplayName")}
                        </span>
                      )}
                      <span className="truncate font-mono text-xs text-muted-foreground">
                        {a.username}
                      </span>
                    </div>
                  </TableCell>
                  <TableCell>
                    {a.inherited ? (
                      <Tooltip>
                        <TooltipTrigger asChild>
                          <Badge
                            variant="outline"
                            className="font-normal text-muted-foreground"
                          >
                            {t("orgs.adminInherited")}
                          </Badge>
                        </TooltipTrigger>
                        <TooltipContent className="max-w-xs">
                          {t("orgs.inheritedAdmin")}
                        </TooltipContent>
                      </Tooltip>
                    ) : (
                      <Badge variant="outline" className="font-normal">
                        {t("orgs.adminAdded")}
                      </Badge>
                    )}
                  </TableCell>
                  <TableCell
                    className={cn(
                      "text-sm text-muted-foreground tabular-nums",
                      showFrom("sm")
                    )}
                  >
                    {a.inherited ? "—" : relativeTime(a.since * 1000, lang)}
                  </TableCell>
                  {canWrite && (
                    <TableCell>
                      {!a.inherited && (
                        <Button
                          variant="ghost"
                          size="icon-sm"
                          aria-label={t("orgs.removeAdmin", {
                            name: a.username,
                          })}
                          title={t("orgs.removeAdmin", { name: a.username })}
                          disabled={remove.isPending}
                          onClick={() => setRemoving(a)}
                        >
                          <X />
                        </Button>
                      )}
                    </TableCell>
                  )}
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      )}
      <AlertDialog
        open={removing !== null}
        onOpenChange={(open) => !open && !remove.isPending && setRemoving(null)}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              {t("orgs.removeAdmin", { name: removing?.username ?? "" })}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {t("orgs.removeAdminImpact")}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={remove.isPending}>
              {t("common.cancel")}
            </AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              disabled={remove.isPending}
              onClick={(event) => {
                event.preventDefault()
                if (removing) remove.mutate(removing.id)
              }}
            >
              {remove.isPending && <Spinner data-icon="inline-start" />}
              {t("orgs.removeAdminAction")}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
      {adding && <AddAdminDialog org={org} onClose={() => setAdding(false)} />}
    </div>
  )
}

function AddAdminDialog({ org, onClose }: { org: Org; onClose: () => void }) {
  const { t } = useTranslation()
  const [admin, setAdmin] = useState<LoginPick>(emptyPick)
  const [check, setCheck] = useState<LoginCheck | undefined>()
  const onCheck = useCallback((c: LoginCheck | undefined) => setCheck(c), [])
  const [tried, setTried] = useState(false)
  const save = useMutation({
    mutationFn: () => addOrgAdmin(org.id, { admin: toOwner(admin) }),
    onSuccess: (a) => {
      toast.success(t("orgs.adminAddedToast", { name: a.username }))
      onClose()
    },
  })
  const submit = (e: React.FormEvent) => {
    e.preventDefault()
    setTried(true)
    if (pickProblem(admin, check)) return
    save.mutate()
  }
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="sm:max-w-md">
        <form noValidate className="flex flex-col gap-5" onSubmit={submit}>
          <DialogHeader>
            <DialogTitle>
              {t("orgs.addAdminTitle", { name: org.name })}
            </DialogTitle>
            <DialogDescription>{t("orgs.adminsHint")}</DialogDescription>
          </DialogHeader>
          <FieldGroup>
            <LoginPicker
              value={admin}
              onChange={setAdmin}
              onCheck={onCheck}
              label={t("orgs.form.admin")}
              showErrors={tried}
            />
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
              {t("orgs.addAdmin")}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

export function EditOrgDialog({
  org,
  onClose,
}: {
  org: Org
  onClose: () => void
}) {
  const { t } = useTranslation()
  const [name, setName] = useState(org.name)
  const [remark, setRemark] = useState(org.remark ?? "")
  const save = useMutation({
    mutationFn: () =>
      updateOrg(org.id, { name: name.trim(), remark: remark.trim() || null }),
    onSuccess: () => {
      toast.success(t("orgs.saved", { name: name.trim() }))
      onClose()
    },
  })
  const bad = useMemo(() => name.trim() === "", [name])
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="sm:max-w-md">
        <form
          noValidate
          className="flex flex-col gap-5"
          onSubmit={(e) => {
            e.preventDefault()
            if (!bad) save.mutate()
          }}
        >
          <DialogHeader>
            <DialogTitle>{t("orgs.editTitle", { name: org.name })}</DialogTitle>
          </DialogHeader>
          <FieldGroup>
            <Field data-invalid={bad}>
              <FieldLabel htmlFor="org-edit-name">
                {t("orgs.form.name")}
              </FieldLabel>
              <Input
                id="org-edit-name"
                value={name}
                aria-invalid={bad}
                onChange={(e) => setName(e.target.value)}
              />
            </Field>
            <Field>
              <FieldLabel htmlFor="org-edit-remark">
                {t("accounts.form.remark")}
              </FieldLabel>
              <Textarea
                id="org-edit-remark"
                rows={2}
                value={remark}
                onChange={(e) => setRemark(e.target.value)}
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
            <Button type="submit" disabled={bad || save.isPending}>
              {save.isPending && <Spinner data-icon="inline-start" />}
              {t("common.save")}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

export function DeleteOrgDialog({
  org,
  onClose,
  onDeleted,
}: {
  org: Org | null
  onClose: () => void
  onDeleted: () => void
}) {
  const { t } = useTranslation()
  const del = useMutation({
    mutationFn: (id: number) => deleteOrg(id),
    onSuccess: () => {
      toast.success(t("orgs.deleted", { name: org?.name ?? "" }))
      onClose()
      onDeleted()
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  return (
    <AlertDialog open={org !== null} onOpenChange={(o) => !o && onClose()}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>
            {t("orgs.deleteTitle", { name: org?.name ?? "" })}
          </AlertDialogTitle>
          <AlertDialogDescription>
            {t("orgs.deleteDescription", { count: org?.teams ?? 0 })}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            disabled={del.isPending}
            onClick={(e) => {
              e.preventDefault()
              if (org) del.mutate(org.id)
            }}
          >
            {t("common.delete")}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}
