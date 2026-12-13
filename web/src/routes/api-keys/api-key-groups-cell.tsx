/**
 * A API key's groups, changed in place from the API key list: the cell shows
 * how many upstreams and models they reach; clicking opens a searchable
 * checklist of groups, each a tag with its model count (which opens the
 * group's models), and each tick saves at once (after sub2api's key list). A API key billed to an account
 * may use only the account's groups, so the others are shown but cannot
 * be picked, with the reason; the last group cannot be removed, since a
 * API key must have one.
 */

import { type ReactNode, useMemo, useState } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import { ChevronsUpDown, Server } from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { updateApiKey } from "@/api/api-keys"
import { upstreamsQuery } from "@/api/upstreams"
import type { ApiKey, Group, User } from "@/api/types"
import { Checkbox } from "@/components/ui/checkbox"
import { Input } from "@/components/ui/input"
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover"
import { Spinner } from "@/components/ui/spinner"
import { errorText } from "@/i18n/errors"
import { cn } from "@/lib/utils"
import { ModelStack } from "@/components/model-stack"
import { GroupModelsTag, offeredModels } from "@/routes/groups/group-models"

export function ApiKeyGroupsCell({
  apiKey: tk,
  groups,
  all,
  account,
  canWrite,
}: {
  apiKey: ApiKey
  /** The API key's groups. */
  groups: Group[]
  /** Every group, to pick from. */
  all: Group[]
  /** The account the API key is billed to: a customer's bounds the
   * groups it may use, an admin's own does not. */
  account?: User
  canWrite: boolean
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const [query, setQuery] = useState("")
  const save = useMutation({
    mutationFn: (next: number[]) => updateApiKey(tk.id, { groups: next }),
    onSuccess: (saved) =>
      toast.success(t("apiKeys.groupsSaved", { name: saved.name })),
    onError: (e) => toast.error(errorText(t, e)),
  })
  // While saving, show what was asked for, so a tick does not flicker back.
  const current = new Set(save.isPending ? (save.variables ?? []) : tk.groups)
  // A customer's account bounds the groups; an admin's own account may
  // use every group (its `groups` list is empty, not a limit).
  const allowed = account && !account.admin ? new Set(account.groups) : null
  const shown = useMemo(() => {
    const q = query.trim().toLowerCase()
    return [...all]
      .sort((a, b) => a.name.localeCompare(b.name))
      .filter((g) => !q || g.name.toLowerCase().includes(q))
  }, [all, query])

  function toggle(id: number, on: boolean) {
    const next = new Set(current)
    if (on) next.add(id)
    else next.delete(id)
    save.mutate([...next].sort((a, b) => a - b))
  }

  // What the key's groups reach: upstreams and models, each once.
  const upstreams = useQuery(upstreamsQuery)
  const reach = useMemo(() => {
    const ids = new Set(groups.flatMap((g) => g.upstreams.map((m) => m.id)))
    const chs = (upstreams.data ?? []).filter((c) => ids.has(c.id))
    // Withheld models left out: the key cannot ask for them.
    return { upstreams: chs.length, models: offeredModels(groups, chs) }
  }, [groups, upstreams.data])

  const tags =
    groups.length === 0 ? (
      <span className="text-sm text-destructive">{t("apiKeys.noGroups")}</span>
    ) : (
      <span
        className="flex items-center gap-1.5"
        aria-label={t("apiKeys.reach", {
          upstreams: reach.upstreams,
          models: reach.models.length,
        })}
      >
        <ReachPill
          icon={<Server className="size-3.5 shrink-0 text-muted-foreground" />}
          count={reach.upstreams}
        />
        <ReachPill
          icon={<ModelStack models={reach.models} />}
          count={reach.models.length}
        />
      </span>
    )
  if (!canWrite) return tags

  return (
    <Popover
      open={open}
      onOpenChange={(o) => {
        setOpen(o)
        if (!o) setQuery("")
      }}
    >
      <PopoverTrigger asChild>
        <button
          type="button"
          onClick={(e) => e.stopPropagation()}
          aria-label={t("apiKeys.changeGroups", { name: tk.name })}
          className="group/groups -mx-1.5 flex items-center gap-1 rounded-md px-1.5 py-1 hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none"
        >
          {tags}
          {save.isPending ? (
            <Spinner className="size-3.5 text-muted-foreground" />
          ) : (
            <ChevronsUpDown className="size-3.5 text-muted-foreground opacity-0 transition-opacity group-hover/groups:opacity-100 group-focus-visible/groups:opacity-100" />
          )}
        </button>
      </PopoverTrigger>
      <PopoverContent
        align="start"
        className="w-72 gap-0 p-0"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="border-b p-2">
          <Input
            autoFocus
            className="h-8"
            placeholder={t("apiKeys.groupSearch")}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
        </div>
        <ul className="max-h-72 overflow-y-auto p-1">
          {shown.length === 0 ? (
            <li className="px-2 py-6 text-center text-sm text-muted-foreground">
              {t("apiKeys.groupNoMatch")}
            </li>
          ) : (
            shown.map((g) => {
              const on = current.has(g.id)
              const outside = allowed !== null && !allowed.has(g.id) && !on
              const last = on && current.size === 1
              const disabled = outside || last || save.isPending
              const why = outside
                ? t("apiKeys.groupOutside", { account: account?.name ?? "" })
                : last
                  ? t("apiKeys.groupLast")
                  : undefined
              return (
                <li key={g.id}>
                  <label
                    title={why}
                    className={cn(
                      "flex cursor-pointer items-center gap-2.5 rounded-sm px-2 py-1.5 text-sm hover:bg-muted",
                      disabled &&
                        "cursor-not-allowed opacity-60 hover:bg-transparent"
                    )}
                  >
                    <Checkbox
                      checked={on}
                      disabled={disabled}
                      onCheckedChange={(v) => toggle(g.id, v === true)}
                    />
                    <span className="flex min-w-0 flex-1 flex-col items-start gap-0.5">
                      <span className="flex w-full min-w-0 items-center gap-2">
                        <GroupModelsTag id={g.id} name={g.name} apart />
                      </span>
                      {why && (
                        <span className="truncate text-xs text-muted-foreground">
                          {why}
                        </span>
                      )}
                    </span>
                  </label>
                </li>
              )
            })
          )}
        </ul>
      </PopoverContent>
    </Popover>
  )
}

/** A count after its icon, `×3`: upstreams or models a key reaches. */
function ReachPill({ icon, count }: { icon: ReactNode; count: number }) {
  return (
    <span
      aria-hidden
      className="inline-flex h-6 shrink-0 items-center gap-1 rounded-md bg-muted px-1.5 text-xs font-medium whitespace-nowrap tabular-nums"
    >
      {icon}
      <span className="text-muted-foreground">×</span>
      {count}
    </span>
  )
}
