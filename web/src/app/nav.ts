/**
 * The console's pages, as the sidebar lists them. One entry per route
 * under the signed-in layout; `path` must match the route in router.tsx.
 */

import type { LucideIcon } from "lucide-react"
import {
  Activity,
  CircleDollarSign,
  KeyRound,
  LayoutDashboard,
  Layers,
  Server,
  ShieldCheck,
  UserRound,
  IdCard,
  Users,
  UsersRound,
  Landmark,
  FolderKanban,
  BarChart3,
  Settings2,
  UserCog,
} from "lucide-react"

import type zhCN from "@/i18n/locales/zh-CN"

/** Section headings: `groupOverview`, `groupGateway`, ... */
type GroupKey = Extract<
  keyof (typeof zhCN)["nav"],
  `group${Capitalize<string>}`
>
/** Page names: every other `nav.` key but the sidebar toggle's label. */
type NavKey = Exclude<keyof (typeof zhCN)["nav"], GroupKey | "toggleSidebar">

export type NavItem = {
  /** Translation key under `nav.`. */
  key: NavKey
  path: string
  icon: LucideIcon
  /** Portal pages only some roles see (see app/can.ts); `inTeam` for
   * someone in at least one team. */
  portalAction?: "seeMembers" | "seeSpend" | "inTeam" | "runsOrg" | "inProject"
  /**
   * Not listed in the sidebar: reached from another page, whose entry
   * (`under`) stays lit while it is open.
   */
  under?: NavKey
  /** Not listed in the sidebar and lighting nothing there: reached from
   * the account menu (still found by search). */
  hidden?: true
}

export type NavGroup = {
  key: GroupKey
  items: NavItem[]
}

export const NAV: NavGroup[] = [
  {
    key: "groupOverview",
    items: [{ key: "dashboard", path: "/", icon: LayoutDashboard }],
  },
  {
    key: "groupGateway",
    items: [
      { key: "upstreams", path: "/upstreams", icon: Server },
      { key: "groups", path: "/groups", icon: Layers },
      { key: "apiKeys", path: "/api-keys", icon: KeyRound },
    ],
  },
  {
    key: "groupCustomers",
    items: [
      { key: "users", path: "/users", icon: IdCard },
      { key: "teams", path: "/teams", icon: UsersRound },
      { key: "orgs", path: "/orgs", icon: Landmark },
      // In the header, before the docs.
      { key: "prices", path: "/prices", icon: CircleDollarSign, hidden: true },
      // Monthly spend, from the accounts page.
      { key: "reports", path: "/reports", icon: BarChart3, under: "users" },
      { key: "payments", path: "/payments", icon: CircleDollarSign, under: "users" },
    ],
  },
  {
    key: "groupSystem",
    items: [
      { key: "logs", path: "/logs", icon: Activity },
      { key: "members", path: "/members", icon: UserRound },
      { key: "audit", path: "/audit", icon: ShieldCheck },
      { key: "settings", path: "/settings", icon: Settings2 },
      // From the account menu.
      { key: "me", path: "/me", icon: UserCog, hidden: true },
    ],
  },
]

/** A customer member's portal: their own account only. */
export const PORTAL_NAV: NavGroup[] = [
  {
    key: "groupPortal",
    items: [
      { key: "portalOverview", path: "/portal", icon: LayoutDashboard },
      { key: "groups", path: "/portal/groups", icon: Layers },
      { key: "portalApiKeys", path: "/portal/api-keys", icon: KeyRound },
      { key: "portalLogs", path: "/portal/logs", icon: Activity },
      // From the overview.
      {
        key: "portalReports",
        path: "/portal/reports",
        icon: BarChart3,
        portalAction: "seeSpend",
        under: "portalOverview",
      },
      // A team's members are on the teams page; kept for old links.
      {
        key: "portalMembers",
        path: "/portal/members",
        icon: Users,
        under: "portalTeams",
      },
      {
        key: "portalTeams",
        path: "/portal/teams",
        icon: UsersRound,
        portalAction: "inTeam",
      },
      // For organization admins, and members of a team in a project.
      {
        key: "portalProjects",
        path: "/portal/projects",
        icon: FolderKanban,
        portalAction: "inProject",
      },
      // Organization admins only.
      {
        key: "portalOrgs",
        path: "/portal/orgs",
        icon: Landmark,
        portalAction: "runsOrg",
      },
      { key: "portalSettings", path: "/portal/settings", icon: Settings2 },
      // From the account menu.
      { key: "me", path: "/portal/me", icon: UserCog, hidden: true },
    ],
  },
]

/** The short ids of team accounts, so their pages light "teams": from
 * the accounts list when the platform has it cached, else none. */
export function teamIds(users: { sid: string; kind: string }[] | undefined) {
  return new Set(
    (users ?? []).filter((u) => u.kind === "team").map((u) => u.sid)
  )
}

/** The entry for `pathname` in `nav`, if it is one of its pages. A team
 * account's pages (under `/users/<sid>`, whose short ids `teams` holds)
 * belong to "teams". */
export function navItemFor(
  pathname: string,
  nav: NavGroup[] = NAV,
  teams?: ReadonlySet<string>
): NavItem | undefined {
  const items = nav.flatMap((g) => g.items)
  const account = /^\/users\/([^/]+)(\/|$)/.exec(pathname)
  if (account && teams?.has(account[1]))
    return items.find((i) => i.key === "teams")
  return (
    items.find((i) => i.path === pathname) ??
    // A sub-page (e.g. /upstreams/3) belongs to its section.
    items.find(
      (i) =>
        i.path !== "/" &&
        i.path !== "/portal" &&
        pathname.startsWith(`${i.path}/`)
    )
  )
}
