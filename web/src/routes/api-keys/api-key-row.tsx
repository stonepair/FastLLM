/** One API key's row in the API key list. */

import { useMutation } from "@tanstack/react-query"
import { Eye, MoreHorizontal, Pencil, Power, Trash2 } from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { regenerateApiKey, apiKeySecret, updateApiKey } from "@/api/api-keys"
import type { ApiKey, Group, User } from "@/api/types"
import { useCanWrite } from "@/app/can"
import { RateLimitCell } from "@/components/rate-limit-cell"
import { onlyBelow, showFrom, stickyEnd } from "@/components/responsive"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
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
import { errorText } from "@/i18n/errors"
import { percent, relativeTime, usd } from "@/lib/format"
import { cn } from "@/lib/utils"
import { CopySecret } from "./copy-secret"
import { ApiKeyConnectDialog } from "./api-key-connect-dialog"
import { ApiKeyGroupsCell } from "./api-key-groups-cell"
import { statusOf } from "./api-key-status"
import { PeriodCell } from "@/components/period-cell"
import { SpendBar } from "@/components/spend-bar"
import { StatusBadge } from "./status-badge"

export function ApiKeyRow({
  apiKey: tk,
  now,
  groups,
  allGroups,
  user,
  onOpen,
  onEdit,
  onDelete,
  picked,
  onPick,
}: {
  apiKey: ApiKey
  now: number
  groups: Group[]
  allGroups: Group[]
  user?: User
  onOpen: (tk: ApiKey) => void
  onEdit: (tk: ApiKey) => void
  onDelete: (tk: ApiKey) => void
  picked: boolean
  onPick: (on: boolean) => void
}) {
  const { t, i18n } = useTranslation()
  const canWrite = useCanWrite("api_keys")
  const toggle = useMutation({
    mutationFn: (enabled: boolean) => updateApiKey(tk.id, { enabled }),
    onSuccess: (saved) => {
      toast.success(
        t(saved.enabled ? "apiKeys.enabledToast" : "apiKeys.disabledToast", {
          name: saved.name,
        })
      )
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  const lang = i18n.language
  const status = statusOf(tk, now)
  const muted = status === "disabled" || status === "expired"
  const u = tk.usage

  return (
    <TableRow
      data-state={picked ? "selected" : undefined}
      className={cn("cursor-pointer", muted && "text-muted-foreground")}
      onClick={(event) => {
        const target = event.target
        if (
          target instanceof Element &&
          event.currentTarget.contains(target) &&
          !target.closest("[data-row-action]")
        ) {
          onOpen(tk)
        }
      }}
    >
      {canWrite && (
        <TableCell className="pr-0" onClick={(e) => e.stopPropagation()}>
          <Checkbox
            aria-label={t("apiKeys.bulk.pick", { name: tk.name })}
            checked={picked}
            onCheckedChange={(v) => onPick(v === true)}
          />
        </TableCell>
      )}
      <TableCell>
        <div className="flex min-w-0 flex-col">
          <span
            className={cn("truncate font-medium", !muted && "text-foreground")}
          >
            {tk.name}
          </span>
          <span className="flex items-center gap-2 text-xs text-muted-foreground">
            <span className="flex items-center gap-0.5">
              <span className="font-mono">{tk.hint}</span>
              {canWrite && (
                <CopySecret
                  name={tk.name}
                  copyable={tk.copyable}
                  fetch={() => apiKeySecret(tk.id)}
                  regenerate={() => regenerateApiKey(tk.id)}
                />
              )}
            </span>
            {status !== "expired" && tk.expires_at !== null && (
              <span>
                {t("apiKeys.expires", {
                  when: relativeTime(tk.expires_at * 1000, lang, now),
                })}
              </span>
            )}
          </span>
          {/* The hidden Status column. */}
          <span className={cn("mt-1", onlyBelow("sm"))}>
            <StatusBadge status={status} />
          </span>
        </div>
      </TableCell>
      <TableCell className={showFrom("sm")}>
        <StatusBadge status={status} />
      </TableCell>
      <TableCell
        className={showFrom("md")}
        onClick={(e) => e.stopPropagation()}
      >
        <ApiKeyGroupsCell
          apiKey={tk}
          groups={groups}
          all={allGroups}
          account={user}
          canWrite={canWrite}
        />
      </TableCell>
      <TableCell className={showFrom("lg")}>
        <div className="flex flex-col gap-0.5">
          <span className="flex items-center gap-1.5 text-sm">
            {user?.name ?? `#${tk.user_id}`}
            {user?.admin && (
              <Badge variant="secondary" className="h-4 px-1 text-[10px]">
                {t("apiKeys.adminAccount")}
              </Badge>
            )}
          </span>
          <span className="text-xs text-muted-foreground tabular-nums">
            {tk.spend_limit !== null
              ? t("apiKeys.spentOf", {
                  spent: usd(tk.spent, lang),
                  limit: usd(tk.spend_limit, lang),
                })
              : t("apiKeys.spent", { spent: usd(tk.spent, lang) })}
          </span>
          {tk.spend_limit !== null && (
            <SpendBar spent={tk.spent} limit={tk.spend_limit} />
          )}
          {tk.period !== null && (
            <span className="mt-1">
              <PeriodCell account={tk} now={now} />
            </span>
          )}
        </div>
      </TableCell>
      <TableCell className={showFrom("2xl")}>
        <RateLimitCell
          rpm={tk.rpm_limit}
          tpm={tk.tpm_limit}
          now={tk.rate_now}
        />
      </TableCell>
      <TableCell className={showFrom("lg")}>
        {u.requests === 0 ? (
          <span className="text-sm text-muted-foreground">
            {t("apiKeys.idle")}
          </span>
        ) : (
          <div className="flex flex-col gap-0.5 tabular-nums">
            <span className="text-sm">
              {t("apiKeys.requests", { count: u.requests })}
              <span className="text-muted-foreground">
                {" · "}
                {usd(u.cost, lang)}
              </span>
            </span>
            <span
              className={cn(
                "text-xs text-muted-foreground",
                u.failed / u.requests > 0.05 && "text-destructive"
              )}
            >
              {t("apiKeys.failRate", { rate: percent(u.failed, u.requests) })}
            </span>
          </div>
        )}
      </TableCell>
      <TableCell className={showFrom("xl")}>
        <span className="text-sm text-muted-foreground">
          {tk.last_used_at === null
            ? t("apiKeys.never")
            : relativeTime(tk.last_used_at * 1000, lang, now)}
        </span>
      </TableCell>
      <TableCell
        onClick={(e) => e.stopPropagation()}
        className={showFrom("sm")}
      >
        <Switch
          checked={tk.enabled}
          disabled={toggle.isPending || !canWrite}
          onCheckedChange={(on) => toggle.mutate(on)}
          aria-label={t(tk.enabled ? "apiKeys.disable" : "apiKeys.enable")}
        />
      </TableCell>
      <TableCell data-row-action className={stickyEnd}>
        <div className="flex items-center justify-end gap-1">
          <ApiKeyConnectDialog apiKey={tk} canReadSecret={canWrite} />
          {/* Details for everyone; changes for those who may make them. */}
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
                <DropdownMenuItem onSelect={() => onOpen(tk)}>
                  <Eye />
                  {t("common.details")}
                </DropdownMenuItem>
                {canWrite && (
                  <>
                    <DropdownMenuItem onSelect={() => onEdit(tk)}>
                      <Pencil />
                      {t("apiKeys.edit")}
                    </DropdownMenuItem>
                    {/* The switch's column is hidden on narrow screens. */}
                    <DropdownMenuItem
                      className={onlyBelow("sm")}
                      disabled={toggle.isPending}
                      onSelect={() => toggle.mutate(!tk.enabled)}
                    >
                      <Power />
                      {t(tk.enabled ? "apiKeys.disable" : "apiKeys.enable")}
                    </DropdownMenuItem>
                  </>
                )}
              </DropdownMenuGroup>
              {canWrite && (
                <>
                  <DropdownMenuSeparator />
                  <DropdownMenuGroup>
                    <DropdownMenuItem
                      variant="destructive"
                      onSelect={() => onDelete(tk)}
                    >
                      <Trash2 />
                      {t("common.delete")}
                    </DropdownMenuItem>
                  </DropdownMenuGroup>
                </>
              )}
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
      </TableCell>
    </TableRow>
  )
}
