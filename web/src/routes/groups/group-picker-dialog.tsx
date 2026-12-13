/**
 * Picks groups to add something to: the groups offered, searched by
 * name, description or short id, drawn a batch at a time as the list
 * scrolls, and checked; the caller saves them. An upstream's page and an
 * API key's page share it.
 */

import { useEffect, useMemo, useRef, useState } from "react"
import { useMutation } from "@tanstack/react-query"
import { Check, Search } from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import type { Group } from "@/api/types"
import { GroupTile } from "@/components/group-tag"
import { RatioBadge } from "@/components/ratio-badge"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { Input } from "@/components/ui/input"
import { Spinner } from "@/components/ui/spinner"
import { errorText } from "@/i18n/errors"
import { cn } from "@/lib/utils"

/** Groups drawn at a time. */
const BATCH = 50

export function GroupPickerDialog({
  title,
  hint,
  groups,
  onAdd,
  done,
  onOpenChange,
}: {
  title: string
  hint: string
  /** The groups that may be picked. */
  groups: Group[]
  /** Saves the picked groups. */
  onAdd: (picked: Group[]) => Promise<unknown>
  /** The toast once saved, for how many were added. */
  done: (count: number) => string
  onOpenChange: (open: boolean) => void
}) {
  const { t } = useTranslation()
  const [picked, setPicked] = useState<Set<number>>(new Set())
  const [q, setQ] = useState("")
  const matches = useMemo(() => {
    const f = q.trim().toLowerCase()
    return f
      ? groups.filter(
          (g) =>
            g.name.toLowerCase().includes(f) ||
            g.sid.toLowerCase().includes(f) ||
            (g.description?.toLowerCase().includes(f) ?? false)
        )
      : groups
  }, [groups, q])
  // The next batch once the end of the list is near.
  const [shown, setShown] = useState(BATCH)
  const list = useRef<HTMLUListElement | null>(null)
  const end = useRef<HTMLLIElement | null>(null)
  const more = shown < matches.length
  useEffect(() => {
    const el = end.current
    if (!el || !more) return
    const seen = new IntersectionObserver(
      ([e]) => e.isIntersecting && setShown((n) => n + BATCH),
      { root: list.current, rootMargin: "64px" }
    )
    seen.observe(el)
    return () => seen.disconnect()
  }, [more, shown])
  const add = useMutation({
    mutationFn: () => onAdd(groups.filter((g) => picked.has(g.id))),
    onSuccess: () => {
      toast.success(done(picked.size))
      onOpenChange(false)
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  const toggle = (id: number) =>
    setPicked((p) => {
      const next = new Set(p)
      if (next.has(id)) next.delete(id)
      else next.add(id)
      return next
    })
  return (
    <Dialog open onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
          <DialogDescription>{hint}</DialogDescription>
        </DialogHeader>
        {groups.length > 8 && (
          <div className="relative">
            <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
            <Input
              className="h-8 pl-8"
              placeholder={t("groups.searchPlaceholder")}
              aria-label={t("common.search")}
              value={q}
              onChange={(e) => {
                setQ(e.target.value)
                setShown(BATCH)
              }}
            />
          </div>
        )}
        <ul
          ref={list}
          className="-mx-1 flex max-h-80 flex-col gap-1 overflow-y-auto px-1"
        >
          {matches.length === 0 && (
            <li className="px-2 py-6 text-center text-sm text-muted-foreground">
              {t("groups.noMatch")}
            </li>
          )}
          {matches.slice(0, shown).map((g) => {
            const on = picked.has(g.id)
            return (
              <li key={g.id}>
                <button
                  type="button"
                  aria-pressed={on}
                  onClick={() => toggle(g.id)}
                  className={cn(
                    "flex w-full items-center gap-3 rounded-md border p-2.5 text-left transition-colors hover:bg-muted/50",
                    on && "border-primary bg-primary/5"
                  )}
                >
                  <GroupTile id={g.id} name={g.name} size="sm" />
                  <span className="flex min-w-0 flex-1 flex-col">
                    <span className="truncate text-sm font-medium">
                      {g.name}
                    </span>
                    {g.description && (
                      <span className="truncate text-xs text-muted-foreground">
                        {g.description}
                      </span>
                    )}
                  </span>
                  <RatioBadge ppm={g.price_ratio} />
                  <Check
                    className={cn(
                      "size-4 shrink-0 text-primary",
                      !on && "invisible"
                    )}
                  />
                </button>
              </li>
            )
          })}
          {more && <li ref={end} aria-hidden className="h-px shrink-0" />}
        </ul>
        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)}>
            {t("common.cancel")}
          </Button>
          <Button
            disabled={picked.size === 0 || add.isPending}
            onClick={() => add.mutate()}
          >
            {add.isPending && <Spinner data-icon="inline-start" />}
            {picked.size > 0
              ? t("groupPicker.addTo", { count: picked.size })
              : t("groupPicker.add")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
