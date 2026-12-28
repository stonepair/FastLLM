import { useMemo, useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { Link, useNavigate } from "@tanstack/react-router"
import {
  ArrowDown,
  ArrowUp,
  ArrowUpDown,
  BarChart3,
  IdCard,
  Plus,
  Search,
} from "lucide-react"
import { useTranslation } from "react-i18next"

import { usersQuery } from "@/api/accounts"
import { groupsQuery } from "@/api/groups"
import type { User } from "@/api/types"
import { useCanWrite, useIsPlatformOwner } from "@/app/can"
import { PageHeader } from "@/components/page-header"
import { Pager, usePages } from "@/components/pager"
import { QueryError } from "@/components/query-error"
import { Button } from "@/components/ui/button"
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from "@/components/ui/empty"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { cn } from "@/lib/utils"
import { showFrom, stickyEnd } from "@/components/responsive"
import { FacetFilter } from "@/components/facet-filter"
import { CreateAccountDialog } from "./account-editor"
import { AccountRow } from "./account-row"
import { TopUpDialog, DeleteAccountDialog } from "./account-dialogs"
import { RedeemCodesSection } from "./redeem-codes-section"
import { TopUpPackagesSection } from "./top-up-packages-section"

/** Whether `u` matches the search `f` (lower case; empty for all): its
 * name, remark or an owner's username. */
function matchesSearch(u: User, f: string): boolean {
  return (
    !f ||
    u.name.toLowerCase().includes(f) ||
    (u.remark?.toLowerCase().includes(f) ?? false) ||
    u.owners.some((o) => o.toLowerCase().includes(f))
  )
}

/** The organization filter's value for `u`: its organization's id, or
 * `"none"`. */
function orgKey(u: User): string {
  return u.org ? String(u.org.id) : "none"
}

/**
 * `/users` (personal accounts) and `/teams` (team accounts): the same
 * list, one kind each, so the sidebar has a page for each.
 */
export function AccountsPage({
  kind = "personal",
  creating = false,
}: {
  kind?: "personal" | "team"
  creating?: boolean
}) {
  const { t } = useTranslation()
  const canWrite = useCanWrite("accounts")
  const isOwner = useIsPlatformOwner()
  const [walletPanel, setWalletPanel] = useState<"codes" | "packages" | null>(
    null
  )
  const users = useQuery(usersQuery)
  const allGroups = useQuery(groupsQuery)
  const groupsById = useMemo(
    () => new Map((allGroups.data ?? []).map((g) => [g.id, g])),
    [allGroups.data]
  )
  const navigate = useNavigate()
  const [q, setQ] = useState("")
  // Organization ids as strings, `"none"` for teams in none; empty for all.
  const [orgs, setOrgs] = useState<Set<string>>(new Set())
  // Lifetime spend, most first or least first; `null` keeps the list's
  // own order (by name).
  const [spentOrder, setSpentOrder] = useState<"desc" | "asc" | null>(null)
  const [topping, setTopping] = useState<User | null>(null)
  const [deleting, setDeleting] = useState<User | null>(null)
  const now = users.dataUpdatedAt

  const all = useMemo(() => users.data ?? [], [users.data])
  const shown = useMemo(() => {
    const f = q.trim().toLowerCase()
    const found = all.filter(
      (u) =>
        u.kind === kind &&
        (orgs.size === 0 || orgs.has(orgKey(u))) &&
        matchesSearch(u, f)
    )
    if (spentOrder === null) return found
    const sign = spentOrder === "desc" ? -1 : 1
    return [...found].sort((a, b) => sign * (a.spent - b.spent))
  }, [all, q, kind, orgs, spentOrder])
  // Teams only: each organization, and "none", with how many teams the
  // search leaves in it. Organizations with no team are left out.
  const orgOptions = useMemo(() => {
    if (kind !== "team") return []
    const f = q.trim().toLowerCase()
    const n = new Map<string, number>()
    for (const u of all)
      if (u.kind === "team" && matchesSearch(u, f))
        n.set(orgKey(u), (n.get(orgKey(u)) ?? 0) + 1)
    const names = new Map<string, string>()
    for (const u of all)
      if (u.kind === "team" && u.org) names.set(String(u.org.id), u.org.name)
    const options = [...names]
      .sort((a, b) => a[1].localeCompare(b[1]))
      .map(([id, name]) => ({ value: id, label: name, count: n.get(id) ?? 0 }))
    if (all.some((u) => u.kind === "team" && !u.org))
      options.push({
        value: "none",
        label: t("accounts.filter.noOrg"),
        count: n.get("none") ?? 0,
      })
    return options
  }, [all, kind, q, t])
  // Most first, then least first, then back to the list's order.
  const nextSpentOrder = () =>
    setSpentOrder((o) => (o === null ? "desc" : o === "desc" ? "asc" : null))
  const SpentIcon =
    spentOrder === "desc"
      ? ArrowDown
      : spentOrder === "asc"
        ? ArrowUp
        : ArrowUpDown

  const open = (u: User) =>
    void navigate({ to: "/users/$id", params: { id: u.sid } })
  const edit = (u: User) =>
    void navigate({
      to: "/users/$id",
      params: { id: u.sid },
      search: { edit: "1" },
    })
  const setCreating = (open: boolean) =>
    void navigate({
      to: kind === "team" ? "/teams" : "/users",
      search: open ? { create: "1" } : {},
      replace: true,
      resetScroll: false,
    })
  const create = (
    <Button onClick={() => setCreating(true)}>
      <Plus data-icon="inline-start" />
      {t(kind === "team" ? "accounts.createTeam" : "accounts.create")}
    </Button>
  )
  const page = usePages(shown, `accounts-${kind}`)
  const mine = all.filter((u) => u.kind === kind)

  return (
    <div className="flex flex-col gap-6">
      <PageHeader
        title={t(kind === "team" ? "nav.teams" : "nav.users")}
        description={t(
          kind === "team" ? "accounts.descriptionTeams" : "accounts.description"
        )}
        actions={
          <>
            <Button variant="outline" asChild>
              <Link to="/reports">
                <BarChart3 data-icon="inline-start" />
                {t("accounts.monthly")}
              </Link>
            </Button>
            {kind === "personal" && canWrite && (
              <Button variant="outline" asChild>
                <Link to="/payments">{t("nav.payments")}</Link>
              </Button>
            )}
            {kind === "personal" && isOwner && (
              <>
                <Button
                  variant="outline"
                  aria-expanded={walletPanel === "codes"}
                  onClick={() =>
                    setWalletPanel(walletPanel === "codes" ? null : "codes")
                  }
                >
                  {t("wallet.codes")}
                </Button>
                <Button
                  variant="outline"
                  aria-expanded={walletPanel === "packages"}
                  onClick={() =>
                    setWalletPanel(
                      walletPanel === "packages" ? null : "packages"
                    )
                  }
                >
                  {t("wallet.packages")}
                </Button>
              </>
            )}
            {all.length > 0 && canWrite && create}
          </>
        }
      />
      {kind === "personal" && isOwner && walletPanel === "codes" && (
        <RedeemCodesSection />
      )}
      {kind === "personal" && isOwner && walletPanel === "packages" && (
        <TopUpPackagesSection />
      )}
      {users.error ? (
        <QueryError error={users.error} retry={users.refetch} />
      ) : users.isPending ? (
        <div className="flex flex-col gap-2">
          {[0, 1, 2].map((i) => (
            <Skeleton key={i} className="h-14 w-full" />
          ))}
        </div>
      ) : mine.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <IdCard />
            </EmptyMedia>
            <EmptyTitle>
              {t(
                kind === "team" ? "accounts.emptyTeams" : "accounts.emptyTitle"
              )}
            </EmptyTitle>
            <EmptyDescription>
              {t(
                kind === "team"
                  ? "accounts.emptyTeamsDescription"
                  : "accounts.emptyDescription"
              )}
            </EmptyDescription>
          </EmptyHeader>
          <EmptyContent>{canWrite && create}</EmptyContent>
        </Empty>
      ) : (
        <div className="flex flex-col gap-3">
          <div className="flex items-center gap-3">
            <div className="relative w-full sm:w-64">
              <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
              <Input
                className="h-8 pl-8"
                placeholder={t("accounts.searchPlaceholder")}
                aria-label={t("common.search")}
                value={q}
                onChange={(e) => setQ(e.target.value)}
              />
            </div>
            {orgOptions.length > 1 && (
              <FacetFilter
                title={t("accounts.filter.org")}
                options={orgOptions}
                selected={orgs}
                onChange={setOrgs}
              />
            )}
          </div>
          <div className="rounded-md border bg-card">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>{t("accounts.col.account")}</TableHead>
                  <TableHead className={showFrom("lg")}>
                    {t("accounts.col.billing")}
                  </TableHead>
                  <TableHead className={showFrom("xl")}>
                    {t("accounts.col.groups")}
                  </TableHead>
                  <TableHead className="text-right">
                    {t("accounts.col.balance")}
                  </TableHead>
                  <TableHead className={showFrom("xl")}>
                    {t("accounts.col.period")}
                  </TableHead>
                  <TableHead
                    className={cn("text-right", showFrom("md"))}
                    aria-sort={
                      spentOrder === "desc"
                        ? "descending"
                        : spentOrder === "asc"
                          ? "ascending"
                          : "none"
                    }
                  >
                    <button
                      type="button"
                      className={cn(
                        "inline-flex items-center gap-1 hover:text-foreground",
                        spentOrder !== null && "text-foreground"
                      )}
                      onClick={nextSpentOrder}
                    >
                      {t("accounts.col.spent")}
                      <SpentIcon
                        className={cn(
                          "size-3.5",
                          spentOrder === null && "opacity-60"
                        )}
                        aria-hidden="true"
                      />
                    </button>
                  </TableHead>
                  <TableHead className={cn("text-right", showFrom("2xl"))}>
                    {t("accounts.col.apiKeys")}
                  </TableHead>
                  <TableHead className={showFrom("2xl")}>
                    {t("accounts.col.rate")}
                  </TableHead>
                  <TableHead className={cn("w-0", showFrom("sm"))}>
                    <span className="sr-only">
                      {t("upstreams.col.enabled")}
                    </span>
                  </TableHead>
                  <TableHead className={cn("w-36", stickyEnd)}>
                    <span className="sr-only">{t("upstreams.actions")}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {shown.length === 0 ? (
                  <TableRow>
                    <TableCell
                      colSpan={10}
                      className="h-24 text-center text-muted-foreground"
                    >
                      {t("accounts.noMatch")}
                    </TableCell>
                  </TableRow>
                ) : (
                  page.rows.map((u) => (
                    <AccountRow
                      key={u.id}
                      account={u}
                      groups={groupsById}
                      now={now}
                      onOpen={open}
                      onEdit={edit}
                      onTopUp={setTopping}
                      onDelete={setDeleting}
                    />
                  ))
                )}
              </TableBody>
            </Table>
          </div>
          <Pager pages={page} />
        </div>
      )}
      {canWrite && creating && (
        <CreateAccountDialog kind={kind} onClose={() => setCreating(false)} />
      )}
      {topping && (
        <TopUpDialog account={topping} onClose={() => setTopping(null)} />
      )}
      <DeleteAccountDialog
        account={deleting}
        onClose={() => setDeleting(null)}
      />
    </div>
  )
}
