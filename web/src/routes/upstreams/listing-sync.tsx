import { useState } from "react"
import { useMutation } from "@tanstack/react-query"
import { ChevronRight, Plus, RefreshCw, X } from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import {
  applyListing,
  checkListing,
  deleteUpstreamModel,
} from "@/api/upstreams"
import type { ApplyListing, Upstream } from "@/api/types"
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
import { CopyText } from "@/components/copy-text"
import { VendorIcon } from "@/components/vendor-icon"
import { errorText } from "@/i18n/errors"
import { relativeTime } from "@/lib/format"
import { cn } from "@/lib/utils"
import { vendorOfModel } from "@/lib/vendors"

/** The upstream check: when it ran, and the button to run it. */
export function ListingCheck({
  upstream: c,
  now,
}: {
  upstream: Upstream
  now: number
}) {
  const { t, i18n } = useTranslation()
  const check = useMutation({
    mutationFn: () => checkListing(c.id),
    onSuccess: (ch) => {
      const u = ch.listing
      toast.success(
        u.delisted.length === 0 && u.new_models.length === 0
          ? t("upstreams.listing.unchanged", { count: u.listed })
          : t("upstreams.listing.changed", {
              added: u.new_models.length,
              gone: u.delisted.length,
            })
      )
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  return (
    <div className="flex items-center gap-2">
      {c.listing.checked_at !== null && (
        <span className="text-xs text-muted-foreground">
          {t("upstreams.listing.checkedAt", {
            when: relativeTime(c.listing.checked_at, i18n.language, now),
          })}
        </span>
      )}
      <Button
        variant="outline"
        size="sm"
        disabled={check.isPending}
        onClick={() => check.mutate()}
      >
        {check.isPending ? (
          <Spinner data-icon="inline-start" />
        ) : (
          <RefreshCw data-icon="inline-start" />
        )}
        {t("upstreams.listing.check")}
      </Button>
    </div>
  )
}

/** Models the upstream lists that the upstream does not serve, to add or
 * ignore: a header with the count and the bulk actions, the models when
 * opened. Nothing when there are none. It scrolls with the upstream's
 * models (no scroll area of its own). */
export function NewListedModels({ upstream: c }: { upstream: Upstream }) {
  const { t } = useTranslation()
  const apply = useApply(c.id)
  const [open, setOpen] = useState(false)
  const models = c.listing.new_models
  if (models.length === 0) return null
  return (
    <section className="border-b">
      <div className="flex items-center gap-1 py-1.5 pr-1">
        <Button
          variant="ghost"
          size="sm"
          className="gap-1.5 px-2 font-medium"
          aria-expanded={open}
          onClick={() => setOpen((o) => !o)}
        >
          <ChevronRight
            className={cn("size-4 transition-transform", open && "rotate-90")}
          />
          {t("upstreams.listing.newTitle", { count: models.length })}
        </Button>
        <span className="ml-auto flex gap-1">
          <Button
            variant="ghost"
            size="sm"
            disabled={apply.isPending}
            onClick={() => apply.mutate({ ...NONE, ignore: models })}
          >
            {t("upstreams.listing.ignoreAll")}
          </Button>
          <Button
            variant="outline"
            size="sm"
            disabled={apply.isPending}
            onClick={() => apply.mutate({ ...NONE, add: models })}
          >
            <Plus data-icon="inline-start" />
            {t("upstreams.listing.addAll")}
          </Button>
        </span>
      </div>
      {open && (
        <ul className="divide-y border-t border-dashed pb-1">
          {models.map((m) => (
            <li key={m} className="group flex items-center gap-2.5 px-1 py-1.5">
              <VendorIcon name={m} vendor={vendorOfModel(m)} size="sm" />
              <span className="flex min-w-0 flex-1 items-center gap-1.5">
                <span className="truncate font-mono text-sm text-muted-foreground">
                  {m}
                </span>
                <CopyText text={m} label={t("common.copyModel")} />
              </span>
              <Button
                variant="ghost"
                size="sm"
                disabled={apply.isPending}
                onClick={() => apply.mutate({ ...NONE, ignore: [m] })}
              >
                {t("upstreams.listing.ignore")}
              </Button>
              <Button
                variant="ghost"
                size="icon-sm"
                aria-label={t("upstreams.listing.add", { model: m })}
                disabled={apply.isPending}
                onClick={() => apply.mutate({ ...NONE, add: [m] })}
              >
                <Plus />
              </Button>
            </li>
          ))}
        </ul>
      )}
    </section>
  )
}

/** Keep a delisted model: requests go to this upstream again. */
export function KeepButton({
  upstream: c,
  model,
}: {
  upstream: Upstream
  model: string
}) {
  const { t } = useTranslation()
  const apply = useApply(c.id)
  return (
    <Button
      variant="ghost"
      size="sm"
      disabled={apply.isPending}
      onClick={() => apply.mutate({ ...NONE, keep: [model] })}
    >
      {t("upstreams.listing.keep")}
    </Button>
  )
}

/** The × that removes a model from the upstream, after asking. The
 * upstream's last model cannot go. */
export function DeleteModelButton({
  upstream: c,
  model,
}: {
  upstream: Upstream
  model: string
}) {
  const { t } = useTranslation()
  const [asking, setAsking] = useState(false)
  const last = c.models.length <= 1
  return (
    <>
      <Button
        variant="ghost"
        size="icon-sm"
        className="text-muted-foreground hover:text-destructive"
        aria-label={t("upstreams.models.delete", { model })}
        title={last ? t("upstreams.models.deleteLast") : undefined}
        disabled={last}
        onClick={() => setAsking(true)}
      >
        <X />
      </Button>
      {asking && (
        <DeleteModelDialog
          upstream={c}
          model={model}
          onClose={() => setAsking(false)}
        />
      )}
    </>
  )
}

export function DeleteModelDialog({
  upstream: c,
  model,
  onClose,
}: {
  upstream: Upstream
  model: string
  onClose: () => void
}) {
  const { t } = useTranslation()
  const remove = useMutation({
    mutationFn: () => deleteUpstreamModel(c.id, model),
    onSuccess: () => {
      toast.success(t("upstreams.models.deleted", { model }))
      onClose()
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  const last = c.models.length <= 1
  return (
    <AlertDialog
      open
      onOpenChange={(open) => !open && !remove.isPending && onClose()}
    >
      <AlertDialogContent onClick={(e) => e.stopPropagation()}>
        <AlertDialogHeader>
          <AlertDialogTitle>
            {t("upstreams.models.deleteTitle", { model, name: c.name })}
          </AlertDialogTitle>
          <AlertDialogDescription>
            {t("upstreams.models.deleteDescription")}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel disabled={remove.isPending}>
            {t("common.cancel")}
          </AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            disabled={last || remove.isPending}
            onClick={(e) => {
              e.preventDefault()
              remove.mutate()
            }}
          >
            {remove.isPending && <Spinner data-icon="inline-start" />}
            {t("upstreams.models.remove")}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}

const NONE: ApplyListing = { add: [], ignore: [], remove: [], keep: [] }

function useApply(id: number) {
  const { t } = useTranslation()
  return useMutation({
    mutationFn: (body: ApplyListing) => applyListing(id, body),
    onError: (e) => toast.error(errorText(t, e)),
  })
}
