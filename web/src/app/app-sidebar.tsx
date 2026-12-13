import { useMemo, useState } from "react"
import { ChevronDown } from "lucide-react"
import { Link, useRouterState } from "@tanstack/react-router"
import { useTranslation } from "react-i18next"

import { useQuery } from "@tanstack/react-query"

import { usersQuery } from "@/api/accounts"
import { projectsQuery } from "@/api/projects"
import { meQuery } from "@/api/session"
import { type NavGroup, navItemFor, teamIds } from "@/app/nav"
import { AccountMenu } from "@/app/account-menu"
import { useGatewayStatus } from "@/app/gateway-status"
import { cn } from "@/lib/utils"
import { usePortalCan } from "@/app/can"
import {
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarGroup,
  SidebarGroupContent,
  SidebarGroupLabel,
  SidebarHeader,
  SidebarMenu,
  SidebarMenuBadge,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarRail,
  useSidebar,
} from "@/components/ui/sidebar"
import { Wordmark } from "@/components/wordmark"

/** Where the folded sections are kept. */
const FOLDED_KEY = "fastllm.sidebar.folded"

function readFolded(): Set<string> {
  try {
    const v: unknown = JSON.parse(localStorage.getItem(FOLDED_KEY) ?? "[]")
    return new Set(
      Array.isArray(v)
        ? v.filter((x): x is string => typeof x === "string")
        : []
    )
  } catch {
    return new Set()
  }
}

export function AppSidebar({
  nav,
  home,
  portal,
}: {
  nav: NavGroup[]
  /** Where the wordmark leads. */
  home: string
  portal: boolean
}) {
  const { t } = useTranslation()
  // Upstreams light up when something there needs a look.
  const status = useGatewayStatus(!portal)
  const alert =
    !portal && status && (status.tone === "warn" || status.tone === "down")
      ? status.tone
      : undefined
  const pathname = useRouterState({ select: (s) => s.location.pathname })
  // A page left out of the sidebar lights the one it is reached from.
  const users = useQuery({ ...usersQuery, enabled: !portal })
  const teams = useMemo(() => teamIds(users.data), [users.data])
  const page = navItemFor(pathname, nav, teams)
  const active = page?.under ?? page?.key
  const collapsed = useSidebar().state === "collapsed"
  // A personal account has no members page; spending is for those who
  // see the account's API keys.
  const seeMembers = usePortalCan("seeMembers")
  const seeSpend = usePortalCan("seeAllApiKeys")
  const me = useQuery(meQuery).data
  const inTeam = (me?.accounts ?? []).some(
    (a) => a.enabled && a.kind === "team"
  )
  const runsOrg = (me?.orgs ?? []).some((o) => o.admin)
  // Projects show for those who run an organization or see a project.
  const projects = useQuery({
    ...projectsQuery("portal"),
    enabled: portal && (runsOrg || inTeam),
  })
  const inProject = runsOrg || (projects.data?.length ?? 0) > 0
  const shown = (item: NavGroup["items"][number]) =>
    item.under !== undefined || item.hidden
      ? false
      : item.portalAction === "seeMembers"
        ? seeMembers
        : item.portalAction === "seeSpend"
          ? seeSpend
          : item.portalAction === "inTeam"
            ? inTeam
            : item.portalAction === "runsOrg"
              ? runsOrg
              : item.portalAction === "inProject"
                ? inProject
                : true

  // Sections folded by clicking their heading, remembered in the browser.
  // With the sidebar down to icons there are no headings to unfold with,
  // so none is folded then.
  const [folded, setFolded] = useState<Set<string>>(readFolded)
  const toggle = (key: string) =>
    setFolded((f) => {
      const next = new Set(f)
      if (!next.delete(key)) next.add(key)
      localStorage.setItem(FOLDED_KEY, JSON.stringify([...next]))
      return next
    })
  const isFolded = (group: NavGroup) => !collapsed && folded.has(group.key)

  return (
    // Above the sticky header (both z-10 otherwise, and the header comes
    // later): the edge rail's hover line runs the full height.
    <Sidebar collapsible="icon" className="z-20">
      {/* As tall as the page header beside it (48px), with the logo
          centred in it and the same rule under it, so the two read as
          one bar across the top. */}
      <SidebarHeader className="h-12 justify-center border-b border-sidebar-border py-0">
        <SidebarMenu>
          <SidebarMenuItem>
            <SidebarMenuButton
              asChild
              // The menu button sizes its icons to 16px; the logo is
              // 24px tall. Collapsed, the button is a 32px square with
              // 8px padding: no padding keeps the mark centred.
              className="group-data-[collapsible=icon]:justify-center group-data-[collapsible=icon]:p-0! hover:bg-transparent active:bg-transparent [&_svg]:h-6 [&_svg]:w-auto"
            >
              <Link to={home} aria-label={t("common.appName")}>
                <Wordmark
                  collapsed={collapsed}
                  className={cn(!collapsed && "px-1")}
                />
              </Link>
            </SidebarMenuButton>
          </SidebarMenuItem>
        </SidebarMenu>
      </SidebarHeader>
      <SidebarContent>
        {nav.map((group) => (
          <SidebarGroup key={group.key}>
            {/* A group of one needs no heading. */}
            {group.items.filter((i) => i.under === undefined).length > 1 && (
              <SidebarGroupLabel asChild>
                <button
                  type="button"
                  aria-expanded={!isFolded(group)}
                  onClick={() => toggle(group.key)}
                  className="group/label w-full cursor-pointer gap-1 hover:text-sidebar-foreground"
                >
                  {t(`nav.${group.key}`)}
                  {/* Right after the heading, shown on hover (or keyboard
                      focus): down when open, right when folded. */}
                  <ChevronDown
                    aria-hidden
                    className={cn(
                      "size-3.5! opacity-0 transition-[transform,opacity] group-hover/label:opacity-100 group-focus-visible/label:opacity-100",
                      isFolded(group) && "-rotate-90"
                    )}
                  />
                </button>
              </SidebarGroupLabel>
            )}
            <SidebarGroupContent hidden={isFolded(group)}>
              <SidebarMenu>
                {group.items.filter(shown).map((item) => (
                  <SidebarMenuItem key={item.key}>
                    <SidebarMenuButton
                      asChild
                      isActive={active === item.key}
                      tooltip={t(`nav.${item.key}`)}
                      // Where you are carries the accent.
                      className="data-active:text-primary data-active:[&_svg]:text-primary"
                    >
                      <Link to={item.path}>
                        <item.icon />
                        <span>{t(`nav.${item.key}`)}</span>
                      </Link>
                    </SidebarMenuButton>
                    {item.key === "upstreams" && alert && (
                      <SidebarMenuBadge>
                        <span
                          aria-label={status?.text}
                          className={cn(
                            "size-2 rounded-full",
                            alert === "down" ? "bg-destructive" : "bg-warning"
                          )}
                        />
                      </SidebarMenuBadge>
                    )}
                  </SidebarMenuItem>
                ))}
              </SidebarMenu>
            </SidebarGroupContent>
          </SidebarGroup>
        ))}
      </SidebarContent>
      <SidebarFooter>
        <SidebarMenu>
          <SidebarMenuItem>
            <AccountMenu />
          </SidebarMenuItem>
        </SidebarMenu>
      </SidebarFooter>
      <SidebarRail />
    </Sidebar>
  )
}
