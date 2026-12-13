/**
 * The order controls of the group page's upstreams card: which order the
 * list shows, and for one model, giving it an order of its own or sending
 * it back to the group's. Each change is saved at once, like moving an
 * upstream with its level and tier badges.
 */

import { useState } from "react"
import { useMutation } from "@tanstack/react-query"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { updateGroup } from "@/api/groups"
import type { Group, Upstream, UpdateGroupRequest } from "@/api/types"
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
import { Spinner } from "@/components/ui/spinner"
import { errorText } from "@/i18n/errors"
import { modelOrder } from "@/routes/upstreams/order"
import { placeChange } from "./model-order"
import { WEIGHT } from "./tiers"

/** Saves a change to the group's order, saying so or what went wrong. */
function useOrderChange(group: Group, done?: string) {
  const { t } = useTranslation()
  return useMutation({
    mutationFn: (body: UpdateGroupRequest) => updateGroup(group.id, body),
    onSuccess: () => done && toast.success(done),
    onError: (e) => toast.error(errorText(t, e)),
  })
}

/** What the shown order means, and for one model the switch between its
 * own order and the group's. */
export function OrderBar({
  group: g,
  upstreams,
  model,
  canWrite,
}: {
  group: Group
  upstreams: Upstream[]
  /** The model whose order the list shows; `null` for the group's. */
  model: string | null
  canWrite: boolean
}) {
  const { t } = useTranslation()
  const own = model !== null && g.model_orders.some((o) => o.model === model)
  const [resetting, setResetting] = useState(false)
  const change = useOrderChange(
    g,
    model
      ? t(own ? "groupDetail.orderResetDone" : "groupDetail.orderOwnDone", {
          model,
        })
      : undefined
  )
  // A model's own order starts as what it follows now: each upstream
  // serving it at its place in the group's order.
  const makeOwn = (m: string) =>
    change.mutate({
      model_orders: [
        {
          model: m,
          upstreams: modelOrder(upstreams, g, m).members.map((x) => ({
            id: x.upstream.id,
            priority: x.place.priority,
            weight: x.place.weight,
          })),
        },
      ],
    })
  const reset = (m: string) =>
    change.mutate(
      { model_orders: [{ model: m, upstreams: null }] },
      { onSuccess: () => setResetting(false) }
    )
  // Models the group's upstreams serve that have no order of their own.
  const ordered = new Set(g.model_orders.map((o) => o.model))
  const followers = new Set(
    upstreams
      .filter((c) => g.upstreams.some((m) => m.id === c.id))
      .flatMap((c) => c.models.map((x) => x.model))
      .filter((m) => !ordered.has(m))
  ).size

  return (
    <div className="flex flex-wrap items-center gap-x-3 gap-y-2 rounded-md bg-muted/50 px-3 py-2">
      <p className="min-w-0 flex-1 text-sm text-muted-foreground">
        {model === null
          ? t("groupDetail.orderDefault", { count: followers })
          : own
            ? t("groups.form.orderOwnHint", { model })
            : t("groupDetail.orderFollows", { model })}
      </p>
      {canWrite && model !== null && (
        <Button
          variant={own ? "ghost" : "outline"}
          size="sm"
          disabled={change.isPending}
          onClick={() => (own ? setResetting(true) : makeOwn(model))}
        >
          {change.isPending && !resetting && (
            <Spinner data-icon="inline-start" />
          )}
          {t(own ? "groups.form.orderReset" : "groups.form.orderMakeOwn")}
        </Button>
      )}
      <AlertDialog
        open={resetting}
        onOpenChange={(o) => !o && setResetting(false)}
      >
        <AlertDialogContent size="sm">
          <AlertDialogHeader>
            <AlertDialogTitle>
              {t("groupDetail.orderResetTitle", { model: model ?? "" })}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {t("groupDetail.orderResetDescription", { model: model ?? "" })}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
            <AlertDialogAction
              disabled={change.isPending}
              onClick={(e) => {
                // Stays open until saved.
                e.preventDefault()
                if (model) reset(model)
              }}
            >
              {change.isPending && <Spinner data-icon="inline-start" />}
              {t("groups.form.orderReset")}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  )
}

/** Puts an upstream a model's own order leaves out into it: in a new
 * level after every other, at the standard tier, so it takes traffic
 * only once moved up. */
export function PlaceLastButton({
  group: g,
  upstreams,
  model,
  upstream: c,
  levels,
}: {
  group: Group
  upstreams: Upstream[]
  model: string
  upstream: Upstream
  /** The order's priorities, first level first. */
  levels: number[]
}) {
  const { t } = useTranslation()
  const change = useOrderChange(g)
  const last = levels.length ? levels[levels.length - 1] : 0
  return (
    <Button
      variant="ghost"
      size="xs"
      disabled={change.isPending}
      aria-label={t("groupDetail.orderPlaceOne", { name: c.name })}
      onClick={() =>
        change.mutate(
          placeChange(g, upstreams, model, c.id, {
            priority: last - 1,
            weight: WEIGHT.standard,
          })
        )
      }
    >
      {change.isPending && <Spinner data-icon="inline-start" />}
      {t("groups.form.orderPlace")}
    </Button>
  )
}
