/**
 * The organization detail tab and `/portal/projects`: projects as cards. A
 * project is a budget, models and limits in an organization, given to
 * some of its teams. In the portal an
 * organization's admins see and make theirs,
 * and team members see their teams'.
 */

import { useMemo, useState } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { FolderKanban, KeyRound, Plus, Search, UsersRound } from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { orgsQuery } from "@/api/orgs"
import {
  createProject,
  createTeamProject,
  type ProjectSide,
  projectsQuery,
} from "@/api/projects"
import type { Org, Project } from "@/api/types"
import { useCanWrite } from "@/app/can"
import { PageHeader } from "@/components/page-header"
import { QueryError } from "@/components/query-error"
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
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { Textarea } from "@/components/ui/textarea"
import { errorText } from "@/i18n/errors"
import { usd } from "@/lib/format"
import { micro } from "@/lib/money"
import { cn } from "@/lib/utils"

/**
 * The portal's projects (`/portal/projects`), or one organization's in
 * its page's tab, where `onOpen` opens one in a drawer.
 */
export function ProjectsPage({
  org,
  onOpen,
}: {
  org?: Org
  /** Opens the project with this short id; the portal goes to its page. */
  onOpen?: (sid: string) => void
}) {
  const { t } = useTranslation()
  const side = org ? "platform" : "portal"
  const projects = useQuery(projectsQuery(side))
  const platformWrite = useCanWrite("accounts")
  const orgs = useQuery({
    ...orgsQuery("portal"),
    enabled: !org,
  })
  const canCreate = org ? platformWrite : (orgs.data?.length ?? 0) > 0
  const navigate = useNavigate()
  const [q, setQ] = useState("")
  const [creating, setCreating] = useState(false)
  const all = useMemo(
    () => projects.data?.filter((p) => !org || p.org_id === org.id) ?? [],
    [projects.data, org]
  )
  const shown = useMemo(() => {
    const f = q.trim().toLowerCase()
    return f
      ? all.filter(
          (p) =>
            p.name.toLowerCase().includes(f) ||
            (!org && p.org_name.toLowerCase().includes(f)) ||
            (p.description?.toLowerCase().includes(f) ?? false)
        )
      : all
  }, [all, org, q])
  const open = (sid: string) =>
    onOpen
      ? onOpen(sid)
      : void navigate({ to: "/portal/projects/$id", params: { id: sid } })
  const create = canCreate && (
    <Button onClick={() => setCreating(true)}>
      <Plus data-icon="inline-start" />
      {t("projects.create")}
    </Button>
  )
  return (
    <div className={cn("flex flex-col", org ? "gap-3" : "gap-6")}>
      {!org && (
        <PageHeader
          title={t("nav.projects")}
          description={t("projects.descriptionPortal")}
          actions={all.length > 0 && create}
        />
      )}
      {projects.error ? (
        <QueryError error={projects.error} retry={projects.refetch} />
      ) : !projects.data ? (
        <div className="grid grid-cols-[repeat(auto-fill,minmax(min(100%,22rem),1fr))] gap-4">
          {[0, 1, 2].map((i) => (
            <Skeleton key={i} className="h-40" />
          ))}
        </div>
      ) : all.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <FolderKanban />
            </EmptyMedia>
            <EmptyTitle>{t("projects.emptyTitle")}</EmptyTitle>
            {(!org || canCreate) && (
              <EmptyDescription>
                {t(
                  canCreate
                    ? "projects.emptyDescription"
                    : "projects.emptyDescriptionMember"
                )}
              </EmptyDescription>
            )}
          </EmptyHeader>
          <EmptyContent>{create}</EmptyContent>
        </Empty>
      ) : (
        <div className="flex flex-col gap-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="relative w-full sm:w-64">
              <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
              <Input
                className="h-8 pl-8"
                placeholder={t(
                  org ? "projects.searchInOrg" : "projects.search"
                )}
                aria-label={t("common.search")}
                value={q}
                onChange={(e) => setQ(e.target.value)}
              />
            </div>
            {org && create}
          </div>
          {shown.length === 0 ? (
            <div className="flex h-24 items-center justify-center rounded-md border bg-card text-sm text-muted-foreground">
              {t("projects.noMatch")}
            </div>
          ) : (
            <div className="grid grid-cols-[repeat(auto-fill,minmax(min(100%,22rem),1fr))] gap-4">
              {shown.map((p) => (
                <ProjectCard
                  key={p.id}
                  project={p}
                  showOrg={!org}
                  onOpen={() => open(p.sid)}
                />
              ))}
            </div>
          )}
        </div>
      )}
      {creating && (
        <CreateProjectDialog
          side={side}
          fixedOrg={org}
          orgs={orgs.data ?? []}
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

/** How much of a budget is used: the total's, else the period's. */
export function budgetOf(p: Project): {
  spent: number
  limit: number
  period: string | null
} | null {
  if (p.quota !== null && p.spent !== null)
    return { spent: p.spent, limit: p.quota, period: null }
  if (p.period_quota !== null && p.period_spent !== null)
    return { spent: p.period_spent, limit: p.period_quota, period: p.period }
  return null
}

/** A card: name, organization, description, budget use, teams, keys. */
function ProjectCard({
  project: p,
  showOrg,
  onOpen,
}: {
  project: Project
  showOrg: boolean
  onOpen: () => void
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const budget = budgetOf(p)
  const used = budget
    ? budget.limit === 0
      ? 1
      : budget.spent / budget.limit
    : 0
  return (
    <div
      role="link"
      tabIndex={0}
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
      className="flex min-h-40 cursor-pointer flex-col gap-3 rounded-lg border bg-card p-4 transition-colors outline-none hover:border-foreground/20 hover:bg-muted/30 focus-visible:ring-2 focus-visible:ring-ring/50"
    >
      <div className="flex items-start gap-3">
        <span className="flex size-8 shrink-0 items-center justify-center rounded-md border bg-background">
          <FolderKanban className="size-4 text-muted-foreground" />
        </span>
        <div className="flex min-w-0 flex-1 flex-col">
          <span className="flex items-center gap-1.5">
            <span className="truncate font-medium">{p.name}</span>
            {!p.enabled && (
              <Badge variant="outline" className="text-muted-foreground">
                {t("projects.disabled")}
              </Badge>
            )}
          </span>
          {showOrg && (
            <span className="truncate text-xs text-muted-foreground">
              {p.org_name}
            </span>
          )}
        </div>
      </div>
      <p className="line-clamp-2 text-xs text-muted-foreground">
        {p.description ?? t("projects.noDescription")}
      </p>
      <div className="mt-auto flex flex-col gap-1.5">
        {p.spent !== null && (
          <div className="flex items-baseline justify-between gap-2 text-xs">
            <span className="text-muted-foreground">
              {budget
                ? t(
                    budget.period
                      ? `projects.budgetPeriod.${budget.period as "day" | "week" | "month"}`
                      : "projects.budgetTotal"
                  )
                : t("projects.noBudget")}
            </span>
            <span className="tabular-nums">
              {budget
                ? `${usd(budget.spent, lang)} / ${usd(budget.limit, lang)}`
                : usd(p.spent, lang)}
            </span>
          </div>
        )}
        {budget && (
          <div className="h-1.5 overflow-hidden rounded-full bg-muted">
            <div
              className={cn(
                "h-full rounded-full",
                used >= 1
                  ? "bg-destructive"
                  : used > 0.8
                    ? "bg-warning"
                    : "bg-primary"
              )}
              style={{ width: `${Math.min(100, used * 100)}%` }}
            />
          </div>
        )}
        <div className="flex items-center gap-3 pt-1 text-xs text-muted-foreground tabular-nums">
          <span className="inline-flex items-center gap-1">
            <UsersRound className="size-3.5" />
            {t("projects.teamCount", { count: p.teams.length })}
          </span>
          {p.api_keys !== null && (
            <span className="inline-flex items-center gap-1">
              <KeyRound className="size-3.5" />
              {t("projects.keyCount", { count: p.api_keys })}
            </span>
          )}
          {p.models.length > 0 && (
            <span>{t("projects.modelCount", { count: p.models.length })}</span>
          )}
        </div>
      </div>
    </div>
  )
}

/** A new project: its organization, name, description and budget. */
export function CreateProjectDialog({
  side,
  fixedOrg,
  orgs = [],
  team,
  onClose,
  onCreated,
}: {
  side: ProjectSide
  fixedOrg?: Org
  orgs?: { id: number; name: string }[]
  team?: { id: number; name: string; opensOrg: boolean }
  onClose: () => void
  /** The new project's short id. */
  onCreated: (sid: string) => void
}) {
  const { t } = useTranslation()
  const [pickedOrg, setOrg] = useState(
    orgs.length === 1 ? String(orgs[0].id) : ""
  )
  const org = fixedOrg ? String(fixedOrg.id) : pickedOrg
  const [orgName, setOrgName] = useState(team?.name ?? "")
  const [name, setName] = useState("")
  const [description, setDescription] = useState("")
  const [budget, setBudget] = useState("")
  const [tried, setTried] = useState(false)
  const nameBad = name.trim() === ""
  const orgBad = team ? team.opensOrg && orgName.trim() === "" : org === ""
  const budgetBad = budget !== "" && !/^\d+(\.\d{1,6})?$/.test(budget.trim())
  const save = useMutation({
    mutationFn: () => {
      const body = {
        name: name.trim(),
        description: description.trim() || null,
        quota: budget.trim() === "" ? null : micro(budget.trim()),
      }
      return team
        ? createTeamProject(team.id, {
            ...body,
            org_name: team.opensOrg ? orgName.trim() : undefined,
          })
        : createProject(side, { ...body, org_id: Number(org) })
    },
    onSuccess: (p) => {
      toast.success(t("projects.created", { name: p.name }))
      onCreated(p.sid)
    },
  })
  const submit = (e: React.FormEvent) => {
    e.preventDefault()
    setTried(true)
    if (orgBad || nameBad || budgetBad) return
    save.mutate()
  }
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="sm:max-w-lg">
        <form noValidate className="flex flex-col gap-5" onSubmit={submit}>
          <DialogHeader>
            <DialogTitle>{t("projects.create")}</DialogTitle>
            <DialogDescription>
              {team
                ? t(
                    team.opensOrg
                      ? "projects.openForTeamHint"
                      : "projects.createForTeamHint",
                    { name: team.name }
                  )
                : t("projects.createHint")}
            </DialogDescription>
          </DialogHeader>
          <FieldGroup>
            {team?.opensOrg && (
              <Field data-invalid={tried && orgBad}>
                <FieldLabel htmlFor="pj-org-name">
                  {t("projects.form.org")}
                </FieldLabel>
                <Input
                  id="pj-org-name"
                  value={orgName}
                  onChange={(e) => setOrgName(e.target.value)}
                  aria-invalid={tried && orgBad}
                />
                {tried && orgBad && (
                  <FieldError>{t("projects.form.orgRequired")}</FieldError>
                )}
              </Field>
            )}
            {!team && !fixedOrg && (
              <Field data-invalid={tried && orgBad}>
                <FieldLabel htmlFor="pj-org">
                  {t("projects.form.org")}
                </FieldLabel>
                <Select value={org} onValueChange={setOrg}>
                  <SelectTrigger id="pj-org" className="w-full">
                    <SelectValue placeholder={t("projects.form.pickOrg")} />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectGroup>
                      {orgs.map((o) => (
                        <SelectItem key={o.id} value={String(o.id)}>
                          {o.name}
                        </SelectItem>
                      ))}
                    </SelectGroup>
                  </SelectContent>
                </Select>
                {tried && org === "" && (
                  <FieldError>{t("projects.form.orgRequired")}</FieldError>
                )}
              </Field>
            )}
            <Field data-invalid={tried && nameBad}>
              <FieldLabel htmlFor="pj-name">
                {t("projects.form.name")}
              </FieldLabel>
              <Input
                id="pj-name"
                autoComplete="off"
                value={name}
                aria-invalid={tried && nameBad}
                onChange={(e) => setName(e.target.value)}
              />
              {tried && nameBad ? (
                <FieldError>{t("projects.form.nameRequired")}</FieldError>
              ) : (
                <FieldDescription>
                  {t("projects.form.nameHint")}
                </FieldDescription>
              )}
            </Field>
            <Field>
              <FieldLabel htmlFor="pj-desc">
                {t("projects.form.description")}
              </FieldLabel>
              <Textarea
                id="pj-desc"
                rows={2}
                value={description}
                onChange={(e) => setDescription(e.target.value)}
              />
            </Field>
            <Field data-invalid={tried && budgetBad} className="sm:max-w-56">
              <FieldLabel htmlFor="pj-budget">
                {t("projects.form.budget")}
              </FieldLabel>
              <Input
                id="pj-budget"
                inputMode="decimal"
                className="tabular-nums"
                value={budget}
                aria-invalid={tried && budgetBad}
                onChange={(e) => setBudget(e.target.value)}
              />
              {tried && budgetBad ? (
                <FieldError>{t("accounts.form.amountInvalid")}</FieldError>
              ) : (
                <FieldDescription>
                  {t("projects.form.budgetHint")}
                </FieldDescription>
              )}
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
              {t("projects.create")}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
