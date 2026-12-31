import { useMemo, useState } from "react"
import { useMutation } from "@tanstack/react-query"
import { Database, History, RefreshCw, TriangleAlert } from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import {
  applyPriceCatalog,
  checkPriceCatalog,
  rollbackPriceCatalog,
} from "@/api/prices"
import type {
  CatalogRevision,
  CatalogUpdate,
  PriceCatalog,
} from "@/api/types"
import { VendorIcon } from "@/components/vendor-icon"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog"
import { errorText } from "@/i18n/errors"
import { vendorById, vendorOfModel } from "@/lib/vendors"
import { priceVendor } from "./filters"

type CatalogAction =
  | { kind: "apply"; update: CatalogUpdate }
  | { kind: "rollback"; generation: number }

type CatalogView =
  | { kind: "overview" | "check" }
  | { kind: "rollback"; generation: number; target: CatalogRevision }

export function PriceCatalogControls({
  catalog,
  canWrite,
  configured,
  customPrices,
}: {
  catalog: PriceCatalog
  canWrite: boolean
  configured: ReadonlySet<string>
  customPrices: ReadonlySet<string>
}) {
  const { t } = useTranslation()
  const [view, setView] = useState<CatalogView | null>(null)
  const mode = view?.kind
  const check = useMutation({ mutationFn: checkPriceCatalog })
  const change = useMutation({
    mutationFn: (action: CatalogAction) =>
      action.kind === "apply"
        ? applyPriceCatalog(action.update)
        : rollbackPriceCatalog(action.generation),
    onSuccess: (_result, action) => {
      toast.success(
        t(
          action.kind === "apply"
            ? "prices.catalog.applied"
            : "prices.catalog.rolledBack"
        )
      )
      setView({ kind: "overview" })
    },
  })

  const rows = useMemo(() => {
    const priority = (model: string) =>
      configured.has(model) && !customPrices.has(model)
        ? 0
        : configured.has(model)
          ? 1
          : 2
    return (check.data?.changes ?? [])
      .slice()
      .sort(
        (a, b) =>
          priority(a.model) - priority(b.model) ||
          a.model.localeCompare(b.model)
      )
  }, [check.data, configured, customPrices])
  const affected = rows.filter(
    (r) => !r.after && configured.has(r.model) && !customPrices.has(r.model)
  ).length
  const update = check.data
  const previous = catalog.previous
  const overview = () => {
    change.reset()
    setView({ kind: "overview" })
  }
  const startCheck = () => {
    change.reset()
    setView({ kind: "check" })
    check.mutate()
  }

  return (
    <Dialog
      open={view !== null}
      onOpenChange={(open) => {
        if (open) overview()
        else if (!change.isPending) setView(null)
      }}
    >
      <DialogTrigger asChild>
        <Button variant="outline">
          <Database data-icon="inline-start" />
          {t("prices.catalog.manage")}
        </Button>
      </DialogTrigger>
      <DialogContent
        className="max-h-[90dvh] min-h-0 grid-rows-[auto_minmax(0,1fr)_auto] sm:max-w-lg"
        showCloseButton={!change.isPending}
      >
        <DialogHeader>
          <DialogTitle>
            {t(
              mode === "rollback"
                ? "prices.catalog.rollbackTitle"
                : mode === "check"
                  ? "prices.catalog.check"
                  : "prices.catalog.title"
            )}
          </DialogTitle>
          <DialogDescription>
            {t("prices.catalog.confirmHint")}
          </DialogDescription>
        </DialogHeader>
        <div className="min-h-0 overflow-y-auto">
          {mode === "overview" && (
            <div className="flex flex-wrap items-center gap-x-3 gap-y-2 rounded-md border p-3">
              <span className="font-medium">{t("prices.catalog.current")}</span>
              {catalog.active ? (
                <Revision revision={catalog.active} />
              ) : (
                <Badge variant="secondary">
                  {t("prices.catalog.unavailable")}
                </Badge>
              )}
              <span className="text-xs text-muted-foreground">
                {t("prices.catalog.modelCount", { count: catalog.models })}
              </span>
              {!catalog.enabled && (
                <Badge variant="outline">{t("prices.catalog.disabled")}</Badge>
              )}
            </div>
          )}
          {view?.kind === "rollback" && (
            <div className="flex flex-wrap items-center gap-3 rounded-md border p-3">
              <span className="font-medium">{t("prices.catalog.target")}</span>
              <Revision revision={view.target} />
            </div>
          )}
          {mode === "check" && (
            <>
              {check.isPending && (
                <p role="status">{t("prices.catalog.checking")}</p>
              )}
              {check.error && (
                <p role="alert" className="text-destructive">
                  {errorText(t, check.error)}
                </p>
              )}
              {check.isSuccess && !check.data && (
                <p>{t("prices.catalog.upToDate")}</p>
              )}
              {check.data && (
                <div className="space-y-3">
                  {catalog.enabled && affected > 0 && (
                    <p className="flex items-start gap-2 rounded-md border px-3 py-2 text-sm">
                      <TriangleAlert className="mt-0.5 size-4 shrink-0" />
                      {t("prices.catalog.affected", { count: affected })}
                    </p>
                  )}
                  {rows.length > 0 && (
                    <ul className="divide-y rounded-panel border">
                      {rows.map((row) => {
                        const price = row.after ?? row.before
                        const vendor =
                          (price && vendorById.get(priceVendor(price))) ||
                          vendorOfModel(row.model)
                        return (
                          <li
                            key={row.model}
                            className="flex items-center gap-2.5 px-3 py-2"
                          >
                            <VendorIcon
                              name={row.model}
                              vendor={vendor}
                              size="sm"
                            />
                            <span className="min-w-0 font-mono text-sm wrap-anywhere">
                              {row.model}
                            </span>
                          </li>
                        )
                      })}
                    </ul>
                  )}
                </div>
              )}
            </>
          )}
          {change.error && (
            <p role="alert" className="mt-3 text-destructive">
              {errorText(t, change.error)}
            </p>
          )}
        </div>
        <DialogFooter>
          {mode === "overview" ? (
            <DialogClose asChild>
              <Button variant="outline">{t("common.close")}</Button>
            </DialogClose>
          ) : (
            <Button
              variant="outline"
              disabled={change.isPending}
              onClick={overview}
            >
              {t("prices.catalog.back")}
            </Button>
          )}
          {mode === "overview" && canWrite && (
            <>
              {previous && (
                <Button
                  variant="outline"
                  onClick={() => {
                    setView({
                      kind: "rollback",
                      generation: catalog.generation,
                      target: previous,
                    })
                  }}
                >
                  <History data-icon="inline-start" />
                  {t("prices.catalog.rollback")}
                </Button>
              )}
              <Button onClick={startCheck}>
                <RefreshCw data-icon="inline-start" />
                {t("prices.catalog.check")}
              </Button>
            </>
          )}
          {mode === "check" && check.isError && (
            <Button variant="outline" onClick={startCheck}>
              {t("prices.catalog.check")}
            </Button>
          )}
          {mode === "check" && update && (
            <Button
              disabled={change.isPending}
              onClick={() => change.mutate({ kind: "apply", update })}
            >
              {t("prices.catalog.apply")}
            </Button>
          )}
          {view?.kind === "rollback" && (
            <Button
              disabled={
                change.isPending || view.generation !== catalog.generation
              }
              onClick={() =>
                change.mutate({ kind: "rollback", generation: view.generation })
              }
            >
              {t("prices.catalog.rollback")}
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

function Revision({ revision }: { revision: CatalogRevision }) {
  return (
    <span className="inline-flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
      <code title={revision.version}>{revision.version.slice(0, 12)}</code>
      <time dateTime={revision.date}>{revision.date}</time>
    </span>
  )
}
