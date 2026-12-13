/**
 * "从上游同步" on a group's page: pick
 * a supplier, one of its groups, and the upstreams to bring here. New
 * ones join this group at its last level; ones synced before are updated
 * in place and joined if they are not in it yet.
 */

import { useState } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import {
  Check,
  ChevronLeft,
  ChevronRight,
  Globe,
  RefreshCw,
  Search,
  Shield,
} from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import {
  supplierGroupsQuery,
  supplierUpstreamsQuery,
  suppliersQuery,
  syncFromSupplier,
} from "@/api/suppliers"
import {
  INTERVALS,
  createSubscription,
  runSubscription,
  subscriptionsQuery,
} from "@/api/subscriptions"
import type { Group, SupplierGroup, SyncResult } from "@/api/types"
import { QueryError } from "@/components/query-error"
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert"
import { Badge } from "@/components/ui/badge"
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
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { Field, FieldLabel } from "@/components/ui/field"
import {
  InputGroup,
  InputGroupAddon,
  InputGroupInput,
} from "@/components/ui/input-group"
import { Label } from "@/components/ui/label"
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { VendorIcon } from "@/components/vendor-icon"
import { useDebounced } from "@/hooks/use-debounced"
import { errorText } from "@/i18n/errors"
import { cn } from "@/lib/utils"
import { hostOf } from "@/lib/vendors"

export function SyncFromSupplierDialog({
  group,
  onOpenChange,
}: {
  group: Group
  onOpenChange: (open: boolean) => void
}) {
  const { t } = useTranslation()
  const suppliers = useQuery(suppliersQuery)
  const usable = (suppliers.data ?? []).filter((s) => s.enabled)
  const [supplier, setSupplier] = useState<number | null>(null)
  const chosen = supplier ?? usable[0]?.id ?? null
  const [result, setResult] = useState<SyncResult | null>(null)

  return (
    <Dialog open onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-xl">
        <DialogHeader>
          <DialogTitle>{t("supplierSync.title")}</DialogTitle>
          <DialogDescription>
            {t("supplierSync.description", { group: group.name })}
          </DialogDescription>
        </DialogHeader>
        {result ? (
          <Outcome result={result} onClose={() => onOpenChange(false)} />
        ) : suppliers.error ? (
          <QueryError error={suppliers.error} retry={suppliers.refetch} />
        ) : suppliers.isPending ? (
          <Skeleton className="h-40 w-full" />
        ) : chosen === null ? (
          <Empty className="border">
            <EmptyHeader>
              <EmptyTitle>{t("supplierSync.noSuppliers")}</EmptyTitle>
              <EmptyDescription>
                {t("supplierSync.noSuppliersHint")}
              </EmptyDescription>
            </EmptyHeader>
          </Empty>
        ) : (
          <>
            <Field>
              <FieldLabel>{t("supplierSync.supplier")}</FieldLabel>
              <Select
                value={String(chosen)}
                onValueChange={(v) => setSupplier(Number(v))}
              >
                <SelectTrigger className="w-full">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectGroup>
                    {usable.map((s) => (
                      <SelectItem key={s.id} value={String(s.id)}>
                        {s.name}
                      </SelectItem>
                    ))}
                  </SelectGroup>
                </SelectContent>
              </Select>
            </Field>
            {/* Keyed by supplier: its groups and picks start over. */}
            <Pick
              key={chosen}
              supplier={chosen}
              group={group}
              onDone={setResult}
              onCancel={() => onOpenChange(false)}
            />
          </>
        )}
      </DialogContent>
    </Dialog>
  )
}

/** Upstreams a page of the picker shows. */
const PAGE = 50

/** One supplier's groups, then a searchable page of one at a time. */
function Pick({
  supplier,
  group,
  onDone,
  onCancel,
}: {
  supplier: number
  group: Group
  onDone: (r: SyncResult) => void
  onCancel: () => void
}) {
  const { t } = useTranslation()
  const groups = useQuery(supplierGroupsQuery(supplier))
  const [remote, setRemote] = useState<string | null>(null)
  const [mode, setMode] = useState<Mode>("pick")
  const shownGroup =
    groups.data?.find((g) => g.uid === remote) ?? groups.data?.[0]

  if (groups.error)
    return (
      <>
        <Alert variant="destructive">
          <AlertTitle>{t("supplierSync.readFailed")}</AlertTitle>
          <AlertDescription>{errorText(t, groups.error)}</AlertDescription>
        </Alert>
        <DialogFooter>
          <Button variant="outline" onClick={onCancel}>
            {t("common.cancel")}
          </Button>
          <Button onClick={() => groups.refetch()}>{t("common.retry")}</Button>
        </DialogFooter>
      </>
    )
  if (groups.isPending) return <Skeleton className="h-40 w-full" />
  if (!shownGroup)
    return (
      <Empty className="border">
        <EmptyHeader>
          <EmptyTitle>{t("supplierSync.noGroups")}</EmptyTitle>
          <EmptyDescription>{t("supplierSync.noGroupsHint")}</EmptyDescription>
        </EmptyHeader>
      </Empty>
    )

  return (
    <>
      <Field>
        <FieldLabel>{t("supplierSync.remoteGroup")}</FieldLabel>
        <Select value={shownGroup.uid} onValueChange={setRemote}>
          <SelectTrigger className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectGroup>
              {groups.data.map((g) => (
                <SelectItem key={g.uid} value={g.uid}>
                  {t("supplierSync.groupOption", {
                    name: g.name,
                    count: g.upstreams,
                  })}
                </SelectItem>
              ))}
            </SelectGroup>
          </SelectContent>
        </Select>
      </Field>
      <Tabs value={mode} onValueChange={(v) => setMode(v as Mode)}>
        <TabsList className="w-full">
          <TabsTrigger value="pick">{t("supplierSync.modePick")}</TabsTrigger>
          <TabsTrigger value="follow">
            {t("supplierSync.modeFollow")}
          </TabsTrigger>
        </TabsList>
      </Tabs>
      {mode === "pick" ? (
        /* Keyed by group: its search, page and picks start over. */
        <PickUpstreams
          key={shownGroup.uid}
          supplier={supplier}
          remote={shownGroup.uid}
          group={group}
          onDone={onDone}
          onCancel={onCancel}
        />
      ) : (
        <Follow
          supplier={supplier}
          remote={shownGroup}
          group={group}
          onCancel={onCancel}
        />
      )}
    </>
  )
}

type Mode = "pick" | "follow"

/** Following the whole group on a schedule: what it does, how often. */
function Follow({
  supplier,
  remote,
  group,
  onCancel,
}: {
  supplier: number
  remote: SupplierGroup
  group: Group
  onCancel: () => void
}) {
  const { t } = useTranslation()
  const subs = useQuery(subscriptionsQuery(group.id))
  const [interval, setInterval] = useState<number>(3600)
  const already = subs.data?.some(
    (s) => s.supplier_id === supplier && s.remote_group_uid === remote.uid
  )
  const follow = useMutation({
    mutationFn: async () => {
      const made = await createSubscription({
        group_id: group.id,
        supplier_id: supplier,
        remote_group_uid: remote.uid,
        interval_secs: interval,
      })
      return runSubscription(made.id)
    },
    onSuccess: (r) => {
      if (r.error) toast.error(r.error)
      else
        toast.success(
          t("supplierSync.followed", {
            name: remote.name,
            created: r.created,
          })
        )
      onCancel()
    },
  })
  return (
    <>
      <ul className="flex list-disc flex-col gap-1 rounded-md border bg-muted/40 py-3 pr-3 pl-7 text-sm text-muted-foreground">
        <li>{t("supplierSync.followNew", { group: group.name })}</li>
        <li>{t("supplierSync.followUpdate")}</li>
        <li>{t("supplierSync.followGone")}</li>
        <li>{t("supplierSync.followLocal")}</li>
      </ul>
      <Field>
        <FieldLabel>{t("supplierSync.interval")}</FieldLabel>
        <Select
          value={String(interval)}
          onValueChange={(v) => setInterval(Number(v))}
        >
          <SelectTrigger className="w-full">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectGroup>
              {INTERVALS.map((s) => (
                <SelectItem key={s} value={String(s)}>
                  {t(`supplierSync.every.${s}`)}
                </SelectItem>
              ))}
            </SelectGroup>
          </SelectContent>
        </Select>
      </Field>
      {already && (
        <p className="text-sm text-muted-foreground">
          {t("supplierSync.alreadyFollowing")}
        </p>
      )}
      {follow.error && (
        <p role="alert" className="text-sm text-destructive">
          {errorText(t, follow.error)}
        </p>
      )}
      <DialogFooter>
        <Button variant="outline" onClick={onCancel}>
          {t("common.cancel")}
        </Button>
        <Button
          disabled={already || follow.isPending}
          onClick={() => follow.mutate()}
        >
          {follow.isPending ? (
            <Spinner data-icon="inline-start" />
          ) : (
            <RefreshCw data-icon="inline-start" />
          )}
          {t("supplierSync.follow")}
        </Button>
      </DialogFooter>
    </>
  )
}

/** A supplier group's upstreams, searched and paged by the supplier; the
 * picks stay as pages change. */
function PickUpstreams({
  supplier,
  remote,
  group,
  onDone,
  onCancel,
}: {
  supplier: number
  remote: string
  group: Group
  onDone: (r: SyncResult) => void
  onCancel: () => void
}) {
  const { t } = useTranslation()
  const [search, setSearch] = useState("")
  const q = useDebounced(search.trim())
  const [page, setPage] = useState(0)
  const list = useQuery(
    supplierUpstreamsQuery(supplier, remote, q, page * PAGE, PAGE)
  )
  const [picked, setPicked] = useState<Set<string>>(new Set())
  const rows = list.data?.upstreams ?? []
  const total = list.data?.total ?? 0
  const pages = Math.max(1, Math.ceil(total / PAGE))
  const inGroup = new Set(group.upstreams.map((m) => m.id))
  // Ones already here from elsewhere cannot come from this supplier.
  const pickable = rows.filter((u) => !u.elsewhere)
  const pageAll =
    pickable.length > 0 && pickable.every((u) => picked.has(u.uid))
  const sync = useMutation({
    mutationFn: () =>
      syncFromSupplier(supplier, { upstreams: [...picked], group: group.id }),
    onSuccess: (r) => {
      if (r.failed.length > 0) return onDone(r)
      toast.success(
        t("supplierSync.done", {
          created: r.created.length,
          updated: r.updated.length,
        })
      )
      onCancel()
    },
  })
  const toggle = (uids: string[], on: boolean) =>
    setPicked((s) => {
      const next = new Set(s)
      for (const uid of uids) {
        if (on) next.add(uid)
        else next.delete(uid)
      }
      return next
    })

  return (
    <>
      <InputGroup>
        <InputGroupAddon>
          <Search />
        </InputGroupAddon>
        <InputGroupInput
          value={search}
          placeholder={t("supplierSync.search")}
          aria-label={t("supplierSync.search")}
          onChange={(e) => {
            setSearch(e.target.value)
            setPage(0)
          }}
        />
      </InputGroup>
      {list.error ? (
        <Alert variant="destructive">
          <AlertTitle>{t("supplierSync.readFailed")}</AlertTitle>
          <AlertDescription>{errorText(t, list.error)}</AlertDescription>
        </Alert>
      ) : list.isPending ? (
        <Skeleton className="h-60 w-full" />
      ) : rows.length === 0 ? (
        <p className="rounded-md border px-3 py-6 text-center text-sm text-muted-foreground">
          {t(q ? "supplierSync.noMatch" : "supplierSync.groupEmpty")}
        </p>
      ) : (
        <div className="flex flex-col gap-2">
          <div className="flex items-center justify-between gap-3 px-3">
            <Label className="flex cursor-pointer items-center gap-3 font-normal text-muted-foreground">
              <Checkbox
                checked={pageAll}
                disabled={pickable.length === 0}
                onCheckedChange={(v) =>
                  toggle(
                    pickable.map((u) => u.uid),
                    v === true
                  )
                }
              />
              {t("supplierSync.pickPage", { count: pickable.length })}
            </Label>
            <span className="text-xs text-muted-foreground tabular-nums">
              {t("supplierSync.total", { count: total })}
            </span>
          </div>
          <ul
            className={cn(
              "max-h-80 divide-y overflow-y-auto rounded-md border",
              list.isPlaceholderData && "opacity-60"
            )}
          >
            {rows.map((u) => (
              <li key={u.uid}>
                <Label
                  className={cn(
                    "flex items-center gap-3 px-3 py-2 font-normal",
                    u.elsewhere
                      ? "cursor-not-allowed opacity-60"
                      : "cursor-pointer hover:bg-muted/50"
                  )}
                >
                  <Checkbox
                    checked={picked.has(u.uid)}
                    disabled={u.elsewhere}
                    onCheckedChange={(v) => toggle([u.uid], v === true)}
                  />
                  <VendorIcon
                    name={u.name}
                    provider={u.provider}
                    baseUrl={u.base_url}
                    size="sm"
                  />
                  <span className="flex min-w-0 flex-1 flex-col">
                    <span className="truncate text-sm font-medium">
                      {u.name}
                    </span>
                    <span className="truncate font-mono text-xs text-muted-foreground">
                      {hostOf(u.base_url) ?? u.base_url}
                      {" · "}
                      {t("supplierSync.models", { count: u.models.length })}
                    </span>
                  </span>
                  <span className="flex shrink-0 items-center gap-1">
                    {u.proxied && (
                      <Badge variant="outline" className="font-normal">
                        <Shield />
                        {t("supplierSync.proxied")}
                      </Badge>
                    )}
                    {u.elsewhere && (
                      <Tooltip>
                        <TooltipTrigger asChild>
                          <Badge variant="outline" className="font-normal">
                            {t("supplierSync.elsewhere")}
                          </Badge>
                        </TooltipTrigger>
                        <TooltipContent className="max-w-64">
                          {t("supplierSync.elsewhereHint")}
                        </TooltipContent>
                      </Tooltip>
                    )}
                    {u.local_id !== null && (
                      <Badge variant="secondary" className="font-normal">
                        <Check />
                        {t(
                          inGroup.has(u.local_id)
                            ? "supplierSync.inGroup"
                            : "supplierSync.synced"
                        )}
                      </Badge>
                    )}
                  </span>
                </Label>
              </li>
            ))}
          </ul>
          {pages > 1 && (
            <div className="flex items-center justify-end gap-2 text-sm text-muted-foreground">
              <span className="tabular-nums">
                {t("supplierSync.page", { page: page + 1, pages })}
              </span>
              <Button
                variant="outline"
                size="icon-sm"
                aria-label={t("supplierSync.prev")}
                disabled={page === 0}
                onClick={() => setPage((p) => p - 1)}
              >
                <ChevronLeft />
              </Button>
              <Button
                variant="outline"
                size="icon-sm"
                aria-label={t("supplierSync.next")}
                disabled={page + 1 >= pages}
                onClick={() => setPage((p) => p + 1)}
              >
                <ChevronRight />
              </Button>
            </div>
          )}
        </div>
      )}
      {sync.error && (
        <p role="alert" className="text-sm text-destructive">
          {errorText(t, sync.error)}
        </p>
      )}
      <DialogFooter>
        <Button variant="outline" onClick={onCancel}>
          {t("common.cancel")}
        </Button>
        <Button
          disabled={picked.size === 0 || sync.isPending}
          onClick={() => sync.mutate()}
        >
          {sync.isPending ? (
            <Spinner data-icon="inline-start" />
          ) : (
            <Globe data-icon="inline-start" />
          )}
          {t("supplierSync.submit", { count: picked.size })}
        </Button>
      </DialogFooter>
    </>
  )
}

/** What a sync did, shown when some upstreams could not come. */
function Outcome({
  result,
  onClose,
}: {
  result: SyncResult
  onClose: () => void
}) {
  const { t } = useTranslation()
  return (
    <>
      <p className="text-sm">
        {t("supplierSync.done", {
          created: result.created.length,
          updated: result.updated.length,
        })}
      </p>
      {result.failed.length > 0 && (
        <Alert variant="destructive">
          <AlertTitle>
            {t("supplierSync.failed", { count: result.failed.length })}
          </AlertTitle>
          <AlertDescription>
            <ul className="flex flex-col gap-1">
              {result.failed.map((f) => (
                <li key={f.uid}>
                  <span className="font-medium">{f.name ?? f.uid}</span>
                  {": "}
                  {f.reason}
                </li>
              ))}
            </ul>
          </AlertDescription>
        </Alert>
      )}
      <DialogFooter>
        <Button onClick={onClose}>{t("common.close")}</Button>
      </DialogFooter>
    </>
  )
}
