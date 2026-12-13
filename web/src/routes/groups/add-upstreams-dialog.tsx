import { useMemo, useState } from "react"
import { useMutation } from "@tanstack/react-query"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { updateGroup } from "@/api/groups"
import type { Upstream, Group } from "@/api/types"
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
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Spinner } from "@/components/ui/spinner"
import { errorText } from "@/i18n/errors"
import { isLive } from "@/routes/upstreams/health"
import { membersOf } from "@/routes/upstreams/order"
import { UpstreamPicker } from "./group-editor"
import { WEIGHT } from "./tiers"

/**
 * Adds upstreams to a group without leaving its page: the upstreams not in
 * it yet, to check. They join the group's first level at the standard
 * tier, sharing its traffic; their order can be changed on the group
 * later. Saved at once.
 */
export function AddUpstreamsDialog({
  group: g,
  upstreams,
  onOpenChange,
}: {
  group: Group
  /** Every upstream. */
  upstreams: Upstream[]
  onOpenChange: (open: boolean) => void
}) {
  const { t } = useTranslation()
  const members = useMemo(() => new Set(g.upstreams.map((m) => m.id)), [g])
  const outside = useMemo(
    () => upstreams.filter((c) => !members.has(c.id)),
    [upstreams, members]
  )
  const [picked, setPicked] = useState<number[]>([])
  // Where the group's traffic starts: its highest live level.
  const top = useMemo(() => {
    const ps = membersOf(upstreams, g.id)
      .filter((m) => isLive(m.upstream))
      .map((m) => m.place.priority)
    return ps.length ? Math.max(...ps) : 0
  }, [upstreams, g.id])
  const add = useMutation({
    mutationFn: () =>
      updateGroup(g.id, {
        add_upstreams: picked.map((id) => ({
          id,
          priority: top,
          weight: WEIGHT.standard,
        })),
      }),
    onSuccess: () => {
      toast.success(
        t("groupDetail.addedUpstreams", { count: picked.length, name: g.name })
      )
      onOpenChange(false)
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  return (
    <Dialog open onOpenChange={onOpenChange}>
      <DialogContent
        className="sm:max-w-2xl"
        // Focus would land on the search box and hide the list on phones.
        onOpenAutoFocus={(e) => e.preventDefault()}
      >
        <DialogHeader>
          <DialogTitle>
            {t("groupDetail.addUpstreamsTitle", { name: g.name })}
          </DialogTitle>
          <DialogDescription>
            {t("groupDetail.addUpstreamsHint")}
          </DialogDescription>
        </DialogHeader>
        <UpstreamPicker
          upstreams={outside}
          value={picked}
          onChange={setPicked}
        />
        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)}>
            {t("common.cancel")}
          </Button>
          <Button
            disabled={picked.length === 0 || add.isPending}
            onClick={() => add.mutate()}
          >
            {add.isPending && <Spinner data-icon="inline-start" />}
            {picked.length > 0
              ? t("groupDetail.addCount", { count: picked.length })
              : t("groupDetail.addUpstreams")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

/** Asks before taking an upstream out of a group. The upstream itself and
 * its other groups are left as they are. */
export function RemoveUpstreamDialog({
  group: g,
  upstream: c,
  onClose,
}: {
  group: Group
  upstream: Upstream | null
  onClose: () => void
}) {
  const { t } = useTranslation()
  const remove = useMutation({
    mutationFn: (ch: Upstream) =>
      updateGroup(g.id, { remove_upstreams: [ch.id] }),
    onSuccess: (_, ch) => {
      toast.success(
        t("groupDetail.removedUpstream", { name: ch.name, group: g.name })
      )
      onClose()
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  // The last upstream: the group then serves nothing.
  const last = c !== null && g.upstreams.length === 1
  return (
    <AlertDialog open={c !== null} onOpenChange={(o) => !o && onClose()}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>
            {t("groupDetail.removeTitle", {
              name: c?.name ?? "",
              group: g.name,
            })}
          </AlertDialogTitle>
          <AlertDialogDescription>
            {t(
              last
                ? "groupDetail.removeLastDescription"
                : "groupDetail.removeDescription"
            )}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            disabled={remove.isPending}
            onClick={(e) => {
              e.preventDefault()
              if (c) remove.mutate(c)
            }}
          >
            {t("groupDetail.remove")}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}
