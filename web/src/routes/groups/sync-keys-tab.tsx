/**
 * The groups page's 下游分发 tab: distribution keys, each giving another
 * site the upstreams in its groups. The
 * upstreams go as they are, vendor keys and proxies included, so only
 * platform owners see this tab, and a key is shown once.
 */

import { useMemo, useState } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import {
  KeyRound,
  Layers,
  MoreHorizontal,
  Pencil,
  Plus,
  Power,
  Search,
  Share2,
  Trash2,
} from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { groupsQuery } from "@/api/groups"
import {
  createSyncKey,
  deleteSyncKey,
  syncKeysQuery,
  updateSyncKey,
} from "@/api/sync-keys"
import type { Group, SyncKey } from "@/api/types"
import { QueryError } from "@/components/query-error"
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
import { Alert, AlertDescription } from "@/components/ui/alert"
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
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from "@/components/ui/empty"
import {
  Field,
  FieldDescription,
  FieldError,
  FieldGroup,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table"
import { errorText } from "@/i18n/errors"
import { relativeTime } from "@/lib/format"
import { cn } from "@/lib/utils"
import { SecretDialog } from "@/routes/api-keys/secret-dialog"

export function SyncKeysTab() {
  const { t, i18n } = useTranslation()
  const keys = useQuery(syncKeysQuery)
  const groups = useQuery(groupsQuery)
  const [editing, setEditing] = useState<SyncKey | "new" | null>(null)
  const [deleting, setDeleting] = useState<SyncKey | null>(null)
  const [made, setMade] = useState<{ name: string; secret: string } | null>(
    null
  )
  const groupById = useMemo(
    () => new Map((groups.data ?? []).map((g) => [g.id, g])),
    [groups.data]
  )
  const toggle = useMutation({
    mutationFn: (k: SyncKey) => updateSyncKey(k.id, { enabled: !k.enabled }),
    onError: (e) => toast.error(errorText(t, e)),
  })
  const all = keys.data ?? []
  const create = (
    <Button onClick={() => setEditing("new")}>
      <Plus data-icon="inline-start" />
      {t("syncKeys.create")}
    </Button>
  )
  const when = (s: number | null) =>
    s === null ? t("syncKeys.never") : relativeTime(s * 1000, i18n.language)

  return (
    <div className="flex flex-col gap-3">
      {keys.error ? (
        <QueryError error={keys.error} retry={keys.refetch} />
      ) : keys.isPending ? (
        <div className="flex flex-col gap-2">
          {[0, 1].map((i) => (
            <Skeleton key={i} className="h-14 w-full" />
          ))}
        </div>
      ) : all.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <Share2 />
            </EmptyMedia>
            <EmptyTitle>{t("syncKeys.emptyTitle")}</EmptyTitle>
            <EmptyDescription>
              {t("syncKeys.emptyDescription")}
            </EmptyDescription>
          </EmptyHeader>
          <EmptyContent>{create}</EmptyContent>
        </Empty>
      ) : (
        <>
          <div className="flex items-center justify-between gap-3">
            <p className="text-sm text-muted-foreground">
              {t("syncKeys.description")}
            </p>
            {create}
          </div>
          <div className="rounded-md border bg-card">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>{t("syncKeys.col.name")}</TableHead>
                  <TableHead>{t("syncKeys.col.groups")}</TableHead>
                  <TableHead className="max-md:hidden">
                    {t("syncKeys.col.lastUsed")}
                  </TableHead>
                  <TableHead className="w-0">
                    <span className="sr-only">{t("upstreams.actions")}</span>
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {all.map((k) => (
                  <TableRow key={k.id}>
                    <TableCell>
                      <div className="flex min-w-0 items-center gap-3">
                        <span className="flex size-8 shrink-0 items-center justify-center rounded-md border bg-muted/60 text-muted-foreground">
                          <KeyRound className="size-4" aria-hidden />
                        </span>
                        <span className="flex min-w-0 flex-col">
                          <span
                            className={cn(
                              "flex items-center gap-2 truncate font-medium",
                              !k.enabled && "text-muted-foreground"
                            )}
                          >
                            {k.name}
                            {!k.enabled && (
                              <Badge
                                variant="outline"
                                className="font-normal text-muted-foreground"
                              >
                                {t("syncKeys.disabled")}
                              </Badge>
                            )}
                          </span>
                          <span className="truncate font-mono text-xs text-muted-foreground">
                            {k.hint}
                          </span>
                        </span>
                      </div>
                    </TableCell>
                    <TableCell>
                      <div className="flex flex-wrap gap-1.5">
                        {k.groups.map((id) => (
                          <Badge
                            key={id}
                            variant="outline"
                            className="font-normal"
                          >
                            <Layers />
                            {groupById.get(id)?.name ?? `#${id}`}
                          </Badge>
                        ))}
                      </div>
                    </TableCell>
                    <TableCell className="text-sm text-muted-foreground max-md:hidden">
                      {when(k.last_used_at)}
                    </TableCell>
                    <TableCell>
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
                            <DropdownMenuItem onSelect={() => setEditing(k)}>
                              <Pencil />
                              {t("common.edit")}
                            </DropdownMenuItem>
                            <DropdownMenuItem onSelect={() => toggle.mutate(k)}>
                              <Power />
                              {t(
                                k.enabled
                                  ? "syncKeys.disable"
                                  : "syncKeys.enable"
                              )}
                            </DropdownMenuItem>
                          </DropdownMenuGroup>
                          <DropdownMenuSeparator />
                          <DropdownMenuGroup>
                            <DropdownMenuItem
                              variant="destructive"
                              onSelect={() => setDeleting(k)}
                            >
                              <Trash2 />
                              {t("common.delete")}
                            </DropdownMenuItem>
                          </DropdownMenuGroup>
                        </DropdownMenuContent>
                      </DropdownMenu>
                    </TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </div>
        </>
      )}
      {editing !== null && (
        <SyncKeyDialog
          syncKey={editing === "new" ? undefined : editing}
          groups={groups.data ?? []}
          onClose={() => setEditing(null)}
          onCreated={(name, secret) => {
            setEditing(null)
            setMade({ name, secret })
          }}
        />
      )}
      {made && (
        <SecretDialog
          name={made.name}
          secret={made.secret}
          description={t("syncKeys.secretOnce")}
          onDone={() => setMade(null)}
        />
      )}
      <DeleteSyncKeyDialog
        syncKey={deleting}
        onClose={() => setDeleting(null)}
      />
    </div>
  )
}

/** A new key, or a key's name and groups. */
function SyncKeyDialog({
  syncKey,
  groups,
  onClose,
  onCreated,
}: {
  syncKey?: SyncKey
  groups: Group[]
  onClose: () => void
  onCreated: (name: string, secret: string) => void
}) {
  const { t } = useTranslation()
  const creating = syncKey === undefined
  const [name, setName] = useState(syncKey?.name ?? "")
  const [picked, setPicked] = useState<Set<number>>(
    () => new Set(syncKey?.groups ?? [])
  )
  const [q, setQ] = useState("")
  const [tried, setTried] = useState(false)
  const f = q.trim().toLowerCase()
  const shown = [...groups]
    .sort((a, b) => a.name.localeCompare(b.name))
    .filter(
      (g) =>
        !f ||
        g.name.toLowerCase().includes(f) ||
        g.sid.toLowerCase().includes(f)
    )
  const nameBad = name.trim() === ""
  const groupsBad = picked.size === 0
  const save = useMutation({
    mutationFn: async () => {
      if (creating) {
        const made = await createSyncKey({
          name: name.trim(),
          groups: [...picked],
        })
        onCreated(made.name, made.secret)
        return
      }
      const saved = await updateSyncKey(syncKey.id, {
        name: name.trim(),
        groups: [...picked],
      })
      toast.success(t("syncKeys.saved", { name: saved.name }))
      onClose()
    },
  })
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="sm:max-w-lg">
        <form
          noValidate
          className="flex flex-col gap-5"
          onSubmit={(e) => {
            e.preventDefault()
            setTried(true)
            if (!nameBad && !groupsBad) save.mutate()
          }}
        >
          <DialogHeader>
            <DialogTitle>
              {creating
                ? t("syncKeys.createTitle")
                : t("syncKeys.editTitle", { name: syncKey.name })}
            </DialogTitle>
            <DialogDescription>{t("syncKeys.dialogHint")}</DialogDescription>
          </DialogHeader>
          {creating && (
            <Alert>
              <AlertDescription>{t("syncKeys.irrevocable")}</AlertDescription>
            </Alert>
          )}
          <FieldGroup>
            <Field data-invalid={tried && nameBad}>
              <FieldLabel htmlFor="sk-name">
                {t("syncKeys.form.name")}
              </FieldLabel>
              <Input
                id="sk-name"
                value={name}
                placeholder={t("syncKeys.form.namePlaceholder")}
                aria-invalid={tried && nameBad}
                onChange={(e) => setName(e.target.value)}
              />
              {tried && nameBad && (
                <FieldError>{t("syncKeys.form.nameRequired")}</FieldError>
              )}
            </Field>
            <Field data-invalid={tried && groupsBad}>
              <FieldLabel>{t("syncKeys.form.groups")}</FieldLabel>
              <div className="relative">
                <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
                <Input
                  className="h-8 pl-8"
                  placeholder={t("groups.searchPlaceholder")}
                  value={q}
                  onChange={(e) => setQ(e.target.value)}
                />
              </div>
              <ul className="max-h-60 divide-y overflow-y-auto rounded-md border bg-card">
                {shown.map((g) => (
                  <li key={g.id}>
                    <Label className="flex cursor-pointer items-center gap-3 px-3 py-2 font-normal hover:bg-muted/50">
                      <Checkbox
                        checked={picked.has(g.id)}
                        onCheckedChange={(v) =>
                          setPicked((s) => {
                            const next = new Set(s)
                            if (v === true) next.add(g.id)
                            else next.delete(g.id)
                            return next
                          })
                        }
                      />
                      <span className="flex min-w-0 flex-1 flex-col">
                        <span className="truncate text-sm font-medium">
                          {g.name}
                        </span>
                        <span className="truncate font-mono text-xs text-muted-foreground">
                          {g.sid}
                        </span>
                      </span>
                      <span className="text-xs text-muted-foreground tabular-nums">
                        {t("syncKeys.upstreamCount", {
                          count: g.upstreams.length,
                        })}
                      </span>
                    </Label>
                  </li>
                ))}
              </ul>
              {tried && groupsBad ? (
                <FieldError>{t("syncKeys.form.groupsRequired")}</FieldError>
              ) : (
                <FieldDescription>
                  {t("syncKeys.form.groupsHint")}
                </FieldDescription>
              )}
            </Field>
          </FieldGroup>
          {save.error && (
            <p role="alert" className="text-sm text-destructive">
              {errorText(t, save.error)}
            </p>
          )}
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose}>
              {t("common.cancel")}
            </Button>
            <Button type="submit" disabled={save.isPending}>
              {save.isPending && <Spinner data-icon="inline-start" />}
              {creating ? t("syncKeys.create") : t("common.save")}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

function DeleteSyncKeyDialog({
  syncKey,
  onClose,
}: {
  syncKey: SyncKey | null
  onClose: () => void
}) {
  const { t } = useTranslation()
  const remove = useMutation({
    mutationFn: (k: SyncKey) => deleteSyncKey(k.id),
    onSuccess: (_, k) => {
      toast.success(t("syncKeys.deleted", { name: k.name }))
      onClose()
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  return (
    <AlertDialog open={syncKey !== null} onOpenChange={(o) => !o && onClose()}>
      <AlertDialogContent size="sm">
        <AlertDialogHeader>
          <AlertDialogTitle>
            {t("syncKeys.deleteTitle", { name: syncKey?.name ?? "" })}
          </AlertDialogTitle>
          <AlertDialogDescription>
            {t("syncKeys.deleteDescription")}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            disabled={remove.isPending}
            onClick={(e) => {
              e.preventDefault()
              if (syncKey) remove.mutate(syncKey)
            }}
          >
            {remove.isPending && <Spinner data-icon="inline-start" />}
            {t("common.delete")}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}
