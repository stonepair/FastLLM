import { useMemo, useState } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import { Box, CircleCheck, CircleX, RotateCcw, X } from "lucide-react"
import { toast } from "sonner"
import { useTranslation } from "react-i18next"

import { upstreamsQuery } from "@/api/upstreams"
import { groupsQuery, updateGroup } from "@/api/groups"
import type { Upstream, Group } from "@/api/types"
import { useCanWrite } from "@/app/can"
import { CopyText } from "@/components/copy-text"
import { Button } from "@/components/ui/button"
import { GroupTag } from "@/components/group-tag"
import { ModelStack } from "@/components/model-stack"
import { HelpList, TitleHelp } from "@/components/title-help"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { VendorIcon } from "@/components/vendor-icon"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Input } from "@/components/ui/input"
import { errorText } from "@/i18n/errors"
import { vendorOfModel } from "@/lib/vendors"
import { cn } from "@/lib/utils"
import { healthOf, isLive } from "@/routes/upstreams/health"
import {
  TestBar,
  TestButton,
  TestOutcome,
  TestStatus,
  useModelTests,
} from "@/routes/upstreams/model-tests"
import {
  type ModelRow,
  ModelStatus,
  modelRows,
  usable,
} from "@/routes/upstreams/models-cell"
import { failoverOrder, modelOrder } from "@/routes/upstreams/order"

/** A model a group offers, and which of its upstreams serve it. */
export type GroupModel = {
  model: string
  /** Upstreams with the model, and whether each can serve it now. */
  upstreams: { upstream: Upstream; ok: boolean }[]
}

/** Every model the group's upstreams offer, by name; models no upstream
 * can serve now last. */
export function groupModels(upstreams: Upstream[], now: number): GroupModel[] {
  const by = new Map<string, GroupModel>()
  for (const c of upstreams) {
    for (const r of modelRows(c, healthOf(c, now))) {
      const m = by.get(r.model) ?? { model: r.model, upstreams: [] }
      m.upstreams.push({ upstream: c, ok: usable(r.state) })
      by.set(r.model, m)
    }
  }
  const live = (m: GroupModel) => m.upstreams.some((x) => x.ok)
  return [...by.values()].sort(
    (a, b) =>
      Number(live(b)) - Number(live(a)) || a.model.localeCompare(b.model)
  )
}

/**
 * The models `groups` give together: each model an upstream of one of them
 * serves, unless every such group withholds it. What an API key bound to
 * them can ask for.
 */
export function offeredModels(
  groups: Group[],
  upstreams: Upstream[]
): Upstream["models"][number]["model"][] {
  const byId = new Map(upstreams.map((c) => [c.id, c]))
  const out = new Set<string>()
  for (const g of groups) {
    const off = new Set(g.disabled_models)
    for (const m of g.upstreams)
      for (const x of byId.get(m.id)?.models ?? [])
        if (!off.has(x.model)) out.add(x.model)
  }
  return [...out]
}

/** How close a model is to being served, best first: the state an API
 * key sees is that of the best upstream it may send the model to. */
const BEST: Record<ModelRow["state"], number> = {
  ok: 0,
  untried: 1,
  failing: 2,
  noKey: 3,
  delisted: 4,
  down: 5,
}

/**
 * Each model `groups` give with its state on the best upstream of theirs
 * serving it, leaving out a group's upstreams for a model that group
 * withholds. What an API key bound to them gets when asking for it.
 */
export function offeredModelStates(
  groups: Group[],
  upstreams: Upstream[],
  now: number
): Map<string, ModelRow> {
  const byId = new Map(upstreams.map((c) => [c.id, c]))
  const out = new Map<string, ModelRow>()
  for (const g of groups) {
    const off = new Set(g.disabled_models)
    for (const m of g.upstreams) {
      const c = byId.get(m.id)
      if (!c) continue
      for (const r of modelRows(c, healthOf(c, now))) {
        if (off.has(r.model)) continue
        const had = out.get(r.model)
        if (!had || BEST[r.state] < BEST[had.state]) out.set(r.model, r)
      }
    }
  }
  return out
}

/**
 * A group's icon: the makers of the models it offers, stacked, in place
 * of a tile with its initial. Decorative: the name is beside it.
 */
export function GroupModelsIcon({
  group,
  upstreams,
  size = "md",
}: {
  group: Group
  /** The group's upstreams. */
  upstreams: Upstream[]
  size?: "xs" | "sm" | "md"
}) {
  const models = useMemo(() => {
    const off = new Set(group.disabled_models)
    return [
      ...new Set(upstreams.flatMap((c) => c.models.map((m) => m.model))),
    ].filter((m) => !off.has(m))
  }, [group.disabled_models, upstreams])
  return <ModelStack models={models} size={size} />
}

/**
 * What a group offers: its first model and how many more, opening every
 * model with the upstreams behind it. A group's API keys may ask for these
 * models and nothing else.
 */
export function GroupModelsCell({
  group,
  upstreams,
  now,
}: {
  group: Group
  upstreams: Upstream[]
  now: number
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const models = useMemo(() => groupModels(upstreams, now), [upstreams, now])
  // What the cell counts: the models the group still offers.
  const offered = models.filter((m) => !group.disabled_models.includes(m.model))
  if (models.length === 0)
    return (
      <span className="text-sm text-muted-foreground">
        {t("groups.noModels")}
      </span>
    )
  const first = (offered[0] ?? models[0]).model
  return (
    <>
      <button
        type="button"
        className="-m-1 flex max-w-56 min-w-0 items-center gap-1.5 rounded-md p-1 hover:bg-muted"
        aria-label={t("groups.modelsOpen", {
          name: group.name,
          count: offered.length,
        })}
        onClick={() => setOpen(true)}
      >
        <VendorIcon name={first} vendor={vendorOfModel(first)} size="sm" />
        <span className="truncate font-mono text-xs">{first}</span>
        {offered.length > 1 && (
          <span className="inline-flex h-6 shrink-0 items-center rounded-md bg-muted px-1.5 text-xs text-muted-foreground tabular-nums">
            +{offered.length - 1}
          </span>
        )}
      </button>
      {open && (
        <ModelsDialog
          group={group}
          models={models}
          upstreams={upstreams}
          onOpenChange={setOpen}
        />
      )}
    </>
  )
}

/**
 * Every model the group offers, like an upstream's models dialog: its
 * logo and name, whether a request for it can be served (the reason on
 * the status icon's hover), and a test with a real request on the
 * upstream such a request goes to first. No upstream check and no
 * removing: those belong to an upstream. Opening tests nothing.
 */
export function ModelsDialog({
  group,
  models,
  upstreams,
  onOpenChange,
}: {
  group: Group
  models: GroupModel[]
  upstreams: Upstream[]
  onOpenChange: (open: boolean) => void
}) {
  const { t } = useTranslation()
  const canTest = useCanWrite("upstreams")
  const canEdit = canTest
  // The group as the list has it now, so a withheld model shows at once.
  const fresh = useQuery(groupsQuery).data?.find((g) => g.id === group.id)
  const current = fresh ?? group
  const withheld = new Set(current.disabled_models)
  const [q, setQ] = useState("")
  // The upstream a request for each model is sent to first: in the model's
  // order (its own, or the group's), live upstreams before the others.
  const first = useMemo(() => {
    const out = new Map<string, Upstream>()
    for (const m of models) {
      const order = failoverOrder(
        modelOrder(upstreams, group, m.model).members.filter(
          (x) => !x.unordered
        )
      )
      const pick = order.find((x) => isLive(x.upstream)) ?? order[0]
      if (pick) out.set(m.model, pick.upstream)
    }
    return out
  }, [models, upstreams, group])
  const tests = useModelTests((model) => first.get(model))
  // Newest releases first, among usable models then the others.
  const sorted = useMemo(() => {
    const released = (m: GroupModel) =>
      m.upstreams
        .map((x) => x.upstream.released[m.model] ?? "")
        .sort()
        .pop() ?? ""
    const live = (m: GroupModel) => m.upstreams.some((x) => x.ok)
    return [...models].sort(
      (a, b) =>
        Number(live(b)) - Number(live(a)) ||
        released(b).localeCompare(released(a)) ||
        a.model.localeCompare(b.model)
    )
  }, [models])
  // The order on opening: a test refreshes the upstreams, and re-sorting
  // then would move the row just tested.
  const [opened] = useState(() => sorted.map((m) => m.model))
  const stable = useMemo(() => {
    const at = new Map(opened.map((m, i) => [m, i]))
    return [...sorted].sort(
      (a, b) =>
        (at.get(a.model) ?? opened.length) - (at.get(b.model) ?? opened.length)
    )
  }, [sorted, opened])
  const shown = useMemo(() => {
    const f = q.trim().toLowerCase()
    return f ? stable.filter((m) => m.model.toLowerCase().includes(f)) : stable
  }, [stable, q])
  const live = models.filter((m) => m.upstreams.some((x) => x.ok)).length
  return (
    <Dialog
      open
      onOpenChange={(o) => {
        if (!o) tests.stop()
        onOpenChange(o)
      }}
    >
      <DialogContent
        className="sm:max-w-xl"
        onClick={(e) => e.stopPropagation()}
        // Focus would land on the "?" and open its tooltip.
        onOpenAutoFocus={(e) => e.preventDefault()}
      >
        <DialogHeader>
          <DialogTitle className="flex items-center gap-1.5">
            {t("groups.modelsTitle", { name: group.name })}
            <TitleHelp label={t("groups.modelsRule")}>
              <HelpList
                items={[
                  t("groups.modelsRuleServe"),
                  ...(canTest ? [t("groups.modelsRuleTest")] : []),
                  ...(canEdit ? [t("groups.modelsRuleWithhold")] : []),
                ]}
              />
            </TitleHelp>
          </DialogTitle>
          <DialogDescription>
            {t("groups.modelsSummary", { count: models.length, live })}
          </DialogDescription>
        </DialogHeader>
        {canTest && <TestBar tests={tests} />}
        {models.length > 8 && (
          <Input
            className="h-8"
            placeholder={t("groups.modelsSearch")}
            aria-label={t("common.search")}
            value={q}
            onChange={(e) => setQ(e.target.value)}
          />
        )}
        <ul className="-mx-1 max-h-[60vh] divide-y overflow-y-auto px-1">
          {shown.map((m) => {
            const ok = m.upstreams.filter((x) => x.ok).length
            const test = tests.row(m.model)
            const via = first.get(m.model)
            const off = withheld.has(m.model)
            return (
              <li
                key={m.model}
                className="group flex items-center gap-2.5 px-1 py-2"
              >
                <VendorIcon
                  name={m.model}
                  vendor={vendorOfModel(m.model)}
                  size="sm"
                />
                <div className="flex min-w-0 flex-1 flex-col">
                  <span className="flex min-w-0 items-center gap-1.5 font-mono text-sm">
                    <span
                      className={cn(
                        "truncate",
                        // Grey: no upstream can serve it now, or withheld by hand; only
                        // the latter is struck through (and has ↺).
                        (ok === 0 || off) && "text-muted-foreground",
                        off && "line-through"
                      )}
                      title={off ? t("groups.withheldHint") : undefined}
                    >
                      {m.model}
                    </span>
                    <CopyText text={m.model} label={t("common.copyModel")} />
                  </span>
                  {/* Only a failed test says why under the name. */}
                  <TestOutcome row={test} />
                </div>
                {test.state === "idle" ? (
                  <Tooltip>
                    <TooltipTrigger asChild>
                      <span className="inline-flex size-6 shrink-0 items-center justify-center">
                        {ok > 0 ? (
                          <CircleCheck className="size-4 text-success" />
                        ) : (
                          <CircleX className="size-4 text-destructive" />
                        )}
                      </span>
                    </TooltipTrigger>
                    <TooltipContent className="max-w-72">
                      {ok === 0
                        ? t("groups.modelDown")
                        : t("groups.modelUpstreams", {
                            ok,
                            total: m.upstreams.length,
                          })}
                      <span className="block opacity-70">
                        {m.upstreams.map((x) => x.upstream.name).join(", ")}
                      </span>
                    </TooltipContent>
                  </Tooltip>
                ) : (
                  <TestStatus row={test} />
                )}
                {canTest && (
                  <span
                    title={
                      via ? t("groups.testsOn", { name: via.name }) : undefined
                    }
                  >
                    <TestButton tests={tests} model={m.model} />
                  </span>
                )}
                {canEdit && <WithholdButton group={current} model={m.model} />}
              </li>
            )
          })}
          {shown.length === 0 && (
            <li className="px-2 py-6 text-center text-sm text-muted-foreground">
              {t("groups.modelsNoMatch")}
            </li>
          )}
        </ul>
      </DialogContent>
    </Dialog>
  )
}

/**
 * A "Model list" button for a group's card, opening the group's models
 * dialog (status, tests).
 */
export function GroupModelsList({
  group,
  upstreams,
  now,
}: {
  group: Group
  upstreams: Upstream[]
  now: number
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const models = useMemo(() => groupModels(upstreams, now), [upstreams, now])
  if (models.length === 0)
    return (
      <span className="text-xs text-muted-foreground">
        {t("groups.noModels")}
      </span>
    )
  return (
    <>
      <button
        type="button"
        onClick={(e) => {
          e.stopPropagation()
          setOpen(true)
        }}
        className="-m-1 inline-flex items-center gap-1 rounded-md p-1 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
      >
        <Box aria-hidden className="size-3.5" />
        {t("groups.modelList")}
      </button>
      {open && (
        <ModelsDialog
          group={group}
          models={models}
          upstreams={upstreams}
          onOpenChange={setOpen}
        />
      )}
    </>
  )
}

/**
 * A group's tag with the count of models it gives at its end; the count
 * opens the group's models dialog (status, tests). For admin pages,
 * which have the upstreams. `group` may be just an id and name, looked up
 * in the groups list.
 */
export function GroupModelsTag({
  id,
  name,
  className,
  apart = false,
  hideTag = false,
}: {
  id: number
  name: string
  className?: string
  /** The count after the tag, at the end of its row, rather than in it:
   * the tag is the name alone. */
  apart?: boolean
  /** With `apart`: the count alone, the caller drawing the tag. */
  hideTag?: boolean
}) {
  const { t } = useTranslation()
  const groups = useQuery(groupsQuery)
  const upstreams = useQuery(upstreamsQuery)
  const [open, setOpen] = useState(false)
  const group = groups.data?.find((g) => g.id === id)
  const now = upstreams.dataUpdatedAt
  const mine = useMemo(() => {
    const ids = new Set(group?.upstreams.map((m) => m.id) ?? [])
    return (upstreams.data ?? []).filter((c) => ids.has(c.id))
  }, [group, upstreams.data])
  const models = useMemo(() => groupModels(mine, now), [mine, now])
  if (!group || !upstreams.data)
    return <GroupTag id={id} name={name} className={className} />
  // Counted: the models it still offers; the dialog lists them all.
  const offered = models.filter((m) => !group.disabled_models.includes(m.model))
  const label = t("groups.modelsOpen", { name, count: offered.length })
  return (
    <>
      {apart ? (
        <>
          {!hideTag && <GroupTag id={id} name={name} className={className} />}
          <button
            type="button"
            aria-label={label}
            title={label}
            // Inside a row's label: open the list, leave the tick.
            onClick={(e) => {
              e.preventDefault()
              e.stopPropagation()
              setOpen(true)
            }}
            // The makers' logos then the count, the count right-aligned so
            // every row's count lines up.
            // On hover only the number changes: it turns bold.
            className="group/count ml-auto inline-flex h-6 shrink-0 cursor-pointer items-center gap-1 rounded-md px-1.5 text-xs font-medium whitespace-nowrap tabular-nums focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none"
          >
            {/* The logos right-aligned in a slot as wide as three, so the
                × and the count line up from row to row. */}
            <span className="flex w-11 justify-end">
              <ModelStack models={offered.map((m) => m.model)} />
            </span>
            <span className="text-muted-foreground">×</span>
            <span className="min-w-[3ch] group-hover/count:font-bold group-hover/count:text-info">
              {offered.length}
            </span>
          </button>
        </>
      ) : (
        <GroupTag
          id={id}
          name={name}
          className={className}
          models={offered.length}
          modelsLabel={label}
          onModels={() => setOpen(true)}
        />
      )}
      {open && (
        <ModelsDialog
          group={group}
          models={models}
          upstreams={mine}
          onOpenChange={setOpen}
        />
      )}
    </>
  )
}

/**
 * A plain list of model names to look through: logo, name, copy and,
 * when given, its state, in the order given (the callers list the newest
 * releases first). For where there is nothing to test or remove (a
 * customer's portal, the models an API key's groups give).
 */
export function ModelListDialog({
  title,
  models,
  states,
  now = 0,
  onOpenChange,
}: {
  title: string
  models: string[]
  /** Each model's state, shown at the end of its row as in an upstream's
   * models dialog. Without it, the names alone. */
  states?: Map<string, ModelRow>
  /** When `states` was read, for the time of a model's last request. */
  now?: number
  onOpenChange: (open: boolean) => void
}) {
  const { t } = useTranslation()
  const [q, setQ] = useState("")
  const shown = useMemo(() => {
    const f = q.trim().toLowerCase()
    return f ? models.filter((m) => m.toLowerCase().includes(f)) : models
  }, [models, q])
  return (
    <Dialog open onOpenChange={onOpenChange}>
      <DialogContent
        className="sm:max-w-xl"
        onClick={(e) => e.stopPropagation()}
        onOpenAutoFocus={(e) => e.preventDefault()}
      >
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
          <DialogDescription>
            {t("groups.modelsCount", { count: models.length })}
          </DialogDescription>
        </DialogHeader>
        {models.length > 8 && (
          <Input
            className="h-8"
            placeholder={t("groups.modelsSearch")}
            aria-label={t("common.search")}
            value={q}
            onChange={(e) => setQ(e.target.value)}
          />
        )}
        <ul className="-mx-1 max-h-[60vh] divide-y overflow-y-auto px-1">
          {shown.map((m) => (
            <li key={m} className="group flex items-center gap-2.5 px-1 py-2">
              <VendorIcon name={m} vendor={vendorOfModel(m)} size="sm" />
              <span className="flex min-w-0 flex-1 items-center gap-1.5 font-mono text-sm">
                <span className="truncate">{m}</span>
                <CopyText text={m} label={t("common.copyModel")} />
              </span>
              {states?.has(m) && <ModelStatus row={states.get(m)!} now={now} />}
            </li>
          ))}
          {shown.length === 0 && (
            <li className="px-2 py-6 text-center text-sm text-muted-foreground">
              {t(models.length ? "groups.modelsNoMatch" : "groups.noModels")}
            </li>
          )}
        </ul>
      </DialogContent>
    </Dialog>
  )
}

/**
 * The same in a customer's portal, which sees no upstreams: the count of
 * models its group gives, opening their list.
 */
export function PortalGroupTag({
  group,
  className,
}: {
  group: { id: number; name: string; models: string[] }
  className?: string
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  return (
    <>
      <GroupTag
        id={group.id}
        name={group.name}
        className={className}
        models={group.models.length}
        modelsLabel={t("groups.modelsOpen", {
          name: group.name,
          count: group.models.length,
        })}
        onModels={() => setOpen(true)}
      />
      {open && (
        <ModelListDialog
          title={t("groups.modelsTitle", { name: group.name })}
          models={group.models}
          onOpenChange={setOpen}
        />
      )}
    </>
  )
}

/**
 * Turns a model off for a group, or back on: the × withholds it (its
 * upstreams keep serving it, to other groups), the ↺ gives it back. Saved
 * at once. For those who may change groups.
 */
export function WithholdButton({
  group,
  model,
}: {
  group: Group
  model: string
}) {
  const { t } = useTranslation()
  const off = group.disabled_models.includes(model)
  const save = useMutation({
    mutationFn: () =>
      updateGroup(
        group.id,
        off ? { enable_models: [model] } : { disable_models: [model] }
      ),
    onSuccess: () =>
      toast.success(
        t(off ? "groups.modelBack" : "groups.modelWithheld", {
          model,
          name: group.name,
        })
      ),
    onError: (e) => toast.error(errorText(t, e)),
  })
  return (
    <Button
      variant="ghost"
      size="icon-sm"
      className={cn(
        "text-muted-foreground",
        off ? "hover:text-foreground" : "hover:text-destructive"
      )}
      aria-label={t(off ? "groups.giveBack" : "groups.withhold", { model })}
      title={t(off ? "groups.giveBack" : "groups.withhold", { model })}
      disabled={save.isPending}
      onClick={(e) => {
        e.stopPropagation()
        save.mutate()
      }}
    >
      {off ? <RotateCcw /> : <X />}
    </Button>
  )
}
