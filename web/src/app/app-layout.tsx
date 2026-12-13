import { useEffect } from "react"
import { Outlet, useRouterState } from "@tanstack/react-router"

import { AppHeader } from "@/app/app-header"
import { AppSidebar } from "@/app/app-sidebar"
import { CommandMenu, useCommandShortcut } from "@/app/command-menu"
import { CrumbsProvider } from "@/app/crumbs"
import { MeDialog } from "@/app/me-dialog"
import { rememberList } from "@/app/last-list"
import { NAV, type NavGroup } from "@/app/nav"
import { SidebarInset, SidebarProvider } from "@/components/ui/sidebar"
import { useApplyPreferences } from "@/hooks/use-preferences"

/**
 * The signed-in layout: the sidebar, a header saying where you are and
 * what you can do, then the page. The platform's console by default; a
 * customer's portal with `PORTAL_NAV`.
 */
export function AppLayout({
  nav = NAV,
  home = "/",
}: {
  nav?: NavGroup[]
  home?: string
}) {
  const portal = home !== "/"
  // The account's language and theme, wherever it signs in.
  useApplyPreferences()
  const [searching, setSearching] = useCommandShortcut()
  // Each sidebar page's last view, so "up" finds it as it was left.
  const location = useRouterState({ select: (s) => s.location })
  useEffect(() => {
    const path = location.pathname
    if (nav.some((g) => g.items.some((i) => i.path === path)))
      rememberList(path, location.search as Record<string, unknown>)
  }, [location.pathname, location.search, nav])

  return (
    <CrumbsProvider>
      {/* One screen tall: the header stays put and only the area under it
          scrolls, so the header's rule runs the full width. */}
      <SidebarProvider className="h-svh overflow-hidden">
        <AppSidebar nav={nav} home={home} portal={portal} />
        {/* `min-w-0`: a wide table scrolls inside its own frame instead of
            pushing the whole page wider than the window. */}
        <SidebarInset className="min-h-0 min-w-0">
          <AppHeader nav={nav} onSearch={() => setSearching(true)} />
          {/* List pages use the whole width; forms set their own reading
              width (see FormPage). Very wide screens get a generous cap,
              centred, so lines stay scannable. */}
          {/* Room for its scrollbar is always kept, so nothing shifts
              sideways as it comes and goes between long and short pages. */}
          <div
            id="main-scroll"
            className="min-h-0 flex-1 [scrollbar-gutter:stable] overflow-y-auto"
          >
            <div className="@container/main mx-auto flex min-h-full w-full max-w-[1800px] min-w-0 flex-col gap-6 px-4 py-6 md:px-6 lg:px-8">
              <Outlet />
            </div>
          </div>
        </SidebarInset>
        <MeDialog />
        <CommandMenu
          open={searching}
          onOpenChange={setSearching}
          nav={nav}
          portal={portal}
        />
      </SidebarProvider>
    </CrumbsProvider>
  )
}
