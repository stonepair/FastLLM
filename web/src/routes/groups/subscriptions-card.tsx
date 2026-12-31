/**
 * A group's scheduled subscriptions to supplier groups and their latest run
 * results. You can run a subscription immediately, change its frequency,
 * pause it or stop it.
 */

import { useState } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import {
  CircleAlert,
  MoreHorizontal,
  Pause,
  Play,
  RefreshCw,
  Trash2,
} from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import {
  INTERVALS,
  deleteSubscription,
  runSubscription,
  subscriptionsQuery,
  updateSubscription,
} from "@/api/subscriptions"
import type { Group, Subscription } from "@/api/types"
import { useCanWrite } from "@/app/can"
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { Spinner } from "@/components/ui/spinner"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { errorText } from "@/i18n/errors"
import { relativeTime } from "@/lib/format"

/** Shown only when the group follows something. */
export function SubscriptionsCard({ group }: { group: Group }) {
  const { t } = useTranslation()
  const list = useQuery(subscriptionsQuery(group.id))
  const [stopping, setStopping] = useState<Subscription | null>(null)
  if (!list.data || list.data.length === 0) return null
  return (
    <Card>
      <CardHeader>
        <CardTitle>{t("subscriptions.title")}</CardTitle>
      </CardHeader>
      <CardContent>
        <ul className="divide-y rounded-panel border">
          {list.data.map((s) => (
            <Row key={s.id} sub={s} onStop={() => setStopping(s)} />
          ))}
        </ul>
      </CardContent>
      <StopDialog sub={stopping} onClose={() => setStopping(null)} />
    </Card>
  )
}

function Row({ sub: s, onStop }: { sub: Subscription; onStop: () => void }) {
  const { t, i18n } = useTranslation()
  const canWrite = useCanWrite("upstreams")
  const when = (secs: number) => relativeTime(secs * 1000, i18n.language)
  const fail = (e: Error) => toast.error(errorText(t, e))
  const run = useMutation({
    mutationFn: () => runSubscription(s.id),
    onSuccess: (r) => {
      if (r.error) toast.error(r.error)
      else if (r.created + r.updated + r.gone === 0)
        toast.success(t("subscriptions.upToDate"))
      else
        toast.success(
          t("subscriptions.ran", {
            created: r.created,
            updated: r.updated,
            gone: r.gone,
          })
        )
    },
    onError: fail,
  })
  const update = useMutation({
    mutationFn: (body: { interval_secs?: number; enabled?: boolean }) =>
      updateSubscription(s.id, body),
    onError: fail,
  })
  const state = !s.enabled
    ? t("subscriptions.paused")
    : s.stopped
      ? t("subscriptions.stopped")
      : t("subscriptions.next", { when: when(s.next_run_at) })

  return (
    <li className="flex items-center gap-3 px-3 py-2.5">
      <RefreshCw
        className="size-4 shrink-0 text-muted-foreground"
        aria-hidden
      />
      <span className="flex min-w-0 flex-1 flex-col">
        <span className="flex min-w-0 items-center gap-2 text-sm font-medium">
          <span className="truncate">
            {t("subscriptions.source", {
              supplier: s.supplier_name,
              group: s.remote_group_name,
            })}
          </span>
          <Badge variant="outline" className="shrink-0 font-normal">
            {t(`supplierSync.every.${s.interval_secs}`, {
              defaultValue: t("subscriptions.everySecs", {
                secs: s.interval_secs,
              }),
            })}
          </Badge>
          {s.last_error && (
            <Tooltip>
              <TooltipTrigger asChild>
                <CircleAlert
                  className="size-4 shrink-0 text-destructive"
                  aria-label={t("subscriptions.failing")}
                />
              </TooltipTrigger>
              <TooltipContent className="max-w-80">
                {s.last_error}
              </TooltipContent>
            </Tooltip>
          )}
        </span>
        <span className="truncate text-xs text-muted-foreground">
          {s.last_run_at === null
            ? t("subscriptions.neverRan")
            : t("subscriptions.lastRan", { when: when(s.last_run_at) })}
          {" · "}
          {state}
        </span>
      </span>
      {canWrite && (
        <span className="flex shrink-0 items-center gap-1">
          <Button
            variant="outline"
            size="sm"
            disabled={!s.enabled || run.isPending}
            onClick={() => run.mutate()}
          >
            {run.isPending ? (
              <Spinner data-icon="inline-start" />
            ) : (
              <RefreshCw data-icon="inline-start" />
            )}
            {t("subscriptions.runNow")}
          </Button>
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
            <DropdownMenuContent align="end" className="w-48">
              <DropdownMenuGroup>
                <DropdownMenuLabel>
                  {t("supplierSync.interval")}
                </DropdownMenuLabel>
                <DropdownMenuRadioGroup
                  value={String(s.interval_secs)}
                  onValueChange={(v) =>
                    update.mutate({ interval_secs: Number(v) })
                  }
                >
                  {INTERVALS.map((secs) => (
                    <DropdownMenuRadioItem key={secs} value={String(secs)}>
                      {t(`supplierSync.every.${secs}`)}
                    </DropdownMenuRadioItem>
                  ))}
                </DropdownMenuRadioGroup>
              </DropdownMenuGroup>
              <DropdownMenuSeparator />
              <DropdownMenuGroup>
                <DropdownMenuItem
                  onSelect={() => update.mutate({ enabled: !s.enabled })}
                >
                  {s.enabled ? <Pause /> : <Play />}
                  {t(
                    s.enabled ? "subscriptions.pause" : "subscriptions.resume"
                  )}
                </DropdownMenuItem>
                <DropdownMenuItem variant="destructive" onSelect={onStop}>
                  <Trash2 />
                  {t("subscriptions.unfollow")}
                </DropdownMenuItem>
              </DropdownMenuGroup>
            </DropdownMenuContent>
          </DropdownMenu>
        </span>
      )}
    </li>
  )
}

function StopDialog({
  sub,
  onClose,
}: {
  sub: Subscription | null
  onClose: () => void
}) {
  const { t } = useTranslation()
  const remove = useMutation({
    mutationFn: (s: Subscription) => deleteSubscription(s.id),
    onSuccess: () => onClose(),
    onError: (e) => toast.error(errorText(t, e)),
  })
  return (
    <AlertDialog open={sub !== null} onOpenChange={(o) => !o && onClose()}>
      <AlertDialogContent size="sm">
        <AlertDialogHeader>
          <AlertDialogTitle>
            {t("subscriptions.unfollowTitle", {
              group: sub?.remote_group_name ?? "",
            })}
          </AlertDialogTitle>
          <AlertDialogDescription>
            {t("subscriptions.unfollowDescription")}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            disabled={remove.isPending}
            onClick={(e) => {
              e.preventDefault()
              if (sub) remove.mutate(sub)
            }}
          >
            {remove.isPending && <Spinner data-icon="inline-start" />}
            {t("subscriptions.unfollow")}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}
