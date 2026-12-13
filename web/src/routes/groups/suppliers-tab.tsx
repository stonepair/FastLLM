/**
 * The groups page's 上游供应商 tab lists each supplier's address and
 * distribution key. Sync their upstreams from the destination group's page.
 */

import { useState } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import {
  CircleAlert,
  Globe,
  MoreHorizontal,
  Pencil,
  Plus,
  Power,
  RefreshCw,
  Trash2,
} from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import {
  createSupplier,
  deleteSupplier,
  suppliersQuery,
  updateSupplier,
} from "@/api/suppliers"
import type { Supplier } from "@/api/types"
import { upstreamsQuery } from "@/api/upstreams"
import { useCanWrite } from "@/app/can"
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
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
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
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { errorText } from "@/i18n/errors"
import { relativeTime } from "@/lib/format"
import { cn } from "@/lib/utils"
import { useResync } from "./resync"

export function SuppliersTab() {
  const { t, i18n } = useTranslation()
  const canWrite = useCanWrite("upstreams")
  const list = useQuery(suppliersQuery)
  const [editing, setEditing] = useState<Supplier | "new" | null>(null)
  const [deleting, setDeleting] = useState<Supplier | null>(null)
  const toggle = useMutation({
    mutationFn: (s: Supplier) => updateSupplier(s.id, { enabled: !s.enabled }),
    onError: (e) => toast.error(errorText(t, e)),
  })
  const all = list.data ?? []
  // The upstreams synced from each supplier, for "Resync all".
  const upstreams = useQuery({ ...upstreamsQuery, enabled: canWrite })
  const resync = useResync()
  const syncedFrom = (s: Supplier) =>
    (upstreams.data ?? [])
      .filter((u) => u.origin_supplier_id === s.id)
      .map((u) => u.uid)
  const create = canWrite && (
    <Button onClick={() => setEditing("new")}>
      <Plus data-icon="inline-start" />
      {t("suppliers.create")}
    </Button>
  )

  return (
    <div className="flex flex-col gap-3">
      {list.error ? (
        <QueryError error={list.error} retry={list.refetch} />
      ) : list.isPending ? (
        <div className="flex flex-col gap-2">
          {[0, 1].map((i) => (
            <Skeleton key={i} className="h-14 w-full" />
          ))}
        </div>
      ) : all.length === 0 ? (
        <Empty className="border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <Globe />
            </EmptyMedia>
            <EmptyTitle>{t("suppliers.emptyTitle")}</EmptyTitle>
            <EmptyDescription>
              {t("suppliers.emptyDescription")}
            </EmptyDescription>
          </EmptyHeader>
          <EmptyContent>{create}</EmptyContent>
        </Empty>
      ) : (
        <>
          <div className="flex items-center justify-between gap-3">
            <p className="text-sm text-muted-foreground">
              {t("suppliers.description")}
            </p>
            {create}
          </div>
          <div className="rounded-md border bg-card">
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>{t("suppliers.col.name")}</TableHead>
                  <TableHead className="max-md:hidden">
                    {t("suppliers.col.upstreams")}
                  </TableHead>
                  <TableHead className="max-md:hidden">
                    {t("suppliers.col.lastSynced")}
                  </TableHead>
                  {canWrite && (
                    <TableHead className="w-0">
                      <span className="sr-only">{t("upstreams.actions")}</span>
                    </TableHead>
                  )}
                </TableRow>
              </TableHeader>
              <TableBody>
                {all.map((s) => (
                  <TableRow key={s.id}>
                    <TableCell>
                      <div className="flex min-w-0 items-center gap-3">
                        <span className="flex size-8 shrink-0 items-center justify-center rounded-md border bg-muted/60 text-muted-foreground">
                          <Globe className="size-4" aria-hidden />
                        </span>
                        <span className="flex min-w-0 flex-col">
                          <span
                            className={cn(
                              "flex items-center gap-2 truncate font-medium",
                              !s.enabled && "text-muted-foreground"
                            )}
                          >
                            {s.name}
                            {!s.enabled && (
                              <Badge
                                variant="outline"
                                className="font-normal text-muted-foreground"
                              >
                                {t("suppliers.disabled")}
                              </Badge>
                            )}
                            {s.last_error && (
                              <Tooltip>
                                <TooltipTrigger asChild>
                                  <CircleAlert
                                    className="size-4 text-destructive"
                                    aria-label={t("suppliers.failing")}
                                  />
                                </TooltipTrigger>
                                <TooltipContent className="max-w-80">
                                  {s.last_error}
                                </TooltipContent>
                              </Tooltip>
                            )}
                          </span>
                          <span className="truncate font-mono text-xs text-muted-foreground">
                            {s.base_url}
                          </span>
                        </span>
                      </div>
                    </TableCell>
                    <TableCell className="text-sm tabular-nums max-md:hidden">
                      {s.upstreams}
                    </TableCell>
                    <TableCell className="text-sm text-muted-foreground max-md:hidden">
                      {s.last_synced_at === null
                        ? t("suppliers.never")
                        : relativeTime(s.last_synced_at * 1000, i18n.language)}
                    </TableCell>
                    {canWrite && (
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
                              <DropdownMenuItem onSelect={() => setEditing(s)}>
                                <Pencil />
                                {t("common.edit")}
                              </DropdownMenuItem>
                              <DropdownMenuItem
                                disabled={
                                  !s.enabled ||
                                  syncedFrom(s).length === 0 ||
                                  resync.isPending
                                }
                                onSelect={() =>
                                  resync.mutate({
                                    supplier: s.id,
                                    uids: syncedFrom(s),
                                  })
                                }
                              >
                                <RefreshCw />
                                {t("resync.all")}
                              </DropdownMenuItem>
                              <DropdownMenuItem
                                onSelect={() => toggle.mutate(s)}
                              >
                                <Power />
                                {t(
                                  s.enabled
                                    ? "suppliers.disable"
                                    : "suppliers.enable"
                                )}
                              </DropdownMenuItem>
                            </DropdownMenuGroup>
                            <DropdownMenuSeparator />
                            <DropdownMenuGroup>
                              <DropdownMenuItem
                                variant="destructive"
                                onSelect={() => setDeleting(s)}
                              >
                                <Trash2 />
                                {t("common.delete")}
                              </DropdownMenuItem>
                            </DropdownMenuGroup>
                          </DropdownMenuContent>
                        </DropdownMenu>
                      </TableCell>
                    )}
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </div>
        </>
      )}
      {editing !== null && (
        <SupplierDialog
          supplier={editing === "new" ? undefined : editing}
          onClose={() => setEditing(null)}
        />
      )}
      <DeleteSupplierDialog
        supplier={deleting}
        onClose={() => setDeleting(null)}
      />
    </div>
  )
}

/** A new supplier, or a supplier's name, address and key. */
function SupplierDialog({
  supplier,
  onClose,
}: {
  supplier?: Supplier
  onClose: () => void
}) {
  const { t } = useTranslation()
  const creating = supplier === undefined
  const [name, setName] = useState(supplier?.name ?? "")
  const [url, setUrl] = useState(supplier?.base_url ?? "")
  const [key, setKey] = useState("")
  const [tried, setTried] = useState(false)
  const bad = {
    name: name.trim() === "",
    url: !/^https?:\/\/\S+$/.test(url.trim()),
    key: creating
      ? !key.trim().startsWith("fl-sync-")
      : key.trim() !== "" && !key.trim().startsWith("fl-sync-"),
  }
  const save = useMutation({
    mutationFn: () =>
      creating
        ? createSupplier({
            name: name.trim(),
            base_url: url.trim(),
            key: key.trim(),
          })
        : updateSupplier(supplier.id, {
            name: name.trim(),
            base_url: url.trim(),
            ...(key.trim() !== "" && { key: key.trim() }),
          }),
    onSuccess: (saved) => {
      toast.success(
        t(creating ? "suppliers.created" : "suppliers.saved", {
          name: saved.name,
        })
      )
      onClose()
    },
  })
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="sm:max-w-md">
        <form
          noValidate
          className="flex flex-col gap-5"
          onSubmit={(e) => {
            e.preventDefault()
            setTried(true)
            if (!bad.name && !bad.url && !bad.key) save.mutate()
          }}
        >
          <DialogHeader>
            <DialogTitle>
              {creating
                ? t("suppliers.createTitle")
                : t("suppliers.editTitle", { name: supplier.name })}
            </DialogTitle>
            <DialogDescription>{t("suppliers.dialogHint")}</DialogDescription>
          </DialogHeader>
          <FieldGroup>
            <Field data-invalid={tried && bad.name}>
              <FieldLabel htmlFor="sup-name">
                {t("suppliers.form.name")}
              </FieldLabel>
              <Input
                id="sup-name"
                value={name}
                placeholder={t("suppliers.form.namePlaceholder")}
                aria-invalid={tried && bad.name}
                onChange={(e) => setName(e.target.value)}
              />
              {tried && bad.name && (
                <FieldError>{t("suppliers.form.nameRequired")}</FieldError>
              )}
            </Field>
            <Field data-invalid={tried && bad.url}>
              <FieldLabel htmlFor="sup-url">
                {t("suppliers.form.url")}
              </FieldLabel>
              <Input
                id="sup-url"
                value={url}
                placeholder="https://"
                autoComplete="off"
                aria-invalid={tried && bad.url}
                onChange={(e) => setUrl(e.target.value)}
              />
              {tried && bad.url ? (
                <FieldError>{t("suppliers.form.urlInvalid")}</FieldError>
              ) : (
                <FieldDescription>
                  {t("suppliers.form.urlHint")}
                </FieldDescription>
              )}
            </Field>
            <Field data-invalid={tried && bad.key}>
              <FieldLabel htmlFor="sup-key">
                {t("suppliers.form.key")}
              </FieldLabel>
              <Input
                id="sup-key"
                type="password"
                autoComplete="off"
                value={key}
                placeholder={creating ? "fl-sync-…" : supplier.hint}
                aria-invalid={tried && bad.key}
                onChange={(e) => setKey(e.target.value)}
              />
              {tried && bad.key ? (
                <FieldError>{t("suppliers.form.keyInvalid")}</FieldError>
              ) : (
                <FieldDescription>
                  {t(
                    creating
                      ? "suppliers.form.keyHint"
                      : "suppliers.form.keyKeep"
                  )}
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
              {creating ? t("suppliers.connect") : t("common.save")}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

function DeleteSupplierDialog({
  supplier,
  onClose,
}: {
  supplier: Supplier | null
  onClose: () => void
}) {
  const { t } = useTranslation()
  const remove = useMutation({
    mutationFn: (s: Supplier) => deleteSupplier(s.id),
    onSuccess: (_, s) => {
      toast.success(t("suppliers.deleted", { name: s.name }))
      onClose()
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  return (
    <AlertDialog open={supplier !== null} onOpenChange={(o) => !o && onClose()}>
      <AlertDialogContent size="sm">
        <AlertDialogHeader>
          <AlertDialogTitle>
            {t("suppliers.deleteTitle", { name: supplier?.name ?? "" })}
          </AlertDialogTitle>
          <AlertDialogDescription>
            {supplier?.upstreams
              ? t("suppliers.deleteDescription", { count: supplier.upstreams })
              : t("suppliers.deleteDescriptionNone")}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            disabled={remove.isPending}
            onClick={(e) => {
              e.preventDefault()
              if (supplier) remove.mutate(supplier)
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
