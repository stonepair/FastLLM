/**
 * `/portal/orgs`: the organizations the signed-in person runs. Their
 * teams, a new team in one, and each team's members, which its admins
 * manage as a team's owner would. Only for organization admins: the
 * sidebar lists it for them alone; everyone else sees their
 * organizations on their profile.
 */

import { useCallback, useState } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import { Plus } from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { createOrgTeam, orgTeamsQuery, orgsQuery } from "@/api/orgs"
import { meQuery } from "@/api/session"
import type { LoginCheck, Org, OrgTeam } from "@/api/types"
import { AccountKindIcon } from "@/components/account-kind"
import { PageHeader } from "@/components/page-header"
import { QueryError } from "@/components/query-error"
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
import { ListState } from "@/components/ui/empty"
import { Spinner } from "@/components/ui/spinner"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { errorText } from "@/i18n/errors"
import { usd } from "@/lib/format"
import { cn } from "@/lib/utils"
import { AccountMembers } from "@/routes/accounts/account-members"
import { SpendReportPage } from "@/routes/reports/spend-report-page"
import {
  emptyPick,
  type LoginPick,
  LoginPicker,
  pickProblem,
  toOwner,
} from "@/routes/orgs/login-picker"

export function PortalOrgsPage() {
  const { t } = useTranslation()
  const orgs = useQuery(orgsQuery("portal"))
  const me = useQuery(meQuery)
  const [picked, setPicked] = useState<number | null>(null)
  const list = orgs.data ?? []
  const org = list.find((o) => o.id === picked) ?? list[0]
  return (
    <div className="flex flex-col gap-6">
      <PageHeader
        title={t("nav.portalOrgs")}
        description={t("portal.orgs.description")}
      />
      {orgs.error ? (
        <QueryError error={orgs.error} retry={orgs.refetch} />
      ) : !orgs.data || !org ? (
        <ListState
          loading={!orgs.data}
          className="min-h-32 border-0 p-2 text-sm text-muted-foreground"
        >
          {t("portal.orgs.none")}
        </ListState>
      ) : (
        <OrgView
          key={org.id}
          org={org}
          canCreateTeam={
            !org.self_service || me.data?.can_create_teams === true
          }
          switcher={
            list.length > 1 && (
              <Select
                value={String(org.id)}
                onValueChange={(v) => setPicked(Number(v))}
              >
                <SelectTrigger
                  size="sm"
                  className="w-full sm:w-52"
                  aria-label={t("portal.orgs.switch")}
                >
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectGroup>
                    {list.map((o) => (
                      <SelectItem key={o.id} value={String(o.id)}>
                        {o.name}
                      </SelectItem>
                    ))}
                  </SelectGroup>
                </SelectContent>
              </Select>
            )
          }
        />
      )}
    </div>
  )
}

/** One organization: its teams, and the members of the one picked. */
function OrgView({
  org,
  canCreateTeam,
  switcher,
}: {
  org: Org
  canCreateTeam: boolean
  switcher: React.ReactNode
}) {
  const { t, i18n } = useTranslation()
  const teams = useQuery(orgTeamsQuery("portal", org.id))
  const [team, setTeam] = useState<number | null>(null)
  const [creating, setCreating] = useState(false)
  const [section, setSection] = useState("teams")
  const list = teams.data ?? []
  const current = list.find((x) => x.id === team) ?? list[0]
  return (
    <section className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center gap-2">
        {switcher}
        <h2 className="text-base font-semibold">{org.name}</h2>
        <span className="text-sm text-muted-foreground">
          {t("portal.orgs.teamCount", { count: org.teams })}
        </span>
        {section === "teams" && canCreateTeam && (
          <Button
            size="sm"
            variant="outline"
            className="ml-auto"
            onClick={() => setCreating(true)}
          >
            <Plus data-icon="inline-start" />
            {t("portal.orgs.createTeam")}
          </Button>
        )}
      </div>
      <Tabs value={section} onValueChange={setSection}>
        <TabsList variant="line">
          <TabsTrigger value="teams">{t("orgs.tabTeams")}</TabsTrigger>
          <TabsTrigger value="spend">{t("orgs.tabSpend")}</TabsTrigger>
        </TabsList>
        <TabsContent value="teams" className="flex flex-col gap-4 pt-4">
          {teams.error ? (
            <QueryError error={teams.error} retry={teams.refetch} />
          ) : !teams.data || list.length === 0 ? (
            <ListState
              loading={!teams.data}
              className="min-h-24 border-0 p-2 text-sm text-muted-foreground"
            >
              {t("portal.orgs.noTeams")}
            </ListState>
          ) : (
            <>
              <ul className="grid gap-2 @2xl/main:grid-cols-2 @5xl/main:grid-cols-3">
                {list.map((x) => (
                  <li key={x.id}>
                    <button
                      type="button"
                      aria-pressed={current?.id === x.id}
                      onClick={() => setTeam(x.id)}
                      className={cn(
                        "flex w-full flex-col gap-1 rounded-md border bg-card p-3 text-left transition-colors hover:bg-muted/50",
                        current?.id === x.id && "border-primary bg-primary/5"
                      )}
                    >
                      <span className="flex items-center gap-1.5 text-sm font-medium">
                        <AccountKindIcon kind="team" className="size-3.5" />
                        {x.name}
                      </span>
                      <span className="text-xs text-muted-foreground tabular-nums">
                        {t("portal.orgs.teamLine", {
                          members:
                            x.member_limit === null
                              ? x.members
                              : `${x.members} / ${x.member_limit}`,
                          spent: usd(x.spent, i18n.language),
                        })}
                      </span>
                    </button>
                  </li>
                ))}
              </ul>
              {current && <TeamMembers org={org} team={current} />}
            </>
          )}
        </TabsContent>
        <TabsContent value="spend" className="pt-4">
          <SpendReportPage where="portal" org={org.id} />
        </TabsContent>
      </Tabs>
      {creating && (
        <CreateTeamDialog
          org={org}
          onClose={() => setCreating(false)}
          onCreated={(id) => {
            setCreating(false)
            setTeam(id)
          }}
        />
      )}
    </section>
  )
}

/** A team's members, managed as the organization's admin. */
function TeamMembers({ org, team }: { org: Org; team: OrgTeam }) {
  const { t } = useTranslation()
  return (
    <div className="flex flex-col gap-2">
      <h3 className="text-sm font-medium">
        {t("portal.orgs.membersOf", { name: team.name })}
      </h3>
      <AccountMembers
        key={team.id}
        base={{ kind: "org", org: org.id, account: team.id }}
        canManage
        canManageOwners
      />
    </div>
  )
}

/** A new team in the organization, and who owns it. */
function CreateTeamDialog({
  org,
  onClose,
  onCreated,
}: {
  org: Org
  onClose: () => void
  onCreated: (id: number) => void
}) {
  const { t } = useTranslation()
  const [name, setName] = useState("")
  const [owner, setOwner] = useState<LoginPick>(emptyPick)
  const [check, setCheck] = useState<LoginCheck | undefined>()
  const onCheck = useCallback((c: LoginCheck | undefined) => setCheck(c), [])
  const [tried, setTried] = useState(false)
  const nameBad = name.trim() === ""
  const save = useMutation({
    mutationFn: () =>
      createOrgTeam(org.id, { name: name.trim(), owner: toOwner(owner) }),
    onSuccess: (x) => {
      toast.success(t("portal.orgs.teamCreated", { name: x.name }))
      onCreated(x.id)
    },
  })
  const submit = (e: React.FormEvent) => {
    e.preventDefault()
    setTried(true)
    if (nameBad || pickProblem(owner, check)) return
    save.mutate()
  }
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="max-h-[90svh] overflow-y-auto sm:max-w-lg">
        <form noValidate className="flex flex-col gap-5" onSubmit={submit}>
          <DialogHeader>
            <DialogTitle>
              {t("portal.orgs.createTeamTitle", { name: org.name })}
            </DialogTitle>
            <DialogDescription>
              {t("portal.orgs.createTeamHint")}
            </DialogDescription>
          </DialogHeader>
          <FieldGroup>
            <Field data-invalid={tried && nameBad}>
              <FieldLabel htmlFor="ot-name">
                {t("accounts.form.teamName")}
              </FieldLabel>
              <Input
                id="ot-name"
                autoFocus
                autoComplete="off"
                value={name}
                aria-invalid={tried && nameBad}
                onChange={(e) => setName(e.target.value)}
              />
              {tried && nameBad ? (
                <FieldError>{t("accounts.form.nameRequired")}</FieldError>
              ) : (
                <FieldDescription>
                  {t("accounts.form.teamNameHint")}
                </FieldDescription>
              )}
            </Field>
            <LoginPicker
              value={owner}
              onChange={setOwner}
              onCheck={onCheck}
              org={org.id}
              label={t("portal.orgs.owner")}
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
              {t("portal.orgs.createTeam")}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
