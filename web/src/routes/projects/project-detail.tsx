/**
 * One project: in a drawer over its organization's page in the console
 * (`/orgs/$id?tab=projects&project=prj_…`), its own page in the portal
 * (`/portal/projects/$id`). Its
 * budget and spend (per model too), the teams it is given to, the models
 * and limits its API keys have, its API keys, and (in the console) its
 * history. Those who manage it change it here.
 */

import { useState } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import {
  FolderKanban,
  MoreHorizontal,
  Pause,
  Play,
  Plus,
  Trash2,
  X,
} from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { orgTeamsQuery } from "@/api/orgs"
import {
  deleteProject,
  projectApiKeysQuery,
  projectHistoryQuery,
  projectQuery,
  projectsQuery,
  type ProjectSide,
  projectUsageQuery,
  setProjectTeam,
  updateProject,
} from "@/api/projects"
import type { ModelLimitView, Project, TagView } from "@/api/types"
import { useCrumbs } from "@/app/crumbs"
import { PagedAuditHistory } from "@/components/audit-timeline"
import {
  DetailHeader,
  DetailSkeleton,
  EditPageButton,
  HistoryCard,
  InfoCard,
  Row,
  type Period,
  StatStrip,
  UsageSection,
} from "@/components/detail-page"
import { QueryError } from "@/components/query-error"
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { PeriodCell } from "@/components/period-cell"
import { SpendBar } from "@/components/spend-bar"
import { TagEditor, TagList } from "@/components/tag-editor"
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
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import {
  Field,
  FieldDescription,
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
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import {
  Sheet,
  SheetClose,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
} from "@/components/ui/sheet"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { Textarea } from "@/components/ui/textarea"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { errorText } from "@/i18n/errors"
import { dateTime, relativeTime, usd } from "@/lib/format"
import { dollars, micro } from "@/lib/money"
import { PERIODS as QUOTA_PERIODS } from "@/lib/quota-form"
import { cn } from "@/lib/utils"
import { budgetOf } from "./projects-page"

export type ProjectTab =
  "overview" | "teams" | "models" | "api-keys" | "history"

export function ProjectDetailPage({
  side,
  id,
  tab,
  onTab,
  onDeleted,
  inSheet = false,
}: {
  side: ProjectSide
  /** The project's short id, from the address. */
  id: string
  tab: ProjectTab
  onTab: (t: ProjectTab) => void
  /** Where to go once it is deleted. */
  onDeleted: () => void
  /** Shown in a drawer: no breadcrumbs, a compact header. */
  inSheet?: boolean
}) {
  const { t } = useTranslation()
  // The address names the project by its short id; the API, by its id.
  const projects = useQuery(projectsQuery(side))
  const found = projects.data?.find((p) => p.sid === id)
  const project = useQuery({
    ...projectQuery(side, found?.id ?? 0),
    enabled: found !== undefined,
  })
  if (projects.error)
    return <QueryError error={projects.error} retry={projects.refetch} />
  if (project.error)
    return <QueryError error={project.error} retry={project.refetch} />
  if (projects.data && !found)
    return (
      <Empty>
        <EmptyHeader>
          <EmptyTitle>{t("notFound.title")}</EmptyTitle>
          <EmptyDescription>{t("projects.noMatch")}</EmptyDescription>
        </EmptyHeader>
      </Empty>
    )
  if (!project.data) return <DetailSkeleton />
  return (
    <Detail
      side={side}
      p={project.data}
      now={project.dataUpdatedAt}
      tab={tab}
      onTab={onTab}
      onDeleted={onDeleted}
      inSheet={inSheet}
    />
  )
}

/**
 * A project in a drawer over its organization's page, so the list stays
 * a step away. `id` is its short id; `null` closes it.
 */
export function ProjectSheet({
  id,
  tab,
  onTab,
  onClose,
}: {
  id: string | null
  tab: ProjectTab
  onTab: (t: ProjectTab) => void
  onClose: () => void
}) {
  const { t } = useTranslation()
  return (
    <Sheet open={id !== null} onOpenChange={(o) => !o && onClose()}>
      <SheetContent
        showCloseButton={false}
        className="gap-0 data-[side=right]:sm:max-w-4xl"
      >
        {/* The project's own header names it; this one is for readers. */}
        <SheetHeader className="sr-only">
          <SheetTitle>{t("nav.projects")}</SheetTitle>
          <SheetDescription>{t("projects.sheetHint")}</SheetDescription>
        </SheetHeader>
        <div className="@container/main min-h-0 flex-1 [scrollbar-width:thin] overflow-y-auto p-5">
          {id !== null && (
            <ProjectDetailPage
              key={id}
              side="platform"
              id={id}
              tab={tab}
              onTab={onTab}
              onDeleted={onClose}
              inSheet
            />
          )}
        </div>
      </SheetContent>
    </Sheet>
  )
}

/** Names the project in the breadcrumbs, on its own page only. */
function Crumbs({ name }: { name: string }) {
  useCrumbs({ label: name })
  return null
}

function Detail({
  side,
  p,
  now,
  tab,
  onTab,
  onDeleted,
  inSheet,
}: {
  side: ProjectSide
  p: Project
  /** When it was fetched, for "resets in …". */
  now: number
  tab: ProjectTab
  onTab: (t: ProjectTab) => void
  onDeleted: () => void
  inSheet: boolean
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const [deleting, setDeleting] = useState(false)
  const [editing, setEditing] = useState(false)
  const [hours, setHours] = useState<Period>(30 * 24)
  const usage = useQuery({
    ...projectUsageQuery(side, p.id, hours),
    enabled: p.can_manage,
  })
  const toggle = useMutation({
    mutationFn: (enabled: boolean) => updateProject(side, p.id, { enabled }),
    onSuccess: (x) =>
      toast.success(
        t(x.enabled ? "projects.enabledNow" : "projects.disabledNow", {
          name: x.name,
        })
      ),
    onError: (e) => toast.error(errorText(t, e)),
  })
  const budget = budgetOf(p)
  const edit = p.can_manage ? () => setEditing(true) : undefined
  return (
    <div
      className={cn(
        "flex w-full flex-col gap-6",
        !inSheet && "mx-auto max-w-6xl"
      )}
    >
      {!inSheet && <Crumbs name={p.name} />}
      <DetailHeader
        icon={
          <span className="flex size-8 items-center justify-center rounded-md border bg-card">
            <FolderKanban className="size-4 text-muted-foreground" />
          </span>
        }
        title={p.name}
        badges={
          <>
            <Badge
              variant="outline"
              className="font-normal text-muted-foreground"
            >
              {p.org_name}
            </Badge>
            {!p.enabled && (
              <Badge variant="outline" className="text-muted-foreground">
                {t("projects.disabled")}
              </Badge>
            )}
          </>
        }
        subtitle={p.description ?? t("projects.noDescription")}
        actions={
          (p.can_manage || inSheet) && (
            <>
              {p.can_manage && (
                <>
                  <EditPageButton onEdit={() => setEditing(true)} />
                  <DropdownMenu>
                    <DropdownMenuTrigger asChild>
                      <Button
                        variant="outline"
                        size="icon"
                        aria-label={t("projects.more")}
                      >
                        <MoreHorizontal />
                      </Button>
                    </DropdownMenuTrigger>
                    <DropdownMenuContent align="end">
                      <DropdownMenuGroup>
                        <DropdownMenuItem
                          disabled={toggle.isPending}
                          onSelect={() => toggle.mutate(!p.enabled)}
                        >
                          {p.enabled ? <Pause /> : <Play />}
                          {t(
                            p.enabled ? "projects.disable" : "projects.enable"
                          )}
                        </DropdownMenuItem>
                      </DropdownMenuGroup>
                      <DropdownMenuSeparator />
                      <DropdownMenuGroup>
                        <DropdownMenuItem
                          variant="destructive"
                          onSelect={() => setDeleting(true)}
                        >
                          <Trash2 />
                          {t("common.delete")}
                        </DropdownMenuItem>
                      </DropdownMenuGroup>
                    </DropdownMenuContent>
                  </DropdownMenu>
                </>
              )}
              {/* The drawer's close, in line with the page's buttons. */}
              {inSheet && (
                <SheetClose asChild>
                  <Button
                    variant="ghost"
                    size="icon"
                    aria-label={t("common.close")}
                  >
                    <X />
                  </Button>
                </SheetClose>
              )}
            </>
          )
        }
      />
      {p.spent !== null && p.api_keys !== null && (
        <StatStrip
          stats={[
            {
              label: t("projects.stat.spent"),
              value: usd(p.spent, lang),
            },
            {
              label: t("projects.stat.budget"),
              value: budget ? (
                <span className="flex items-baseline gap-2">
                  {usd(budget.limit, lang)}
                  <span
                    className={cn(
                      "text-xs font-normal",
                      budget.spent >= budget.limit
                        ? "text-destructive"
                        : "text-muted-foreground"
                    )}
                  >
                    {t("projects.used", {
                      rate:
                        budget.limit === 0
                          ? "100%"
                          : `${Math.round((budget.spent / budget.limit) * 100)}%`,
                    })}
                  </span>
                </span>
              ) : (
                t("projects.noBudget")
              ),
            },
            {
              label: t("projects.stat.teams"),
              value: p.teams.length,
            },
            {
              label: t("projects.stat.keys"),
              value: p.api_keys,
            },
          ]}
        />
      )}
      <Tabs value={tab} onValueChange={(v) => onTab(v as ProjectTab)}>
        <TabsList variant="line">
          <TabsTrigger value="overview">
            {t("projects.tab.overview")}
          </TabsTrigger>
          <TabsTrigger value="teams">{t("projects.tab.teams")}</TabsTrigger>
          <TabsTrigger value="models">{t("projects.tab.models")}</TabsTrigger>
          <TabsTrigger value="api-keys">
            {t("projects.tab.apiKeys")}
          </TabsTrigger>
          {side === "platform" && (
            <TabsTrigger value="history">
              {t("projects.tab.history")}
            </TabsTrigger>
          )}
        </TabsList>
        <TabsContent value="overview" className="flex flex-col gap-6 pt-4">
          <div className="grid gap-4 @3xl/main:grid-cols-2">
            <BudgetCard p={p} now={now} onEdit={edit} />
            <LimitsCard p={p} onEdit={edit} />
          </div>
          {p.can_manage && (
            <UsageSection
              report={usage}
              hours={hours}
              onHours={setHours}
              periodInCard
            />
          )}
        </TabsContent>
        <TabsContent value="teams" className="pt-4">
          <Teams side={side} p={p} />
        </TabsContent>
        <TabsContent value="models" className="pt-4">
          <Models side={side} p={p} />
        </TabsContent>
        <TabsContent value="api-keys" className="pt-4">
          <ApiKeys side={side} p={p} />
        </TabsContent>
        {side === "platform" && (
          <TabsContent value="history" className="pt-4">
            <HistoryCard>
              <PagedAuditHistory
                query={projectHistoryQuery(p.id)}
                fields={{
                  labels: {
                    name: "projects.form.name",
                    description: "projects.form.description",
                    enabled: "projects.enabled",
                    quota: "projects.form.budget",
                    period: "accounts.form.period",
                    period_quota: "accounts.form.periodQuota",
                    rpm_limit: "accounts.form.rpmLimit",
                    tpm_limit: "accounts.form.tpmLimit",
                    models: "projects.tab.models",
                    teams: "projects.tab.teams",
                  },
                  format: (field, v) =>
                    (field === "quota" || field === "period_quota") &&
                    typeof v === "number"
                      ? `$${v / 1_000_000}`
                      : Array.isArray(v)
                        ? v.join("、") || "—"
                        : undefined,
                }}
                pageKey="history-project"
              />
            </HistoryCard>
          </TabsContent>
        )}
      </Tabs>
      {editing && (
        <EditProjectDialog
          side={side}
          p={p}
          onClose={() => setEditing(false)}
        />
      )}
      <DeleteProjectDialog
        side={side}
        p={deleting ? p : null}
        onClose={() => setDeleting(false)}
        onDeleted={onDeleted}
      />
    </div>
  )
}

/** What the project's API keys may spend together, against what they
 * have. */
function BudgetCard({
  p,
  now,
  onEdit,
}: {
  p: Project
  now: number
  onEdit?: () => void
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const spent = p.spent ?? 0
  return (
    <InfoCard
      title={t("projects.budgetTitle")}
      description={t("projects.settingsHint")}
      onEdit={onEdit}
    >
      <Row label={t("projects.budgetTotal")}>
        {p.quota === null ? (
          <span className="tabular-nums">
            {p.spent !== null && `${usd(spent, lang)} · `}
            <span className="text-muted-foreground">
              {t("detail.unlimited")}
            </span>
          </span>
        ) : (
          <div className="flex flex-col items-end gap-1.5">
            <span className="tabular-nums">
              {p.spent !== null && `${usd(spent, lang)} / `}
              {usd(p.quota, lang)}
            </span>
            {p.spent !== null && <SpendBar spent={spent} limit={p.quota} />}
          </div>
        )}
      </Row>
      <Row label={t("projects.form.periodBudget")}>
        <div className="flex justify-end">
          <PeriodCell
            account={{
              period: p.period,
              period_quota: p.period_quota,
              period_spent: p.period_spent ?? 0,
              period_ends_at: p.period_ends_at,
            }}
            now={now}
          />
        </div>
      </Row>
    </InfoCard>
  )
}

/** Per-minute limits, metadata and when it was made. */
function LimitsCard({ p, onEdit }: { p: Project; onEdit?: () => void }) {
  const { t, i18n } = useTranslation()
  const n = (v: number | null) =>
    v === null ? (
      <span className="text-muted-foreground">{t("detail.unlimited")}</span>
    ) : (
      <span className="tabular-nums">{v.toLocaleString(i18n.language)}</span>
    )
  return (
    <InfoCard title={t("projects.limitsAndInfo")} onEdit={onEdit}>
      <Row label={t("accounts.form.rpmLimit")}>{n(p.rpm_limit)}</Row>
      <Row label={t("accounts.form.tpmLimit")}>{n(p.tpm_limit)}</Row>
      <Row label={t("projects.form.metadata")}>
        {p.metadata.length === 0 ? (
          <span className="text-muted-foreground">—</span>
        ) : (
          <span className="flex justify-end">
            <TagList tags={p.metadata} />
          </span>
        )}
      </Row>
      <Row label={t("detail.createdAt")}>
        <span className="tabular-nums">{dateTime(p.created_at * 1000)}</span>
      </Row>
    </InfoCard>
  )
}

/** Name, description, metadata, budget and per-minute limits. */
function EditProjectDialog({
  side,
  p,
  onClose,
}: {
  side: ProjectSide
  p: Project
  onClose: () => void
}) {
  const { t } = useTranslation()
  const [name, setName] = useState(p.name)
  const [description, setDescription] = useState(p.description ?? "")
  const [metadata, setMetadata] = useState<TagView[]>(p.metadata)
  const [quota, setQuota] = useState(dollars(p.quota))
  const [period, setPeriod] = useState<string>(p.period ?? "none")
  const [periodQuota, setPeriodQuota] = useState(dollars(p.period_quota))
  const [rpm, setRpm] = useState(
    p.rpm_limit === null ? "" : String(p.rpm_limit)
  )
  const [tpm, setTpm] = useState(
    p.tpm_limit === null ? "" : String(p.tpm_limit)
  )
  const money = /^\d+(\.\d{1,6})?$/
  const whole = /^[1-9]\d*$/
  const bad =
    name.trim() === "" ||
    (quota !== "" && !money.test(quota.trim())) ||
    (period !== "none" && !money.test(periodQuota.trim())) ||
    (rpm !== "" && !whole.test(rpm.trim())) ||
    (tpm !== "" && !whole.test(tpm.trim()))
  const save = useMutation({
    mutationFn: () =>
      updateProject(side, p.id, {
        name: name.trim(),
        description: description.trim() || null,
        metadata: metadata.filter((m) => m.key.trim() !== ""),
        quota: quota.trim() === "" ? null : micro(quota.trim()),
        period_quota:
          period === "none"
            ? null
            : {
                period: period as "day" | "week" | "month",
                quota: micro(periodQuota.trim()),
              },
        rpm_limit: rpm.trim() === "" ? null : Number(rpm.trim()),
        tpm_limit: tpm.trim() === "" ? null : Number(tpm.trim()),
      }),
    onSuccess: (x) => {
      toast.success(t("projects.saved", { name: x.name }))
      onClose()
    },
  })
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="flex max-h-[90svh] flex-col sm:max-w-2xl">
        <DialogHeader>
          <DialogTitle>{t("projects.editTitle", { name: p.name })}</DialogTitle>
          <DialogDescription>{t("projects.settingsHint")}</DialogDescription>
        </DialogHeader>
        <form
          id="project-edit"
          noValidate
          className="-mx-1 flex min-h-0 flex-col gap-5 overflow-y-auto px-1"
          onSubmit={(e) => {
            e.preventDefault()
            if (!bad) save.mutate()
          }}
        >
          <FieldGroup>
            <div className="grid gap-4 sm:grid-cols-2">
              <Field>
                <FieldLabel htmlFor="ps-name">
                  {t("projects.form.name")}
                </FieldLabel>
                <Input
                  id="ps-name"
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                />
              </Field>
              <Field>
                <FieldLabel htmlFor="ps-quota">
                  {t("projects.form.budget")}
                </FieldLabel>
                <Input
                  id="ps-quota"
                  inputMode="decimal"
                  className="tabular-nums"
                  value={quota}
                  onChange={(e) => setQuota(e.target.value)}
                />
                <FieldDescription>
                  {t("projects.form.budgetHint")}
                </FieldDescription>
              </Field>
            </div>
            <Field>
              <FieldLabel htmlFor="ps-desc">
                {t("projects.form.description")}
              </FieldLabel>
              <Textarea
                id="ps-desc"
                rows={2}
                value={description}
                onChange={(e) => setDescription(e.target.value)}
              />
            </Field>
            <Field>
              <FieldLabel>{t("projects.form.periodBudget")}</FieldLabel>
              <ToggleGroup
                type="single"
                variant="outline"
                size="sm"
                spacing={1.5}
                className="justify-start"
                value={period}
                onValueChange={(v) => v && setPeriod(v)}
              >
                <ToggleGroupItem value="none">
                  {t("accounts.form.periodNone")}
                </ToggleGroupItem>
                {QUOTA_PERIODS.map((x) => (
                  <ToggleGroupItem key={x} value={x}>
                    {t(`accounts.periodName.${x}`)}
                  </ToggleGroupItem>
                ))}
              </ToggleGroup>
              {period !== "none" && (
                <Input
                  inputMode="decimal"
                  className="tabular-nums sm:max-w-56"
                  aria-label={t("accounts.form.periodQuota")}
                  value={periodQuota}
                  onChange={(e) => setPeriodQuota(e.target.value)}
                />
              )}
            </Field>
            <div className="grid gap-4 sm:grid-cols-2">
              <Field>
                <FieldLabel htmlFor="ps-rpm">
                  {t("accounts.form.rpmLimit")}
                </FieldLabel>
                <Input
                  id="ps-rpm"
                  inputMode="numeric"
                  value={rpm}
                  onChange={(e) => setRpm(e.target.value)}
                />
              </Field>
              <Field>
                <FieldLabel htmlFor="ps-tpm">
                  {t("accounts.form.tpmLimit")}
                </FieldLabel>
                <Input
                  id="ps-tpm"
                  inputMode="numeric"
                  value={tpm}
                  onChange={(e) => setTpm(e.target.value)}
                />
              </Field>
            </div>
            <Field>
              <FieldLabel>{t("projects.form.metadata")}</FieldLabel>
              <TagEditor value={metadata} onChange={setMetadata} />
              <FieldDescription>
                {t("projects.form.metadataHint")}
              </FieldDescription>
            </Field>
          </FieldGroup>
          {save.error && (
            <p role="alert" className="text-sm text-destructive">
              {errorText(t, save.error)}
            </p>
          )}
        </form>
        <DialogFooter>
          <Button type="button" variant="outline" onClick={onClose}>
            {t("common.cancel")}
          </Button>
          <Button
            type="submit"
            form="project-edit"
            disabled={bad || save.isPending}
          >
            {save.isPending && <Spinner data-icon="inline-start" />}
            {t("common.save")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

/** The teams the project is given to, and giving it to others in its
 * organization. */
function Teams({ side, p }: { side: ProjectSide; p: Project }) {
  const { t } = useTranslation()
  const orgTeams = useQuery({
    ...orgTeamsQuery(side === "platform" ? "platform" : "portal", p.org_id),
    enabled: p.can_manage,
  })
  const [picked, setPicked] = useState("")
  const set = useMutation({
    mutationFn: ({ team, on }: { team: number; on: boolean }) =>
      setProjectTeam(side, p.id, team, on),
    onSuccess: () => setPicked(""),
    onError: (e) => toast.error(errorText(t, e)),
  })
  const given = new Set(p.teams.map((x) => x.id))
  const others = (orgTeams.data ?? []).filter((x) => !given.has(x.id))
  return (
    <div className="flex flex-col gap-3">
      <p className="text-sm text-muted-foreground">{t("projects.teamsHint")}</p>
      {p.teams.length === 0 ? (
        <p className="rounded-md border px-3 py-6 text-center text-sm text-muted-foreground">
          {t("projects.noTeams")}
        </p>
      ) : (
        <ul className="divide-y rounded-md border bg-card">
          {p.teams.map((x) => (
            <li
              key={x.id}
              className="flex items-center gap-3 px-3 py-2 text-sm"
            >
              {side === "platform" ? (
                <Link
                  to="/users/$id"
                  params={{ id: x.sid }}
                  className="font-medium hover:underline"
                >
                  {x.name}
                </Link>
              ) : (
                <span className="font-medium">{x.name}</span>
              )}
              {p.can_manage && (
                <Button
                  variant="ghost"
                  size="icon-sm"
                  className="ml-auto"
                  aria-label={t("projects.removeTeam", { name: x.name })}
                  title={t("projects.removeTeam", { name: x.name })}
                  disabled={set.isPending}
                  onClick={() => set.mutate({ team: x.id, on: false })}
                >
                  <X />
                </Button>
              )}
            </li>
          ))}
        </ul>
      )}
      {p.can_manage && (
        <div className="flex flex-wrap items-center gap-2">
          <Select value={picked} onValueChange={setPicked}>
            <SelectTrigger
              className="w-full sm:w-64"
              aria-label={t("projects.pickTeam")}
            >
              <SelectValue
                placeholder={
                  others.length === 0
                    ? t("projects.noOtherTeams")
                    : t("projects.pickTeam")
                }
              />
            </SelectTrigger>
            <SelectContent>
              <SelectGroup>
                {others.map((x) => (
                  <SelectItem key={x.id} value={String(x.id)}>
                    {x.name}
                  </SelectItem>
                ))}
              </SelectGroup>
            </SelectContent>
          </Select>
          <Button
            variant="outline"
            disabled={picked === "" || set.isPending}
            onClick={() => set.mutate({ team: Number(picked), on: true })}
          >
            <Plus data-icon="inline-start" />
            {t("projects.addTeam")}
          </Button>
        </div>
      )}
    </div>
  )
}

/** The models its API keys may use, and per-model limits. */
function Models({ side, p }: { side: ProjectSide; p: Project }) {
  const { t } = useTranslation()
  const [models, setModels] = useState(p.models.join("\n"))
  const [limits, setLimits] = useState<
    { model: string; rpm: string; tpm: string }[]
  >(
    p.model_limits.map((l) => ({
      model: l.model,
      rpm:
        l.rpm_limit === null || l.rpm_limit === undefined
          ? ""
          : String(l.rpm_limit),
      tpm:
        l.tpm_limit === null || l.tpm_limit === undefined
          ? ""
          : String(l.tpm_limit),
    }))
  )
  const whole = /^[1-9]\d*$/
  const bad = limits.some(
    (l) =>
      (l.rpm !== "" && !whole.test(l.rpm.trim())) ||
      (l.tpm !== "" && !whole.test(l.tpm.trim()))
  )
  const save = useMutation({
    mutationFn: () =>
      updateProject(side, p.id, {
        models: models
          .split(/[\n,]/)
          .map((m) => m.trim())
          .filter(Boolean),
        model_limits: limits
          .filter((l) => l.model.trim() !== "")
          .map<ModelLimitView>((l) => ({
            model: l.model.trim(),
            rpm_limit: l.rpm.trim() === "" ? null : Number(l.rpm.trim()),
            tpm_limit: l.tpm.trim() === "" ? null : Number(l.tpm.trim()),
          })),
      }),
    onSuccess: (x) => toast.success(t("projects.saved", { name: x.name })),
  })
  const ro = !p.can_manage
  return (
    <div className="grid gap-4 @4xl/main:grid-cols-2">
      <Card>
        <CardHeader>
          <CardTitle>{t("projects.modelsTitle")}</CardTitle>
          <CardDescription>{t("projects.modelsHint")}</CardDescription>
        </CardHeader>
        <CardContent>
          {ro ? (
            p.models.length === 0 ? (
              <p className="text-sm text-muted-foreground">
                {t("projects.anyModel")}
              </p>
            ) : (
              <ul className="flex flex-wrap gap-1.5">
                {p.models.map((m) => (
                  <li key={m}>
                    <Badge variant="outline" className="font-mono font-normal">
                      {m}
                    </Badge>
                  </li>
                ))}
              </ul>
            )
          ) : (
            <Textarea
              rows={6}
              className="font-mono text-sm"
              placeholder={t("projects.modelsPlaceholder")}
              value={models}
              onChange={(e) => setModels(e.target.value)}
            />
          )}
        </CardContent>
      </Card>
      <Card>
        <CardHeader>
          <CardTitle>{t("projects.limitsTitle")}</CardTitle>
          <CardDescription>{t("projects.limitsHint")}</CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-2">
          {limits.length === 0 && (
            <p className="text-sm text-muted-foreground">
              {t("projects.noLimits")}
            </p>
          )}
          {limits.length > 0 && (
            <div className="grid grid-cols-[1fr_6rem_7rem_auto] items-center gap-2 text-xs text-muted-foreground">
              <span>{t("projects.col.model")}</span>
              <span>RPM</span>
              <span>TPM</span>
              <span />
            </div>
          )}
          {limits.map((l, i) => (
            <div
              key={i}
              className="grid grid-cols-[1fr_6rem_7rem_auto] items-center gap-2"
            >
              <Input
                className="h-8 font-mono text-sm"
                disabled={ro}
                value={l.model}
                aria-label={t("projects.col.model")}
                onChange={(e) =>
                  setLimits(
                    limits.map((x, j) =>
                      j === i ? { ...x, model: e.target.value } : x
                    )
                  )
                }
              />
              <Input
                className="h-8 tabular-nums"
                inputMode="numeric"
                disabled={ro}
                value={l.rpm}
                aria-label="RPM"
                onChange={(e) =>
                  setLimits(
                    limits.map((x, j) =>
                      j === i ? { ...x, rpm: e.target.value } : x
                    )
                  )
                }
              />
              <Input
                className="h-8 tabular-nums"
                inputMode="numeric"
                disabled={ro}
                value={l.tpm}
                aria-label="TPM"
                onChange={(e) =>
                  setLimits(
                    limits.map((x, j) =>
                      j === i ? { ...x, tpm: e.target.value } : x
                    )
                  )
                }
              />
              {ro ? (
                <span />
              ) : (
                <Button
                  variant="ghost"
                  size="icon-sm"
                  aria-label={t("common.delete")}
                  onClick={() => setLimits(limits.filter((_, j) => j !== i))}
                >
                  <X />
                </Button>
              )}
            </div>
          ))}
          {!ro && (
            <div>
              <Button
                variant="outline"
                size="sm"
                onClick={() =>
                  setLimits([...limits, { model: "", rpm: "", tpm: "" }])
                }
              >
                <Plus data-icon="inline-start" />
                {t("projects.addLimit")}
              </Button>
            </div>
          )}
        </CardContent>
      </Card>
      {!ro && (
        <div className="flex items-center gap-3 @4xl/main:col-span-2">
          <Button
            disabled={bad || save.isPending}
            onClick={() => save.mutate()}
          >
            {save.isPending && <Spinner data-icon="inline-start" />}
            {t("common.save")}
          </Button>
          {save.error && (
            <p role="alert" className="text-sm text-destructive">
              {errorText(t, save.error)}
            </p>
          )}
        </div>
      )}
    </div>
  )
}

/** The project's API keys: who made each, what it spent. */
function ApiKeys({ side, p }: { side: ProjectSide; p: Project }) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const keys = useQuery(projectApiKeysQuery(side, p.id))
  const teamName = new Map(p.teams.map((x) => [x.id, x.name]))
  if (keys.error) return <QueryError error={keys.error} retry={keys.refetch} />
  if (!keys.data) return <Skeleton className="h-32 w-full" />
  return (
    <div className="flex flex-col gap-3">
      <p className="text-sm text-muted-foreground">
        {t(
          side === "platform" || p.can_manage
            ? "projects.keysHint"
            : "projects.keysHintMember"
        )}
      </p>
      {keys.data.length === 0 ? (
        <p className="rounded-md border px-3 py-6 text-center text-sm text-muted-foreground">
          {t("projects.noKeys")}
        </p>
      ) : (
        <div className="rounded-md border bg-card">
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>{t("projects.col.key")}</TableHead>
                <TableHead>{t("projects.col.team")}</TableHead>
                <TableHead className="text-right">
                  {t("accounts.col.spent")}
                </TableHead>
                <TableHead className="hidden md:table-cell">
                  {t("apiKeys.col.lastUsed")}
                </TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {keys.data.map((k) => (
                <TableRow key={k.id}>
                  <TableCell>
                    <span className="flex items-center gap-2">
                      {side === "platform" ? (
                        <Link
                          to="/api-keys/$id"
                          params={{ id: k.sid }}
                          className="font-medium hover:underline"
                        >
                          {k.name}
                        </Link>
                      ) : (
                        <span className="font-medium">{k.name}</span>
                      )}
                      {!k.enabled && (
                        <Badge
                          variant="outline"
                          className="text-muted-foreground"
                        >
                          {t("projects.disabled")}
                        </Badge>
                      )}
                    </span>
                  </TableCell>
                  <TableCell className="text-sm text-muted-foreground">
                    {teamName.get(k.user_id) ?? `#${k.user_id}`}
                  </TableCell>
                  <TableCell className="text-right tabular-nums">
                    {usd(k.spent, lang)}
                  </TableCell>
                  <TableCell className="hidden text-sm text-muted-foreground md:table-cell">
                    {k.last_used_at === null
                      ? t("apiKeys.never")
                      : relativeTime(k.last_used_at * 1000, lang)}
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      )}
    </div>
  )
}

function DeleteProjectDialog({
  side,
  p,
  onClose,
  onDeleted,
}: {
  side: ProjectSide
  p: Project | null
  onClose: () => void
  onDeleted: () => void
}) {
  const { t } = useTranslation()
  const del = useMutation({
    mutationFn: (id: number) => deleteProject(side, id),
    onSuccess: () => {
      toast.success(t("projects.deleted", { name: p?.name ?? "" }))
      onClose()
      onDeleted()
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  const hasKeys = (p?.api_keys ?? 0) > 0
  return (
    <AlertDialog open={p !== null} onOpenChange={(o) => !o && onClose()}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>
            {t("projects.deleteTitle", { name: p?.name ?? "" })}
          </AlertDialogTitle>
          <AlertDialogDescription>
            {hasKeys
              ? t("projects.deleteBlocked", { count: p?.api_keys ?? 0 })
              : t("projects.deleteDescription")}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
          {!hasKeys && (
            <AlertDialogAction
              variant="destructive"
              disabled={del.isPending}
              onClick={(e) => {
                e.preventDefault()
                if (p) del.mutate(p.id)
              }}
            >
              {t("common.delete")}
            </AlertDialogAction>
          )}
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}
