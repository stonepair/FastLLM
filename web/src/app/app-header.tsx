/**
 * The header over the page, kept quiet: the sidebar toggle and, below
 * a sidebar page, the way back up to it, on the left; on the right
 * search, the docs, messages, and the balance of the account you pay
 * from. Creating is on each list page; language and theme are in the
 * account menu.
 */

import { useMemo, useState } from "react"
import githubLogo from "@lobehub/icons-static-svg/icons/github.svg?url"
import { Link, useRouterState } from "@tanstack/react-router"
import { useQuery } from "@tanstack/react-query"
import { Bell, BookOpen, ChevronLeft, Search } from "lucide-react"
import { useTranslation } from "react-i18next"

import { MyAccountDialog } from "@/app/my-account-dialog"

import { useCurrentCrumbs } from "@/app/crumbs"
import { listView } from "@/app/last-list"
import { type NavGroup, navItemFor, teamIds } from "@/app/nav"
import { usersQuery } from "@/api/accounts"
import {
  Breadcrumb,
  BreadcrumbEllipsis,
  BreadcrumbItem,
  BreadcrumbLink,
  BreadcrumbList,
  BreadcrumbPage,
  BreadcrumbSeparator,
} from "@/components/ui/breadcrumb"
import { myAccountQuery } from "@/api/session"
import { Button } from "@/components/ui/button"
import { SidebarTrigger } from "@/components/ui/sidebar"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { money } from "@/lib/format"
import { cn } from "@/lib/utils"

/** ⌘ on Apple machines, Ctrl elsewhere. */
export const MOD =
  typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform)
    ? "⌘"
    : "Ctrl"

/** The header's icon buttons: one size, one quiet colour. */
const HEADER_ICON = "text-muted-foreground hover:text-foreground"

export function AppHeader({
  nav,
  onSearch,
}: {
  nav: NavGroup[]
  onSearch: () => void
}) {
  const { t, i18n } = useTranslation()
  const docsUrl =
    i18n.resolvedLanguage === "en-US"
      ? "https://fastllm.vip/docs/"
      : "https://fastllm.vip/zh-cn/docs/"
  const pathname = useRouterState({ select: (s) => s.location.pathname })
  // The price list, where the console has one: in the header, not the
  // sidebar.
  const prices = nav.flatMap((g) => g.items).find((i) => i.key === "prices")
  const onPrices = prices !== undefined && pathname.startsWith(prices.path)
  return (
    // The same side padding as the page under it, so the trail starts
    // where the page's title does; the toggle's icon, not its hover box,
    // sits on that edge.
    <header className="sticky top-0 z-10 flex h-12 shrink-0 items-center gap-2 border-b bg-background/90 px-4 backdrop-blur md:px-6 lg:px-8">
      <SidebarTrigger
        size="icon"
        className={cn("-ml-2", HEADER_ICON)}
        aria-label={t("nav.toggleSidebar")}
      />
      <Trail nav={nav} />
      <div className="ml-auto flex items-center gap-1">
        <button
          type="button"
          onClick={onSearch}
          className="flex h-8 w-56 items-center gap-2 rounded-md border bg-card px-2.5 text-sm text-muted-foreground transition-colors hover:text-foreground max-md:w-8 max-md:justify-center max-md:px-0"
        >
          <Search className="size-4 shrink-0" aria-hidden />
          <span className="max-md:sr-only">{t("shell.search")}</span>
          <span className="ml-auto text-xs tracking-wide text-muted-foreground/70 max-md:hidden">
            {MOD === "⌘" ? "⌘K" : "Ctrl K"}
          </span>
        </button>
        {prices && (
          <Button
            variant="ghost"
            className={cn(
              "ml-2 font-normal max-lg:hidden",
              onPrices ? "text-foreground" : HEADER_ICON
            )}
            asChild
          >
            <Link to={prices.path} aria-current={onPrices ? "page" : undefined}>
              <prices.icon data-icon="inline-start" />
              {t("nav.prices")}
            </Link>
          </Button>
        )}
        <Button
          variant="ghost"
          className={cn(
            "font-normal max-lg:hidden",
            prices ? HEADER_ICON : cn("ml-2", HEADER_ICON)
          )}
          asChild
        >
          <a href={docsUrl} target="_blank" rel="noopener noreferrer">
            <BookOpen data-icon="inline-start" />
            {t("shell.docs")}
          </a>
        </Button>
        <Button variant="ghost" size="icon" className={HEADER_ICON} asChild>
          <a
            href="https://github.com/stonepair/FastLLM"
            target="_blank"
            rel="noopener noreferrer"
            aria-label="GitHub"
            title="GitHub"
          >
            <img src={githubLogo} alt="" className="size-4 dark:invert" />
          </a>
        </Button>
        <Button
          variant="ghost"
          size="icon"
          className={HEADER_ICON}
          aria-label={t("shell.messages")}
        >
          <Bell />
        </Button>
        <Balance />
      </div>
    </header>
  )
}

/** `API keys / ci / Edit`: the sidebar page, then what the page named. */
function Trail({ nav }: { nav: NavGroup[] }) {
  const { t } = useTranslation()
  const pathname = useRouterState({ select: (s) => s.location.pathname })
  const portal = nav.some((g) => g.key === "groupPortal")
  const users = useQuery({ ...usersQuery, enabled: !portal })
  const teams = useMemo(() => teamIds(users.data), [users.data])
  const item = navItemFor(pathname, nav, teams)
  const crumbs = useCurrentCrumbs()
  // A page under another (e.g. monthly spend under accounts) starts the
  // trail at the one it hangs from.
  const parent = item?.under
    ? nav.flatMap((g) => g.items).find((i) => i.key === item.under)
    : undefined
  type Step = {
    label: string
    to?: string
    search?: Record<string, unknown>
  }
  const steps: Step[] = [
    ...(parent
      ? [{ label: t(`nav.${parent.key}`), ...listView(parent.path) }]
      : []),
    item
      ? {
          label: t(`nav.${item.key}`),
          // The list as it was left, filters and all.
          ...(crumbs.length > 0 || item.path !== pathname
            ? listView(item.path)
            : {}),
        }
      : { label: t("notFound.title") },
    ...crumbs,
  ]
  // On a sidebar page itself the page's own title says where you are:
  // the header would only repeat it.
  if (steps.length === 1 && (!item || item.path === pathname)) return null
  // One step up: the last step before the current page that leads
  // somewhere.
  const up = [...steps.slice(0, -1)].reverse().find((s) => s.to)
  // Long trails keep the first and the last two.
  const shown =
    steps.length > 4
      ? [steps[0], null, ...steps.slice(-2)]
      : (steps as (Step | null)[])
  return (
    <div className="flex min-w-0 items-center gap-2">
      {up?.to && (
        <Tooltip>
          <TooltipTrigger asChild>
            <Button
              variant="ghost"
              size="icon"
              className={cn("-ml-1", HEADER_ICON)}
              asChild
            >
              <Link
                to={up.to}
                search={up.search ?? {}}
                aria-label={t("shell.back", { to: up.label })}
              >
                <ChevronLeft />
              </Link>
            </Button>
          </TooltipTrigger>
          <TooltipContent>{t("shell.back", { to: up.label })}</TooltipContent>
        </Tooltip>
      )}
      <Breadcrumb className="min-w-0">
        <BreadcrumbList className="flex-nowrap">
          {shown.map((s, i) => {
            const last = i === shown.length - 1
            return (
              <BreadcrumbItem
                key={i}
                // On narrow screens only the current page shows.
                className={last ? "min-w-0" : "hidden md:inline-flex"}
              >
                {s === null ? (
                  <BreadcrumbEllipsis />
                ) : last || !s.to ? (
                  <BreadcrumbPage className="truncate font-medium">
                    {s.label}
                  </BreadcrumbPage>
                ) : (
                  <BreadcrumbLink asChild>
                    <Link to={s.to} search={s.search ?? {}}>
                      {s.label}
                    </Link>
                  </BreadcrumbLink>
                )}
                {!last && (
                  <BreadcrumbSeparator className="hidden text-muted-foreground/50 md:block">
                    /
                  </BreadcrumbSeparator>
                )}
              </BreadcrumbItem>
            )
          })}
        </BreadcrumbList>
      </Breadcrumb>
    </div>
  )
}

/**
 * The account the signed-in person pays from, as a soft chip: on the
 * platform an admin's own account, in the portal the account this tab
 * acts in. Its balance when prepaid; what it has spent when postpaid.
 * Opens that account's figures in a dialog: everyone sees their own,
 * whatever their role lets them see of other accounts.
 */
function Balance() {
  const { t, i18n } = useTranslation()
  const own = useQuery(myAccountQuery).data
  const [open, setOpen] = useState(false)
  if (!own) return null
  const prepaid = own.billing === "prepaid"
  const amount = prepaid ? own.balance : own.spent
  return (
    <>
      <Tooltip>
        <TooltipTrigger asChild>
          <button
            type="button"
            onClick={() => setOpen(true)}
            className={cn(
              "ml-1 inline-flex h-8 items-center rounded-md bg-muted px-2.5 text-sm tabular-nums transition-colors hover:bg-accent",
              prepaid && own.balance <= 0 && "text-destructive"
            )}
          >
            {money(amount, i18n.language)}
          </button>
        </TooltipTrigger>
        <TooltipContent>
          {t(prepaid ? "shell.balanceHint" : "shell.spentHint", {
            account: own.name,
          })}
        </TooltipContent>
      </Tooltip>
      {open && <MyAccountDialog account={own} onOpenChange={setOpen} />}
    </>
  )
}
