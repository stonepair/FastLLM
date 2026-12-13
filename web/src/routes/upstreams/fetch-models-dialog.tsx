import { useMemo, useState } from "react"
import { useTranslation } from "react-i18next"

import type { Upstream, UpstreamModel, ListedModel } from "@/api/types"
import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { CopyText } from "@/components/copy-text"
import { VendorIcon } from "@/components/vendor-icon"
import { vendorOfModel } from "@/lib/vendors"
import {
  type ModelTestRunner,
  TestBar,
  TestButton,
  TestOutcome,
  TestStatus,
  useModelTestRunner,
} from "./model-tests"

/**
 * The upstream's model list as a checklist, the newest models first (the
 * server sorts it by release date). Models already on the
 * upstream start checked; confirming adds the newly checked ones and
 * drops the unchecked plain ones (aliases are left alone).
 *
 * Test the listed models with the supplied target before selecting them.
 */
export function FetchModelsDialog({
  open,
  onOpenChange,
  available: listed,
  current,
  onConfirm,
  upstream,
  test,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  available: ListedModel[]
  current: UpstreamModel[]
  onConfirm: (models: UpstreamModel[]) => void
  /** The saved upstream provides its model aliases when editing. */
  upstream?: Upstream
  test: ModelTestRunner
}) {
  const { t } = useTranslation()
  const tests = useModelTestRunner(test)
  const saved = new Map(
    upstream?.models.map((m) => [m.upstream_model ?? m.model, m.model])
  )
  const available = useMemo(() => listed.map((m) => m.id), [listed])
  const released = useMemo(
    () => new Map(listed.map((m) => [m.id, m.released])),
    [listed]
  )
  const [filter, setFilter] = useState("")
  const [checked, setChecked] = useState<Set<string>>(
    () =>
      new Set(current.map((m) => m.model).filter((m) => available.includes(m)))
  )
  const shown = useMemo(() => {
    const f = filter.trim().toLowerCase()
    return f ? available.filter((m) => m.toLowerCase().includes(f)) : available
  }, [available, filter])

  function toggle(model: string, on: boolean) {
    setChecked((prev) => {
      const next = new Set(prev)
      if (on) next.add(model)
      else next.delete(model)
      return next
    })
  }

  // How many of the models shown are checked; the "all" box checks or
  // clears just those, so a search narrows it.
  const shownOn = shown.filter((m) => checked.has(m)).length
  function toggleShown(on: boolean) {
    setChecked((prev) => {
      const next = new Set(prev)
      for (const m of shown) {
        if (on) next.add(m)
        else next.delete(m)
      }
      return next
    })
  }

  function confirm() {
    const kept = current.filter(
      (m) =>
        m.upstream_model || !available.includes(m.model) || checked.has(m.model)
    )
    const have = new Set(kept.map((m) => m.model))
    const added = available
      .filter((m) => checked.has(m) && !have.has(m))
      .map((model) => ({ model, upstream_model: null }))
    onConfirm([...kept, ...added])
    onOpenChange(false)
  }

  const newCount = [...checked].filter(
    (m) => !current.some((c) => c.model === m)
  ).length

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        className="max-h-[90svh] overflow-y-auto sm:max-w-lg"
        // Focus would land on the filter and hide the list on phones.
        onOpenAutoFocus={(e) => e.preventDefault()}
      >
        <DialogHeader>
          <DialogTitle>{t("upstreams.form.fetchTitle")}</DialogTitle>
          <DialogDescription>
            {t(
              upstream
                ? "upstreams.form.fetchDescriptionTest"
                : "upstreams.form.fetchDescriptionDraft"
            )}
          </DialogDescription>
        </DialogHeader>
        <Input
          value={filter}
          placeholder={t("upstreams.form.fetchFilter")}
          onChange={(e) => setFilter(e.target.value)}
        />
        {shown.length > 0 && (
          <Label className="-mx-1 -mb-2 flex cursor-pointer items-center gap-2.5 border-b px-1 pb-2 text-sm font-normal text-muted-foreground">
            <Checkbox
              checked={
                shownOn === shown.length
                  ? true
                  : shownOn > 0
                    ? "indeterminate"
                    : false
              }
              onCheckedChange={() => toggleShown(shownOn < shown.length)}
            />
            {t("upstreams.form.selectAll")}
            <span className="ml-auto tabular-nums">
              {shownOn} / {shown.length}
            </span>
          </Label>
        )}
        {shown.length === 0 ? (
          <p className="py-4 text-center text-sm text-muted-foreground">
            {t("upstreams.form.fetchEmpty")}
          </p>
        ) : (
          <>
            <TestBar tests={tests} />
            <ul className="-mx-1 max-h-[min(20rem,40dvh)] overflow-y-auto">
              {shown.map((m) => {
                const model = saved.get(m) ?? m
                const row = tests.row(model)
                return (
                  <li key={m} className="flex items-start gap-1 pr-1">
                    <div className="flex min-w-0 flex-1 flex-col">
                      <ModelCheck
                        m={m}
                        released={released.get(m)}
                        checked={checked}
                        toggle={toggle}
                      />
                      <TestOutcome row={row} className="block px-1" />
                    </div>
                    <div className="flex shrink-0 items-center gap-1">
                      <TestStatus row={row} />
                      <TestButton tests={tests} model={model} />
                    </div>
                  </li>
                )
              })}
            </ul>
          </>
        )}
        <DialogFooter>
          <Button
            type="button"
            variant="outline"
            onClick={() => onOpenChange(false)}
          >
            {t("common.cancel")}
          </Button>
          <Button type="button" onClick={confirm}>
            {newCount > 0
              ? t("upstreams.form.addSelected", { count: newCount })
              : t("common.confirm")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

/** A model's checkbox, logo and name, as one clickable label. */
function ModelCheck({
  m,
  released,
  checked,
  toggle,
}: {
  m: string
  released?: string | null
  checked: Set<string>
  toggle: (model: string, on: boolean) => void
}) {
  const { t } = useTranslation()
  return (
    <Label className="group flex min-w-0 flex-1 cursor-pointer items-center gap-2.5 rounded-md px-1 py-1.5 font-mono text-sm font-normal hover:bg-muted">
      <Checkbox
        checked={checked.has(m)}
        onCheckedChange={(v) => toggle(m, v === true)}
      />
      <VendorIcon name={m} vendor={vendorOfModel(m)} size="sm" />
      <span className="truncate">{m}</span>
      {/* Stops its click, so copying does not check the row. */}
      <CopyText text={m} label={t("common.copyModel")} />
      {released && (
        <span className="ml-auto shrink-0 font-sans text-xs text-muted-foreground tabular-nums">
          {released}
        </span>
      )}
    </Label>
  )
}
