/** One account's row in the account list, with its groups and owners. */

import { useState } from "react"
import { useMutation } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import {
  ChevronRight,
  Layers,
  MoreHorizontal,
  Pencil,
  Trash2,
  Wallet,
} from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { updateUser } from "@/api/accounts"
import type { Group, User } from "@/api/types"
import { useCanWrite } from "@/app/can"
import { AccountKindTile, MemberCount } from "@/components/account-kind"
import { RateLimitCell } from "@/components/rate-limit-cell"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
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
import { Switch } from "@/components/ui/switch"
import { TableCell, TableRow } from "@/components/ui/table"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { errorText } from "@/i18n/errors"
import { usd } from "@/lib/format"
import { balanceAlarming, balanceText } from "@/lib/balance"
import { cn } from "@/lib/utils"
import { inlineFrom, showFrom, stickyEnd } from "@/components/responsive"
import { RatioBadge } from "@/components/ratio-badge"
import { PeriodCell } from "@/components/period-cell"
import { GroupModelsTag } from "@/routes/groups/group-models"

export function AccountRow({
  account: u,
  groups,
  now,
  onOpen,
  onEdit,
  onTopUp,
  onDelete,
}: {
  account: User
  /** Every group, by id, to name the account's. */
  groups: Map<number, Group>
  now: number
  onOpen: (u: User) => void
  onEdit: (u: User) => void
  onTopUp: (u: User) => void
  onDelete: (u: User) => void
}) {
  const { t, i18n } = useTranslation()
  const canWrite = useCanWrite("accounts")
  const lang = i18n.language
  const toggle = useMutation({
    mutationFn: (enabled: boolean) => updateUser(u.id, { enabled }),
    onSuccess: (saved) => {
      toast.success(
        t(saved.enabled ? "accounts.enabledToast" : "accounts.disabledToast", {
          name: saved.name,
        })
      )
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  const prepaid = u.billing === "prepaid"
  const unlimited = !prepaid && u.period_quota === null && u.quota === null

  return (
    <TableRow
      className={cn("cursor-pointer", !u.enabled && "text-muted-foreground")}
      onClick={() => onOpen(u)}
    >
      <TableCell>
        <div className="flex min-w-0 items-center gap-3">
          <AccountKindTile kind={u.kind} />
          <div className="flex min-w-0 flex-col">
            <span
              className={cn(
                "flex items-center gap-2 truncate font-medium",
                u.enabled && "text-foreground"
              )}
            >
              {u.name}
              {u.admin ? (
                <Badge variant="secondary">{t("apiKeys.adminAccount")}</Badge>
              ) : (
                <MemberCount
                  kind={u.kind}
                  members={u.members}
                  limit={u.member_limit}
                />
              )}
              {!u.enabled && (
                <Badge variant="outline" className="text-muted-foreground">
                  {t("accounts.disabled")}
                </Badge>
              )}
            </span>
            <span className="flex max-w-44 items-center gap-1.5 truncate text-xs text-muted-foreground @xl/main:max-w-72">
              <OwnerLine account={u} />
              {u.remark && (
                <>
                  <span aria-hidden>·</span>
                  <span className="truncate">{u.remark}</span>
                </>
              )}
            </span>
          </div>
        </div>
      </TableCell>
      <TableCell className={showFrom("lg")}>
        <div className="flex items-center gap-1.5">
          <Badge variant="outline">
            {t(prepaid ? "accounts.prepaid" : "accounts.postpaid")}
          </Badge>
          {unlimited && (
            <Tooltip>
              <TooltipTrigger asChild>
                <Badge
                  variant="outline"
                  className="border-0 tone-warning ring-1 ring-inset"
                >
                  {t("accounts.unlimited")}
                </Badge>
              </TooltipTrigger>
              <TooltipContent className="max-w-xs">
                {t("accounts.unlimitedHint")}
              </TooltipContent>
            </Tooltip>
          )}
        </div>
      </TableCell>
      <TableCell
        onClick={(e) => e.stopPropagation()}
        className={showFrom("xl")}
      >
        <AccountGroupsCell account={u} groups={groups} />
      </TableCell>
      <TableCell className="text-right tabular-nums">
        <span
          className={cn(
            "text-sm",
            balanceAlarming(u.balance, u.billing)
              ? "text-destructive"
              : prepaid || u.balance !== 0
                ? "text-foreground"
                : "text-muted-foreground"
          )}
        >
          {balanceText(t, u.balance, u.billing, lang)}
        </span>
      </TableCell>
      <TableCell className={showFrom("xl")}>
        <PeriodCell account={u} now={now} />
      </TableCell>
      <TableCell
        className={cn("text-right text-sm tabular-nums", showFrom("md"))}
      >
        {usd(u.spent, lang)}
        {u.quota !== null && (
          <span className="text-muted-foreground"> / {usd(u.quota, lang)}</span>
        )}
      </TableCell>
      <TableCell
        className={cn("text-right text-sm tabular-nums", showFrom("2xl"))}
      >
        {t("accounts.apiKeyCount", { count: u.api_keys })}
      </TableCell>
      <TableCell className={showFrom("2xl")}>
        <RateLimitCell rpm={u.rpm_limit} tpm={u.tpm_limit} now={u.rate_now} />
      </TableCell>
      <TableCell
        onClick={(e) => e.stopPropagation()}
        className={showFrom("sm")}
      >
        <Switch
          checked={u.enabled}
          disabled={toggle.isPending || !canWrite}
          onCheckedChange={(on) => toggle.mutate(on)}
          aria-label={t(u.enabled ? "accounts.disable" : "accounts.enable")}
        />
      </TableCell>
      <TableCell onClick={(e) => e.stopPropagation()} className={stickyEnd}>
        <div className="flex items-center justify-end gap-1">
          {canWrite && (
            <Button
              variant="ghost"
              size="sm"
              className={inlineFrom("md")}
              onClick={() => onTopUp(u)}
              aria-label={t("accounts.topUp")}
            >
              <Wallet data-icon="inline-start" />
              {t("accounts.topUp")}
            </Button>
          )}
          {canWrite && (
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <Button
                  variant="ghost"
                  size="icon-sm"
                  aria-label={t("upstreams.actions")}
                >
                  <MoreHorizontal />
                </Button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end">
                <DropdownMenuGroup>
                  <DropdownMenuItem onSelect={() => onEdit(u)}>
                    <Pencil />
                    {t("accounts.edit")}
                  </DropdownMenuItem>
                  <DropdownMenuItem onSelect={() => onTopUp(u)}>
                    <Wallet />
                    {t("accounts.topUp")}
                  </DropdownMenuItem>
                </DropdownMenuGroup>
                <DropdownMenuSeparator />
                <DropdownMenuGroup>
                  <DropdownMenuItem
                    variant="destructive"
                    onSelect={() => onDelete(u)}
                  >
                    <Trash2 />
                    {t("common.delete")}
                  </DropdownMenuItem>
                </DropdownMenuGroup>
              </DropdownMenuContent>
            </DropdownMenu>
          )}
        </div>
      </TableCell>
    </TableRow>
  )
}

/**
 * The groups an account's API keys may use, as a count; a click lists
 * them all with their multipliers. Groups
 * decide which upstreams and prices an account gets, so they are worth
 * a look from the list.
 */
function AccountGroupsCell({
  account,
  groups,
}: {
  account: User
  groups: Map<number, Group>
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const mine = account.groups
    .map((id) => groups.get(id))
    .filter((g): g is Group => g !== undefined)
  // An admin's own account may use every group.
  if (account.admin)
    return (
      <span className="text-sm text-muted-foreground">
        {t("accounts.groupsAll")}
      </span>
    )
  if (mine.length === 0)
    return (
      <span className="text-sm text-warning">{t("accounts.groupsNone")}</span>
    )
  return (
    <>
      <button
        type="button"
        className="inline-flex h-6 items-center gap-1 rounded-md bg-muted px-1.5 text-xs font-medium tabular-nums hover:bg-muted/70 focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none"
        aria-label={t("accounts.groupsOpen", {
          name: account.name,
          count: mine.length,
        })}
        onClick={() => setOpen(true)}
      >
        <Layers className="size-3.5 shrink-0 text-muted-foreground" />
        <span className="text-muted-foreground">×</span>
        {mine.length}
      </button>
      {open && (
        <Dialog open onOpenChange={setOpen}>
          <DialogContent className="sm:max-w-md">
            <DialogHeader>
              <DialogTitle>
                {t("accounts.groupsTitle", { name: account.name })}
              </DialogTitle>
              <DialogDescription>
                {t("accounts.groupsHintList")}
              </DialogDescription>
            </DialogHeader>
            <ul className="-mx-1 flex flex-col">
              {mine.map((g) => (
                <li key={g.id}>
                  <Link
                    to="/groups/$id"
                    params={{ id: g.sid }}
                    className="flex items-center gap-3 rounded-md px-2 py-2.5 hover:bg-muted"
                  >
                    <GroupModelsTag id={g.id} name={g.name} />
                    <span className="min-w-0 flex-1 truncate text-sm text-muted-foreground">
                      {g.description ||
                        t("groups.upstreamCount", {
                          count: g.upstreams.length,
                        })}
                    </span>
                    <RatioBadge ppm={g.price_ratio} />
                    <ChevronRight className="size-4 text-muted-foreground" />
                  </Link>
                </li>
              ))}
            </ul>
          </DialogContent>
        </Dialog>
      )}
    </>
  )
}

/**
 * Who signs in to an account, under its name: a personal account's one
 * login, a team's owner (and how many more owners).
 */
function OwnerLine({ account: u }: { account: User }) {
  const { t } = useTranslation()
  // An admin's own account: billed for their API keys, nobody signs in.
  if (u.admin)
    return (
      <span className="truncate">
        {t("accounts.adminOf")}
        <span className="ml-1 font-mono text-foreground/80">
          {u.admin.username}
        </span>
        {t("accounts.adminOfTail")}
      </span>
    )
  const [first, ...rest] = u.owners
  if (!first) return null
  return (
    <span className="truncate">
      {t(u.kind === "team" ? "accounts.ownerIs" : "accounts.loginIs")}
      <span className="ml-1 font-mono text-foreground/80">{first}</span>
      {rest.length > 0 && (
        <span className="ml-1">
          {t("accounts.moreOwners", { count: rest.length })}
        </span>
      )}
    </span>
  )
}
