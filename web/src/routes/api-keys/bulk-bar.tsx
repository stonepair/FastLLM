/**
 * What can be done to several API keys at once, shown above the list while
 * some are ticked: enable, disable, add a group, remove a group, delete
 * (after sub2api's and litellm's bulk actions).
 *
 * Each API key is changed with its own request, so the server's rules hold
 * for every one (a group its account may not use, an API key's last group).
 * API keys it refuses are named in the result, the others still change.
 */

import { useState } from "react"
import { useMutation } from "@tanstack/react-query"
import {
  ChevronDown,
  Minus,
  Plus,
  Power,
  PowerOff,
  Trash2,
  X,
} from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { deleteApiKey, updateApiKey } from "@/api/api-keys"
import type { ApiKey, Group, User } from "@/api/types"
import { GroupTile } from "@/components/group-tag"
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
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import { Spinner } from "@/components/ui/spinner"
import { errorText } from "@/i18n/errors"

/** One API key's change: what to send, or `null` when it needs none. */
type Plan = (tk: ApiKey) => Promise<unknown> | null

export function BulkBar({
  apiKeys,
  groups,
  users,
  onDone,
}: {
  /** The ticked API keys the list shows. */
  apiKeys: ApiKey[]
  groups: Group[]
  users: Map<number, User>
  /** Clears the selection. */
  onDone: () => void
}) {
  const { t } = useTranslation()
  const [deleting, setDeleting] = useState(false)

  const run = useMutation({
    mutationFn: async ({ plan }: { plan: Plan; done: string }) => {
      const failed: string[] = []
      let changed = 0
      // One at a time: a dozen API keys at most in practice, and the
      // server reloads routing after each.
      for (const tk of apiKeys) {
        const req = plan(tk)
        if (!req) continue
        try {
          await req
          changed++
        } catch (e) {
          failed.push(
            `${tk.name}: ${errorText(t, e instanceof Error ? e : new Error(String(e)))}`
          )
        }
      }
      return { changed, failed }
    },
    onSuccess: ({ changed, failed }, { done }) => {
      if (changed > 0)
        toast.success(t(done as "apiKeys.bulk.enabled", { count: changed }))
      if (failed.length > 0)
        toast.error(t("apiKeys.bulk.failed", { count: failed.length }), {
          description: failed.join("\n"),
          duration: 10_000,
        })
      if (failed.length === 0) onDone()
      setDeleting(false)
    },
  })

  const enable = (on: boolean) =>
    run.mutate({
      plan: (tk) =>
        tk.enabled === on ? null : updateApiKey(tk.id, { enabled: on }),
      done: on ? "apiKeys.bulk.enabled" : "apiKeys.bulk.disabled",
    })
  const addGroup = (g: number) =>
    run.mutate({
      plan: (tk) =>
        tk.groups.includes(g)
          ? null
          : updateApiKey(tk.id, {
              groups: [...tk.groups, g].sort((a, b) => a - b),
            }),
      done: "apiKeys.bulk.grouped",
    })
  const removeGroup = (g: number) =>
    run.mutate({
      plan: (tk) =>
        tk.groups.includes(g)
          ? updateApiKey(tk.id, { groups: tk.groups.filter((x) => x !== g) })
          : null,
      done: "apiKeys.bulk.ungrouped",
    })

  // Groups some ticked API key is in, for "remove".
  const held = new Set(apiKeys.flatMap((tk) => tk.groups))
  // A group some ticked API key's account may not use is still offered:
  // API keys it suits change, the rest are reported.
  const accounts = [...new Set(apiKeys.map((tk) => tk.user_id))]
  const sorted = [...groups].sort((a, b) => a.name.localeCompare(b.name))
  const busy = run.isPending

  return (
    <div className="flex flex-wrap items-center gap-2 rounded-md border bg-muted/40 px-3 py-2">
      <span className="text-sm font-medium tabular-nums">
        {t("apiKeys.bulk.selected", { count: apiKeys.length })}
      </span>
      {accounts.length === 1 && (
        <span className="text-xs text-muted-foreground">
          {users.get(accounts[0])?.name ?? `#${accounts[0]}`}
        </span>
      )}
      <div className="ml-auto flex flex-wrap items-center gap-1.5">
        {busy && <Spinner className="text-muted-foreground" />}
        <Button
          size="sm"
          variant="outline"
          disabled={busy}
          onClick={() => enable(true)}
        >
          <Power data-icon="inline-start" />
          {t("apiKeys.bulk.enable")}
        </Button>
        <Button
          size="sm"
          variant="outline"
          disabled={busy}
          onClick={() => enable(false)}
        >
          <PowerOff data-icon="inline-start" />
          {t("apiKeys.bulk.disable")}
        </Button>
        <DropdownMenu>
          <DropdownMenuTrigger asChild>
            <Button
              size="sm"
              variant="outline"
              disabled={busy || groups.length === 0}
            >
              {t("apiKeys.bulk.groups")}
              <ChevronDown data-icon="inline-end" />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuContent align="end" className="w-56">
            <DropdownMenuGroup>
              <DropdownMenuLabel>
                {t("apiKeys.bulk.addGroup")}
              </DropdownMenuLabel>
              {sorted.map((g) => (
                <DropdownMenuItem key={g.id} onSelect={() => addGroup(g.id)}>
                  <Plus />
                  <GroupTile id={g.id} name={g.name} size="sm" />
                  {g.name}
                </DropdownMenuItem>
              ))}
            </DropdownMenuGroup>
            {held.size > 0 && (
              <DropdownMenuGroup>
                <DropdownMenuLabel>
                  {t("apiKeys.bulk.removeGroup")}
                </DropdownMenuLabel>
                {sorted
                  .filter((g) => held.has(g.id))
                  .map((g) => (
                    <DropdownMenuItem
                      key={g.id}
                      onSelect={() => removeGroup(g.id)}
                    >
                      <Minus />
                      <GroupTile id={g.id} name={g.name} size="sm" />
                      {g.name}
                    </DropdownMenuItem>
                  ))}
              </DropdownMenuGroup>
            )}
          </DropdownMenuContent>
        </DropdownMenu>
        <Button
          size="sm"
          variant="outline"
          className="text-destructive hover:text-destructive"
          disabled={busy}
          onClick={() => setDeleting(true)}
        >
          <Trash2 data-icon="inline-start" />
          {t("common.delete")}
        </Button>
        <Button
          size="icon-sm"
          variant="ghost"
          aria-label={t("apiKeys.bulk.clear")}
          disabled={busy}
          onClick={onDone}
        >
          <X />
        </Button>
      </div>
      <AlertDialog
        open={deleting}
        onOpenChange={(o) => !busy && setDeleting(o)}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              {t("apiKeys.bulk.deleteTitle", { count: apiKeys.length })}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {apiKeys.map((tk) => tk.name).join("、")}
              {". "}
              {t("apiKeys.deleteDescription")}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={busy}>
              {t("common.cancel")}
            </AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              disabled={busy}
              onClick={(e) => {
                e.preventDefault()
                run.mutate({
                  plan: (tk) => deleteApiKey(tk.id),
                  done: "apiKeys.bulk.deleted",
                })
              }}
            >
              {busy && <Spinner data-icon="inline-start" />}
              {t("common.delete")}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </div>
  )
}
