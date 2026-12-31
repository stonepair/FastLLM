import { useMemo, useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { Plus } from "lucide-react"
import { useTranslation } from "react-i18next"

import { teamHistoryQuery } from "@/api/accounts"
import { portalAccountInQuery } from "@/api/portal"
import { meQuery } from "@/api/session"
import type { MeMembership } from "@/api/types"
import { accountAllows } from "@/app/can"
import { AccountKindIcon, MemberCount } from "@/components/account-kind"
import {
  type FieldLabels,
  PagedAuditHistory,
} from "@/components/audit-timeline"
import { HistoryCard } from "@/components/detail-page"
import { PageHeader } from "@/components/page-header"
import { Alert, AlertDescription } from "@/components/ui/alert"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { ListState } from "@/components/ui/empty"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { type CustomerRole } from "@/lib/roles"
import { AccountMembers } from "@/routes/accounts/account-members"
import { CreateProjectDialog } from "@/routes/projects/projects-page"

/**
 * `/portal/teams`: one of the teams the signed-in person is in, and who
 * is in it. Only their own teams: with several, a switch before the
 * search picks which. Everyone in a team sees its members; its owners and
 * admins add, change and remove them here too. The sidebar lists this
 * page only for someone in a team.
 */
export function PortalTeamsPage() {
  const { t } = useTranslation()
  const me = useQuery(meQuery)
  const teams = (me.data?.accounts ?? [])
    .filter((a) => a.enabled && a.kind === "team")
    .sort((a, b) => a.account_name.localeCompare(b.account_name))
  const here = me.data?.current
  const [picked, setPicked] = useState<number | null>(null)
  const team =
    teams.find((a) => a.account_id === picked) ??
    teams.find((a) => a.account_id === here?.account_id) ??
    teams[0]

  return (
    <div className="flex flex-col gap-6">
      <PageHeader
        title={t("nav.portalTeams")}
        description={t("portal.teams.description")}
      />
      {!me.data || !team ? (
        <ListState
          loading={!me.data}
          className="min-h-32 border-0 p-2 text-sm text-muted-foreground"
        >
          {t("portal.teams.none")}
        </ListState>
      ) : (
        <Team
          key={team.account_id}
          team={team}
          managedOrgIds={(me.data.orgs ?? [])
            .filter((o) => o.admin)
            .map((o) => o.id)}
          switcher={
            teams.length > 1 && (
              <Select
                value={String(team.account_id)}
                onValueChange={(v) => setPicked(Number(v))}
              >
                <SelectTrigger
                  size="sm"
                  className="w-full sm:w-52"
                  aria-label={t("portal.teams.switch")}
                >
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectGroup>
                    {teams.map((a) => (
                      <SelectItem
                        key={a.account_id}
                        value={String(a.account_id)}
                      >
                        <AccountKindIcon kind="team" className="size-3.5" />
                        {a.account_name}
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

/** A team's changes, as its owners and admins see them. */
function TeamHistory({ account }: { account: number }) {
  const fields: FieldLabels = useMemo(
    () => ({
      labels: {
        name: "accounts.form.name",
        enabled: "accounts.form.enabled",
        member_limit: "accounts.form.memberLimit",
        quota: "accounts.form.totalQuota",
        period: "accounts.form.period",
        period_quota: "accounts.form.periodQuota",
        rpm_limit: "accounts.form.rpmLimit",
        tpm_limit: "accounts.form.tpmLimit",
      },
      format: (field, v) =>
        (field === "quota" || field === "period_quota") && typeof v === "number"
          ? `$${v / 1_000_000}`
          : undefined,
    }),
    []
  )
  return (
    <PagedAuditHistory
      query={teamHistoryQuery(account)}
      fields={fields}
      pageKey="history-team"
    />
  )
}

/** One team: its name, one's role there, and its members (and, for its
 * owners and admins, its history). */
function Team({
  team,
  managedOrgIds,
  switcher,
}: {
  team: MeMembership
  managedOrgIds: number[]
  /** Picks another of one's teams; before the members' search. */
  switcher: React.ReactNode
}) {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const [creatingProject, setCreatingProject] = useState(false)
  const account = useQuery(portalAccountInQuery(team.account_id))
  const can = (a: Parameters<typeof accountAllows>[2]) =>
    accountAllows(team.role, team.kind, a)
  const canManage = can("manageMembers")
  const a = account.data
  const canCreateProject =
    a?.enabled &&
    can("manageOwners") &&
    (a.org_id === null || managedOrgIds.includes(a.org_id))
  // Invitations can still be made; they wait until a seat frees up.
  const full = a?.member_limit != null && a.members >= a.member_limit
  const members = (
    <AccountMembers
      base={{ kind: "portal", account: team.account_id }}
      canManage={canManage}
      canManageOwners={can("manageOwners")}
      selfId={account.data?.me.id}
      toolbar={switcher}
    />
  )
  return (
    <section className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center gap-2">
        <h2 className="text-base font-semibold">{team.account_name}</h2>
        <MemberCount
          kind="team"
          members={team.members}
          limit={account.data?.member_limit}
        />
        <Badge variant="outline" className="font-normal text-muted-foreground">
          {t("portal.teams.myRole", {
            role: t(`accountMembers.role.${team.role as CustomerRole}`),
          })}
        </Badge>
        {canCreateProject && (
          <Button
            size="sm"
            variant="outline"
            className="ml-auto"
            onClick={() => setCreatingProject(true)}
          >
            <Plus data-icon="inline-start" />
            {t("projects.create")}
          </Button>
        )}
      </div>
      {canManage && full && (
        <Alert>
          <AlertDescription>
            {t("portal.members.full", { limit: a?.member_limit ?? 0 })}
          </AlertDescription>
        </Alert>
      )}
      {!canManage && (
        <p className="text-sm text-muted-foreground">
          {t("portal.members.readOnly")}
        </p>
      )}
      {can("seeHistory") ? (
        <Tabs defaultValue="members">
          <TabsList variant="line">
            <TabsTrigger value="members">
              {t("portal.teams.tabMembers")}
            </TabsTrigger>
            <TabsTrigger value="history">
              {t("portal.teams.tabHistory")}
            </TabsTrigger>
          </TabsList>
          <TabsContent value="members" className="pt-4">
            {members}
          </TabsContent>
          <TabsContent value="history" className="flex flex-col gap-3 pt-4">
            <p className="text-sm text-muted-foreground">
              {t("portal.teams.historyHint")}
            </p>
            <HistoryCard>
              <TeamHistory account={team.account_id} />
            </HistoryCard>
          </TabsContent>
        </Tabs>
      ) : (
        members
      )}
      {creatingProject && canCreateProject && (
        <CreateProjectDialog
          side="portal"
          team={{
            id: team.account_id,
            name: team.account_name,
            opensOrg: a.org_id === null,
          }}
          onClose={() => setCreatingProject(false)}
          onCreated={(sid) => {
            setCreatingProject(false)
            void navigate({
              to: "/portal/projects/$id",
              params: { id: sid },
            })
          }}
        />
      )}
    </section>
  )
}
