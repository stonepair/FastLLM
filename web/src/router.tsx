/**
 * Routes. Every console page sits under `appRoute`, whose `beforeLoad`
 * checks the session: when signed out, the user goes to `/login` and
 * comes back to the page afterwards. `/login` itself sends a signed-in
 * user on to the console.
 */

import {
  createRootRouteWithContext,
  createRoute,
  createRouter,
  Outlet,
  redirect,
} from "@tanstack/react-router"
import type { QueryClient } from "@tanstack/react-query"

import { ApiError } from "@/api/client"
import { projectsQuery } from "@/api/projects"
import { infoQuery, meQuery } from "@/api/session"
import { AppLayout } from "@/app/app-layout"
import { NAV, PORTAL_NAV } from "@/app/nav"
import { safeRedirect } from "@/app/session"
import { isPlatform } from "@/app/can"
import { currentAccount, setCurrentAccount } from "@/api/client"
import { queryClient } from "@/lib/query-client"
import {
  ACCOUNT_TABS,
  type AccountTab,
  AccountDetailPage,
} from "@/routes/accounts/account-detail"
import { AccountsPage } from "@/routes/accounts/accounts-page"
import { UpstreamDetailPage } from "@/routes/upstreams/upstream-detail"
import { UpstreamEditorPage } from "@/routes/upstreams/upstream-editor"
import { UpstreamsPage } from "@/routes/upstreams/upstreams-page"
import { type UpstreamFilters, parseFilters } from "@/routes/upstreams/filters"
import { DashboardPage } from "@/routes/dashboard-page"
import { MembersPage } from "@/routes/members/members-page"
import {
  GROUP_TABS,
  type GroupTab,
  GroupDetailPage,
} from "@/routes/groups/group-detail"
import { GroupEditorPage } from "@/routes/groups/group-editor"
import { GroupsPage, type GroupsTab } from "@/routes/groups/groups-page"
import {
  DEFAULT_RANGE,
  rangeFromParam,
  rangeToParam,
  sameRange,
} from "@/lib/time-range"
import { ApiKeyDetailPage } from "@/routes/api-keys/api-key-detail"
import { ApiKeysPage } from "@/routes/api-keys/api-keys-page"
import { LoginPage } from "@/routes/login-page"
import { PortalTeamsPage } from "@/routes/portal/teams-page"
import { PortalOrgsPage } from "@/routes/portal/orgs-page"
import { OrgsPage } from "@/routes/orgs/orgs-page"
import { OrgDetailPage } from "@/routes/orgs/org-detail"
import { ProjectsPage } from "@/routes/projects/projects-page"
import {
  ProjectDetailPage,
  type ProjectTab,
} from "@/routes/projects/project-detail"
import { PortalOverviewPage } from "@/routes/portal/overview-page"
import { PortalGroupsPage } from "@/routes/portal/groups-page"
import { InvitePage } from "@/routes/invite-page"
import { NoAccountPage } from "@/routes/portal/no-account-page"
import { SpendReportPage } from "@/routes/reports/spend-report-page"
import { PaymentOperationsPage } from "@/routes/accounts/payment-operations-page"
import { PricesPage } from "@/routes/prices/prices-page"
import { RequestLogsPage } from "@/routes/logs/request-logs-page"
import type { LogSearch } from "@/components/detail-page"
import { AuditPage } from "@/routes/audit/audit-page"
import { type PriceFilters, parsePriceFilters } from "@/routes/prices/filters"
import { PortalApiKeysPage } from "@/routes/portal/api-keys-page"
import { AccountSettingsPage } from "@/routes/settings/account-settings-page"
import { PlatformSettingsPage } from "@/routes/settings/platform-settings-page"
import { openMe } from "@/app/me-dialog"
import { ComingSoonPage, NotFoundPage } from "@/routes/placeholder-pages"

type RouterContext = { queryClient: QueryClient }

/**
 * Whether the signed-in person is a customer, who uses the portal;
 * `undefined` when it cannot be told (the page shows the error).
 */
async function isCustomer(qc: QueryClient): Promise<boolean | undefined> {
  try {
    return !isPlatform(await qc.ensureQueryData(meQuery))
  } catch {
    return undefined
  }
}

/**
 * Picks the account this tab acts in: the one it used, if the person is
 * still in it, else their first. Returns whether they are in any.
 */
async function pickAccount(qc: QueryClient): Promise<boolean> {
  let me = await qc.ensureQueryData(meQuery)
  const usable = me.accounts.filter((a) => a.enabled)
  const want = currentAccount()
  const pick = usable.find((a) => a.account_id === want) ?? usable[0]
  if (!pick) {
    setCurrentAccount(null)
    return false
  }
  if (me.current?.account_id !== pick.account_id) {
    setCurrentAccount(pick.account_id)
    me = await qc.fetchQuery({ ...meQuery, staleTime: 0 })
  }
  return me.current !== null
}

/** Whether the session is valid; false only for a definite "signed out". */
async function signedIn(qc: QueryClient): Promise<boolean> {
  try {
    await qc.ensureQueryData(infoQuery)
    return true
  } catch (e) {
    if (e instanceof ApiError && e.needsLogin) return false
    // Any other failure (gateway down, ...) shows on the page itself.
    return true
  }
}

const rootRoute = createRootRouteWithContext<RouterContext>()({
  component: Outlet,
  notFoundComponent: NotFoundPage,
})

const loginRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/login",
  validateSearch: (search: Record<string, unknown>): { redirect?: string } =>
    typeof search.redirect === "string" ? { redirect: search.redirect } : {},
  beforeLoad: async ({ context, search }) => {
    if (await signedIn(context.queryClient)) {
      const home = (await isCustomer(context.queryClient)) ? "/portal" : "/"
      const to = safeRedirect(search.redirect)
      throw redirect({ to: to === "/" ? home : to })
    }
  },
  component: function Login() {
    const { redirect } = loginRoute.useSearch()
    return <LoginPage redirect={redirect} />
  },
})

/** Sends a signed-out visitor to the login page, back here afterwards. */
async function requireSession(qc: QueryClient, href: string) {
  if (!(await signedIn(qc))) {
    throw redirect({
      to: "/login",
      search: href === "/" ? {} : { redirect: href },
    })
  }
}

/** The platform's console. A customer member is sent to their portal. */
const appRoute = createRoute({
  getParentRoute: () => rootRoute,
  id: "app",
  beforeLoad: async ({ context, location }) => {
    await requireSession(context.queryClient, location.href)
    if (await isCustomer(context.queryClient)) throw redirect({ to: "/portal" })
  },
  component: AppLayout,
  notFoundComponent: NotFoundPage,
})

/** A customer account's portal. The platform is sent to its console;
 * someone in no account yet to a page that says so. */
/** `?tab=` of a project's page; its overview otherwise. */
const projectTab = (search: Record<string, unknown>): { tab?: ProjectTab } =>
  search.tab === "teams" ||
  search.tab === "models" ||
  search.tab === "api-keys" ||
  search.tab === "history"
    ? { tab: search.tab }
    : {}

const portalRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/portal",
  beforeLoad: async ({ context, location }) => {
    await requireSession(context.queryClient, location.href)
    const customer = await isCustomer(context.queryClient)
    if (customer === false) throw redirect({ to: "/" })
    if (customer && !(await pickAccount(context.queryClient)))
      throw redirect({ to: "/welcome" })
  },
  component: () => <AppLayout nav={PORTAL_NAV} home="/portal" />,
  notFoundComponent: NotFoundPage,
})

const portalOverviewRoute = createRoute({
  getParentRoute: () => portalRoute,
  path: "/",
  validateSearch: (
    search: Record<string, unknown>
  ): { paymentOrder?: string } => {
    const order = search.paymentOrder ?? search.out_trade_no
    if (typeof order !== "string") return {}
    const compact = order.replaceAll("-", "").toLowerCase()
    const match =
      /^([a-f0-9]{8})([a-f0-9]{4})([a-f0-9]{4})([a-f0-9]{4})([a-f0-9]{12})$/.exec(
        compact
      )
    return match ? { paymentOrder: match.slice(1).join("-") } : {}
  },
  component: function PortalOverview() {
    const { paymentOrder } = portalOverviewRoute.useSearch()
    return <PortalOverviewPage returnedOrder={paymentOrder} />
  },
})

const portalGroupsRoute = createRoute({
  getParentRoute: () => portalRoute,
  path: "/groups",
  component: PortalGroupsPage,
})

const portalApiKeysRoute = createRoute({
  getParentRoute: () => portalRoute,
  path: "/api-keys",
  component: PortalApiKeysPage,
})

const portalReportsRoute = createRoute({
  getParentRoute: () => portalRoute,
  path: "/reports",
  component: function PortalReports() {
    return <SpendReportPage where="portal" />
  },
})

/** Signed in, but in no account yet. */
const welcomeRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/welcome",
  beforeLoad: async ({ context, location }) => {
    await requireSession(context.queryClient, location.href)
  },
  component: NoAccountPage,
})

/** An invitation link: works signed in or not. */
const inviteRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/invite/$code",
  component: function Invite() {
    const { code } = inviteRoute.useParams()
    return <InvitePage code={code} />
  },
})

// The members of one's teams are on `/portal/teams` now.
const portalMembersRoute = createRoute({
  getParentRoute: () => portalRoute,
  path: "/members",
  beforeLoad: () => {
    throw redirect({ to: "/portal/teams" })
  },
})

const portalTeamsRoute = createRoute({
  getParentRoute: () => portalRoute,
  path: "/teams",
  component: PortalTeamsPage,
})

const portalProjectsRoute = createRoute({
  getParentRoute: () => portalRoute,
  path: "/projects",
  component: () => <ProjectsPage />,
})

const portalProjectRoute = createRoute({
  getParentRoute: () => portalRoute,
  path: "/projects/$id",
  validateSearch: projectTab,
  component: function PortalProjectPage() {
    const { id } = portalProjectRoute.useParams()
    const { tab } = portalProjectRoute.useSearch()
    const navigate = portalProjectRoute.useNavigate()
    return (
      <ProjectDetailPage
        key={id}
        side="portal"
        id={id}
        tab={tab ?? "overview"}
        onTab={(next) =>
          void navigate({
            search: next === "overview" ? {} : { tab: next },
            replace: true,
          })
        }
        onDeleted={() =>
          void navigate({ to: "/portal/projects", replace: true })
        }
      />
    )
  },
})

const portalOrgsRoute = createRoute({
  getParentRoute: () => portalRoute,
  path: "/orgs",
  component: PortalOrgsPage,
})

const portalSettingsRoute = createRoute({
  getParentRoute: () => portalRoute,
  path: "/settings",
  component: AccountSettingsPage,
})

/** One's own settings are a dialog now: an old `/me` link opens it over
 * the home page. */
const meRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/me",
  beforeLoad: () => {
    openMe()
    throw redirect({ to: "/", replace: true })
  },
})

const portalMeRoute = createRoute({
  getParentRoute: () => portalRoute,
  path: "/me",
  beforeLoad: () => {
    openMe()
    throw redirect({ to: "/portal", replace: true })
  },
})

const settingsRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/settings",
  component: PlatformSettingsPage,
})

const dashboardRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/",
  component: DashboardPage,
})

const upstreamsRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/upstreams",
  validateSearch: (search: Record<string, unknown>): UpstreamFilters =>
    parseFilters(search),
  component: function Upstreams() {
    const filters = upstreamsRoute.useSearch()
    const navigate = upstreamsRoute.useNavigate()
    return (
      <UpstreamsPage
        filters={filters}
        onFilters={(next) => void navigate({ search: next, replace: true })}
      />
    )
  },
})

/** `?x=1` as the router parses it: "1", 1 or true. */
const flag = (v: unknown) => v === "1" || v === 1 || v === true

function setupSearch(search: Record<string, unknown>): { setup?: "1" } {
  return flag(search.setup) ? { setup: "1" } : {}
}

const newUpstreamRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/upstreams/new",
  // `?batch=1`: one upstream per key pasted. `?group=grp_…`: the new
  // upstream starts in that group (from a group with no upstreams).
  validateSearch: (
    search: Record<string, unknown>
  ): { batch?: boolean; group?: string; setup?: "1" } => ({
    ...(flag(search.batch) ? { batch: true } : {}),
    ...(typeof search.group === "string" && search.group !== ""
      ? { group: search.group }
      : {}),
    ...setupSearch(search),
  }),
  component: function NewUpstream() {
    const { batch, group, setup } = newUpstreamRoute.useSearch()
    return (
      <UpstreamEditorPage
        key={`${String(batch)}-${group ?? ""}`}
        batch={batch}
        group={group}
        fromSetup={setup === "1"}
      />
    )
  },
})

const upstreamRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/upstreams/$id",
  // `?tab=models`: its models; `?edit=1`: the settings dialog, open;
  // `?history=1`: the history drawer, open (also from an old
  // `?tab=history`).
  validateSearch: (
    search: Record<string, unknown>
  ): { tab?: "models"; edit?: "1"; history?: "1" } => ({
    ...(search.tab === "models" ? { tab: "models" as const } : {}),
    ...(flag(search.edit) ? { edit: "1" as const } : {}),
    ...(flag(search.history) || search.tab === "history"
      ? { history: "1" as const }
      : {}),
  }),
  component: function Upstream() {
    const { id } = upstreamRoute.useParams()
    const { tab, edit, history } = upstreamRoute.useSearch()
    const navigate = upstreamRoute.useNavigate()
    const set = (key: "edit" | "history", open: boolean) =>
      void navigate({
        search: (s) => ({ ...s, [key]: open ? ("1" as const) : undefined }),
        replace: true,
      })
    return (
      <UpstreamDetailPage
        key={id}
        id={id}
        tab={tab ?? "overview"}
        onTab={(next) =>
          void navigate({
            search: next === "overview" ? {} : { tab: next },
            replace: true,
          })
        }
        editing={edit === "1"}
        onEditing={(open) => set("edit", open)}
        history={history === "1"}
        onHistory={(open) => set("history", open)}
      />
    )
  },
})

// The old edit page, from bookmarks: the upstream's page, with its
// models (`section=models`), its groups (`section=routing`), or the
// settings dialog open.
const editUpstreamRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/upstreams/$id/edit",
  beforeLoad: ({ params, search }) => {
    const { section } = search as { section?: unknown }
    throw redirect({
      to: "/upstreams/$id",
      params: { id: params.id },
      search:
        section === "models"
          ? { tab: "models" as const }
          : section === "routing"
            ? {}
            : { edit: "1" as const },
      replace: true,
    })
  },
})

const GROUPS_TABS = ["groups", "downstream", "suppliers"] as const

const groupsRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/groups",
  validateSearch: (search: Record<string, unknown>): { tab?: GroupsTab } =>
    GROUPS_TABS.includes(search.tab as GroupsTab) && search.tab !== "groups"
      ? { tab: search.tab as GroupsTab }
      : {},
  component: function Groups() {
    const { tab } = groupsRoute.useSearch()
    const navigate = groupsRoute.useNavigate()
    return (
      <GroupsPage
        tab={tab}
        onTab={(next) =>
          void navigate({
            search: next === "groups" ? {} : { tab: next },
            replace: true,
          })
        }
      />
    )
  },
})

const newGroupRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/groups/new",
  validateSearch: setupSearch,
  component: function NewGroup() {
    const { setup } = newGroupRoute.useSearch()
    return <GroupEditorPage fromSetup={setup === "1"} />
  },
})

const groupRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/groups/$id",
  // `?tab=access`: a tab other than the overview; `?model=o3`: the
  // overview's upstreams in that model's order; `?edit=1`: the name and
  // price dialog, open.
  validateSearch: (
    search: Record<string, unknown>
  ): {
    tab?: Exclude<GroupTab, "overview">
    model?: string
    edit?: "1"
    history?: "1"
  } => ({
    ...(GROUP_TABS.includes(search.tab as GroupTab) && search.tab !== "overview"
      ? { tab: search.tab as Exclude<GroupTab, "overview"> }
      : {}),
    ...(typeof search.model === "string" ? { model: search.model } : {}),
    ...(flag(search.edit) ? { edit: "1" as const } : {}),
    // `?tab=history` from before history was a drawer opens the drawer.
    ...(flag(search.history) || search.tab === "history"
      ? { history: "1" as const }
      : {}),
  }),
  component: function Group() {
    const { id } = groupRoute.useParams()
    const { tab, model, edit, history } = groupRoute.useSearch()
    const navigate = groupRoute.useNavigate()
    return (
      <GroupDetailPage
        key={id}
        id={id}
        tab={tab ?? "overview"}
        model={model}
        editing={edit === "1"}
        onEditing={(open) =>
          void navigate({
            search: (s) => ({ ...s, edit: open ? ("1" as const) : undefined }),
            replace: true,
          })
        }
        history={history === "1"}
        onHistory={(open) =>
          void navigate({
            search: (s) => ({
              ...s,
              history: open ? ("1" as const) : undefined,
            }),
            replace: true,
          })
        }
        onTab={(next) =>
          void navigate({
            search: next === "overview" ? {} : { tab: next },
            replace: true,
          })
        }
      />
    )
  },
})

// The old edit page, from bookmarks: the group's page, at the tab that
// holds the section asked for, or with the name and price dialog open.
const editGroupRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/groups/$id/edit",
  beforeLoad: ({ params, search }) => {
    const { section, model } = search as { section?: unknown; model?: unknown }
    // The order and the upstreams are on the overview.
    const tab = section === "access" ? section : undefined
    const edit =
      section !== "access" && section !== "order" && section !== "upstreams"
    throw redirect({
      to: "/groups/$id",
      params: { id: params.id },
      search: {
        ...(tab ? { tab } : {}),
        ...(edit ? { edit: "1" as const } : {}),
        ...(section === "order" && typeof model === "string" ? { model } : {}),
      },
      replace: true,
    })
  },
})

const apiKeysRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/api-keys",
  // `?create=1`: the new API key dialog, open. Search values arrive as
  // strings (see `parseSearch`), so it is kept as "1".
  validateSearch: (
    search: Record<string, unknown>
  ): { create?: "1"; setup?: "1" } =>
    search.create === "1" || search.create === "true"
      ? { create: "1", ...setupSearch(search) }
      : {},
  component: function ApiKeys() {
    const { create, setup } = apiKeysRoute.useSearch()
    const navigate = apiKeysRoute.useNavigate()
    return (
      <ApiKeysPage
        creating={create === "1"}
        onCreating={(open) =>
          !open && setup
            ? void navigate({ to: "/", replace: true })
            : void navigate({
                search: open ? { create: "1" } : {},
                replace: true,
              })
        }
      />
    )
  },
})

// New API keys are made in a dialog on the list; old links land there,
// with it open.
const newApiKeyRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/api-keys/new",
  validateSearch: setupSearch,
  beforeLoad: ({ search }) => {
    throw redirect({ to: "/api-keys", search: { create: "1", ...search } })
  },
})

const apiKeyRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/api-keys/$id",
  // `?edit=1`: the edit dialog, open; `?history=1`: the history drawer,
  // open (also from an old `?tab=history`).
  validateSearch: (
    search: Record<string, unknown>
  ): { edit?: "1"; history?: "1" } => ({
    ...((flag(search.edit) || search.edit === "true") && { edit: "1" }),
    ...((flag(search.history) || search.tab === "history") && {
      history: "1",
    }),
  }),
  component: function ApiKeyPage() {
    const { id } = apiKeyRoute.useParams()
    const { edit, history } = apiKeyRoute.useSearch()
    const navigate = apiKeyRoute.useNavigate()
    const set = (key: "edit" | "history", open: boolean) =>
      void navigate({
        search: (s) => ({ ...s, [key]: open ? ("1" as const) : undefined }),
        replace: true,
      })
    return (
      <ApiKeyDetailPage
        key={id}
        id={id}
        editing={edit === "1"}
        onEditing={(open) => set("edit", open)}
        history={history === "1"}
        onHistory={(open) => set("history", open)}
      />
    )
  },
})

// API keys are edited in a dialog on their page; old links land there,
// with it open.
const editApiKeyRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/api-keys/$id/edit",
  beforeLoad: ({ params }) => {
    throw redirect({
      to: "/api-keys/$id",
      params: { id: params.id },
      search: { edit: "1" },
    })
  },
})

const accountListSearch = (
  search: Record<string, unknown>
): { create?: "1" } => (search.create === "1" ? { create: "1" } : {})

const usersRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/users",
  validateSearch: accountListSearch,
  component: function Users() {
    const { create } = usersRoute.useSearch()
    return <AccountsPage kind="personal" creating={create === "1"} />
  },
})

const teamsRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/teams",
  validateSearch: accountListSearch,
  component: function Teams() {
    const { create } = teamsRoute.useSearch()
    return <AccountsPage kind="team" creating={create === "1"} />
  },
})

const newUserRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/users/new",
  beforeLoad: () => {
    throw redirect({ to: "/users", search: { create: "1" }, replace: true })
  },
})

const projectsRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/projects",
  beforeLoad: () => {
    throw redirect({ to: "/orgs", replace: true })
  },
})

/** The organization page's search: its tab, and the project in the
 * drawer. */
type OrgSearch = {
  tab?: "projects" | "spend" | "admins"
  project?: string
  ptab?: ProjectTab
  /** The history drawer is open. */
  history?: "1"
}

/** Where a project opens in the console: in the drawer over its
 * organization's projects tab. */
const projectInOrg = (orgSid: string, sid: string, tab?: ProjectTab) =>
  redirect({
    to: "/orgs/$id",
    params: { id: orgSid },
    search: {
      tab: "projects",
      project: sid,
      ...(tab && { ptab: tab }),
    } satisfies OrgSearch,
    replace: true,
  })

// Old project addresses open the drawer.
const legacyProjectRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/projects/$id",
  validateSearch: projectTab,
  beforeLoad: async ({ context, params, search }) => {
    const projects = await context.queryClient.ensureQueryData(
      projectsQuery("platform")
    )
    const project = projects.find((p) => p.sid === params.id)
    if (!project) throw redirect({ to: "/orgs", replace: true })
    throw projectInOrg(project.org_sid, params.id, search.tab)
  },
})

const projectRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/orgs/$orgId/projects/$id",
  validateSearch: projectTab,
  beforeLoad: ({ params, search }) => {
    throw projectInOrg(params.orgId, params.id, search.tab)
  },
})

const orgsRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/orgs",
  component: OrgsPage,
})

const orgRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/orgs/$id",
  // `?tab=projects&project=prj_…`: a project open in the drawer over the
  // projects tab, `&ptab=models` at one of its tabs.
  validateSearch: (search: Record<string, unknown>): OrgSearch => ({
    ...(search.tab === "projects" ||
    search.tab === "spend" ||
    search.tab === "admins"
      ? { tab: search.tab }
      : {}),
    // `?history=1`, or an old `?tab=history`: the history drawer, open.
    ...(flag(search.history) || search.tab === "history"
      ? { history: "1" as const }
      : {}),
    ...(typeof search.project === "string" && search.project !== ""
      ? { project: search.project }
      : {}),
    ...(projectTab({ tab: search.ptab }).tab
      ? { ptab: projectTab({ tab: search.ptab }).tab }
      : {}),
  }),
  component: function Org() {
    const { id } = orgRoute.useParams()
    const search = orgRoute.useSearch()
    const navigate = orgRoute.useNavigate()
    return (
      <OrgDetailPage
        key={id}
        id={id}
        tab={search.tab ?? "teams"}
        onTab={(next) =>
          void navigate({
            search: next === "teams" ? {} : { tab: next },
            replace: true,
          })
        }
        history={search.history === "1"}
        onHistory={(open) =>
          void navigate({
            search: (s) => ({
              ...s,
              history: open ? ("1" as const) : undefined,
            }),
            replace: true,
          })
        }
        project={
          search.project
            ? { sid: search.project, tab: search.ptab ?? "overview" }
            : null
        }
        // Opening a project is a step back can undo; switching its tabs
        // is not.
        onProject={(p) =>
          void navigate({
            search: {
              tab: search.tab,
              ...(p && { project: p.sid }),
              ...(p && p.tab !== "overview" && { ptab: p.tab }),
            },
            replace: p !== null && search.project === p.sid,
          })
        }
      />
    )
  },
})

const newTeamRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/teams/new",
  beforeLoad: () => {
    throw redirect({ to: "/teams", search: { create: "1" }, replace: true })
  },
})

const userRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/users/$id",
  // `?tab=members|quota|groups`: a tab other than the overview;
  // `?edit=1`: the settings dialog, open; `?history=1`: the history
  // drawer, open (also from an old `?tab=history`).
  validateSearch: (
    search: Record<string, unknown>
  ): {
    tab?: Exclude<AccountTab, "overview">
    edit?: "1"
    history?: "1"
  } => ({
    ...(ACCOUNT_TABS.includes(search.tab as AccountTab) &&
    search.tab !== "overview"
      ? { tab: search.tab as Exclude<AccountTab, "overview"> }
      : {}),
    ...(flag(search.edit) ? { edit: "1" as const } : {}),
    ...(flag(search.history) || search.tab === "history"
      ? { history: "1" as const }
      : {}),
  }),
  component: function User() {
    const { id } = userRoute.useParams()
    const { tab, edit, history } = userRoute.useSearch()
    const navigate = userRoute.useNavigate()
    const set = (key: "edit" | "history", open: boolean) =>
      void navigate({
        search: (s) => ({ ...s, [key]: open ? ("1" as const) : undefined }),
        replace: true,
      })
    return (
      <AccountDetailPage
        key={id}
        id={id}
        tab={tab ?? "overview"}
        onTab={(next) =>
          void navigate({
            search: next === "overview" ? {} : { tab: next },
            replace: true,
          })
        }
        editing={edit === "1"}
        onEditing={(open) => set("edit", open)}
        history={history === "1"}
        onHistory={(open) => set("history", open)}
      />
    )
  },
})

// The old edit page, from bookmarks: the account's page, at the tab that
// holds the section asked for, or with the settings dialog open.
const editUserRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/users/$id/edit",
  beforeLoad: ({ params, search }) => {
    const { section } = search as { section?: unknown }
    throw redirect({
      to: "/users/$id",
      params: { id: params.id },
      search:
        section === "billing" || section === "quota"
          ? { tab: "quota" as const }
          : section === "groups"
            ? { tab: "groups" as const }
            : { edit: "1" as const },
      replace: true,
    })
  },
})

const auditRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/audit",
  component: AuditPage,
})

/** A positive integer search parameter, or nothing. */
const idParam = (v: unknown) => {
  const n = Number(v)
  return Number.isInteger(n) && n > 0 ? n : undefined
}

const logsRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/logs",
  validateSearch: (
    search: Record<string, unknown>
  ): LogSearch & { request?: string; range?: string } => {
    const api_key = idParam(search.api_key)
    const upstream = idParam(search.upstream)
    const group = idParam(search.group)
    const account = idParam(search.account)
    return {
      ...(api_key && { api_key }),
      ...(upstream && { upstream }),
      ...(group && { group }),
      ...(account && { account }),
      ...(typeof search.request === "string" &&
        search.request !== "" && { request: search.request }),
      ...(rangeFromParam(search.range) && {
        range: search.range as string,
      }),
    }
  },
  component: function Logs() {
    const { api_key, upstream, group, account, request, range } =
      logsRoute.useSearch()
    const navigate = logsRoute.useNavigate()
    return (
      <RequestLogsPage
        // A new lookup is a new page: its id fills the search box.
        key={request}
        where="platform"
        scope={{ api_key, upstream, group, account }}
        request={request}
        range={rangeFromParam(range)}
        // The default range is left out of the URL.
        onRange={(r) =>
          void navigate({
            search: (s) => ({
              ...s,
              range: sameRange(r, DEFAULT_RANGE) ? undefined : rangeToParam(r),
            }),
            replace: true,
          })
        }
        onClearScope={(key) =>
          void navigate({
            search: (s) => ({ ...s, [key]: undefined }),
            replace: true,
          })
        }
      />
    )
  },
})

const portalLogsRoute = createRoute({
  getParentRoute: () => portalRoute,
  path: "/logs",
  component: () => <RequestLogsPage where="portal" />,
})

const pricesRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/prices",
  validateSearch: (search: Record<string, unknown>): PriceFilters =>
    parsePriceFilters(search),
  component: function Prices() {
    const filters = pricesRoute.useSearch()
    const navigate = pricesRoute.useNavigate()
    return (
      <PricesPage
        filters={filters}
        onFilters={(next) => void navigate({ search: next, replace: true })}
      />
    )
  },
})

const reportsRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/reports",
  component: () => <SpendReportPage where="platform" />,
})

const paymentsRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/payments",
  component: PaymentOperationsPage,
})

const membersRoute = createRoute({
  getParentRoute: () => appRoute,
  path: "/members",
  component: MembersPage,
})

/** Pages built so far; the rest of the sidebar gets placeholders. */
const BUILT = new Set([
  "/",
  "/upstreams",
  "/groups",
  "/api-keys",
  "/users",
  "/teams",
  "/orgs",
  "/members",
  "/reports",
  "/payments",
  "/prices",
  "/logs",
  "/audit",
  "/settings",
  "/me",
])

/** Console pages not built yet: one placeholder route per sidebar entry. */
const placeholderRoutes = NAV.flatMap((g) => g.items)
  .filter((item) => !BUILT.has(item.path))
  .map((item) =>
    createRoute({
      getParentRoute: () => appRoute,
      path: item.path,
      component: () => <ComingSoonPage navKey={item.key} />,
    })
  )

const routeTree = rootRoute.addChildren([
  loginRoute,
  welcomeRoute,
  inviteRoute,
  portalRoute.addChildren([
    portalOverviewRoute,
    portalGroupsRoute,
    portalApiKeysRoute,
    portalLogsRoute,
    portalReportsRoute,
    portalMembersRoute,
    portalTeamsRoute,
    portalOrgsRoute,
    portalProjectsRoute,
    portalProjectRoute,
    portalSettingsRoute,
    portalMeRoute,
  ]),
  appRoute.addChildren([
    dashboardRoute,
    upstreamsRoute,
    newUpstreamRoute,
    upstreamRoute,
    editUpstreamRoute,
    groupsRoute,
    newGroupRoute,
    groupRoute,
    editGroupRoute,
    apiKeysRoute,
    newApiKeyRoute,
    apiKeyRoute,
    editApiKeyRoute,
    usersRoute,
    teamsRoute,
    newUserRoute,
    newTeamRoute,
    orgsRoute,
    orgRoute,
    projectsRoute,
    legacyProjectRoute,
    projectRoute,
    userRoute,
    editUserRoute,
    membersRoute,
    reportsRoute,
    paymentsRoute,
    pricesRoute,
    logsRoute,
    auditRoute,
    settingsRoute,
    meRoute,
    ...placeholderRoutes,
  ]),
])

/**
 * Search params as plain `?model=a&model=b`, readable and easy to
 * share, rather than TanStack's default of JSON in each value. Repeated
 * keys become arrays; a value that only ever appears once stays a string
 * and pages normalise it (see routes/upstreams/filters.ts).
 */
function parseSearch(search: string): Record<string, unknown> {
  const out: Record<string, string | string[]> = {}
  for (const [k, v] of new URLSearchParams(search)) {
    const prev = out[k]
    out[k] =
      prev === undefined ? v : [...(Array.isArray(prev) ? prev : [prev]), v]
  }
  return out
}

function stringifySearch(search: Record<string, unknown>): string {
  const params = new URLSearchParams()
  for (const [k, v] of Object.entries(search)) {
    for (const item of Array.isArray(v) ? v : [v]) {
      if (item !== undefined && item !== null && item !== "") {
        params.append(k, String(item))
      }
    }
  }
  const s = params.toString()
  return s ? `?${s}` : ""
}

export const router = createRouter({
  routeTree,
  context: { queryClient },
  defaultPreload: "intent",
  parseSearch,
  stringifySearch,
  // The signed-in pages scroll in their main area, not the window.
  scrollToTopSelectors: ["#main-scroll"],
})

declare module "@tanstack/react-router" {
  interface Register {
    router: typeof router
  }
}
