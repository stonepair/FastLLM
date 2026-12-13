/**
 * Search everywhere (⌘K / Ctrl+K): the console's pages, its upstreams,
 * API keys, accounts and models from the lists already loaded, things to
 * create, and a request by the id a client got back. Nothing is fetched
 * for it beyond those lists, and only while it is open.
 */

import { useEffect, useMemo, useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"

import { openMe } from "@/app/me-dialog"
import {
  Activity,
  Boxes,
  IdCard,
  KeyRound,
  Layers,
  Plus,
  Server,
  UsersRound,
} from "lucide-react"
import { useTranslation } from "react-i18next"

import { usersQuery } from "@/api/accounts"
import { upstreamsQuery } from "@/api/upstreams"
import { apiKeysQuery } from "@/api/api-keys"
import { useCanWrite } from "@/app/can"
import type { NavGroup } from "@/app/nav"
import {
  Command,
  CommandDialog,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
  CommandSeparator,
  CommandShortcut,
} from "@/components/ui/command"

/** What a request id looks like: the gateway's UUIDv7, or any id a
 * client sent (visible ASCII, no spaces, long enough not to be a word). */
const REQUEST_ID = /^[\x21-\x7e]{16,128}$/

/** Opens with ⌘K / Ctrl+K, and with `open` from a button. */
export function useCommandShortcut(): [boolean, (open: boolean) => void] {
  const [open, setOpen] = useState(false)
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key.toLowerCase() === "k" && (e.metaKey || e.ctrlKey)) {
        e.preventDefault()
        setOpen((o) => !o)
      }
    }
    window.addEventListener("keydown", onKey)
    return () => window.removeEventListener("keydown", onKey)
  }, [])
  return [open, setOpen]
}

export function CommandMenu({
  open,
  onOpenChange,
  nav,
  portal,
}: {
  open: boolean
  onOpenChange: (open: boolean) => void
  nav: NavGroup[]
  portal: boolean
}) {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const [q, setQ] = useState("")
  // The platform's lists, loaded only while searching there.
  const on = open && !portal
  const upstreams = useQuery({ ...upstreamsQuery, enabled: on })
  const apiKeys = useQuery({ ...apiKeysQuery, enabled: on })
  const users = useQuery({ ...usersQuery, enabled: on })
  const canUpstreams = useCanWrite("upstreams")
  const canApiKeys = useCanWrite("api_keys")
  const canAccounts = useCanWrite("accounts")

  const go = (to: string, search?: Record<string, unknown>) => {
    onOpenChange(false)
    setQ("")
    void navigate({ to, search })
  }
  const models = useMemo(
    () =>
      [
        ...new Set(
          (upstreams.data ?? []).flatMap((c) => c.models.map((m) => m.model))
        ),
      ].sort(),
    [upstreams.data]
  )
  const id = q.trim()
  const asRequest = !portal && REQUEST_ID.test(id) && !id.includes(" ")
  const pages = nav.flatMap((g) => g.items).filter((i) => i.under === undefined)
  const create = [
    {
      can: canUpstreams,
      to: "/upstreams/new",
      icon: Server,
      label: "upstreams.create",
    },
    {
      can: canApiKeys,
      to: "/api-keys/new",
      icon: KeyRound,
      label: "apiKeys.create",
    },
    {
      can: canAccounts,
      to: "/users/new",
      icon: IdCard,
      label: "accounts.create",
    },
    {
      can: canAccounts,
      to: "/teams/new",
      icon: UsersRound,
      label: "accounts.createTeam",
    },
    {
      can: canUpstreams,
      to: "/groups/new",
      icon: Layers,
      label: "groups.create",
    },
  ] as const

  return (
    <CommandDialog
      open={open}
      onOpenChange={(o) => {
        onOpenChange(o)
        if (!o) setQ("")
      }}
      title={t("shell.search")}
      description={t("shell.searchPlaceholder")}
      className="sm:max-w-xl"
    >
      <Command>
        <CommandInput
          placeholder={t("shell.searchPlaceholder")}
          value={q}
          onValueChange={setQ}
        />
        <CommandList className="max-h-[min(60vh,28rem)]">
          <CommandEmpty>{t("shell.noResults")}</CommandEmpty>
          {asRequest && (
            <CommandGroup>
              <CommandItem
                value={`request ${id}`}
                onSelect={() => go("/logs", { request: id })}
              >
                <Activity />
                <span className="truncate">{t("shell.requestId", { id })}</span>
              </CommandItem>
            </CommandGroup>
          )}
          <CommandGroup heading={t("shell.pages")}>
            {pages.map((p) => (
              <CommandItem
                key={p.path}
                value={`page ${t(`nav.${p.key}`)} ${p.path}`}
                onSelect={() => {
                  if (p.key !== "me") return go(p.path)
                  onOpenChange(false)
                  openMe()
                }}
              >
                <p.icon />
                {t(`nav.${p.key}`)}
              </CommandItem>
            ))}
          </CommandGroup>
          {!portal && (
            <>
              <CommandSeparator />
              <CommandGroup heading={t("shell.actions")}>
                {create
                  .filter((c) => c.can)
                  .map((c) => (
                    <CommandItem
                      key={c.to}
                      value={`create ${t(c.label)}`}
                      onSelect={() => go(c.to)}
                    >
                      <Plus />
                      {t(c.label)}
                      <CommandShortcut>
                        <c.icon />
                      </CommandShortcut>
                    </CommandItem>
                  ))}
              </CommandGroup>
              {(upstreams.data?.length ?? 0) > 0 && (
                <CommandGroup heading={t("shell.upstreams")}>
                  {upstreams.data!.map((c) => (
                    <CommandItem
                      key={c.id}
                      value={`upstream ${c.name} ${c.base_url}`}
                      onSelect={() => go(`/upstreams/${c.sid}`)}
                    >
                      <Server />
                      <span className="truncate">{c.name}</span>
                      <span className="ml-auto truncate text-xs text-muted-foreground">
                        {c.base_url.replace(/^https?:\/\//, "")}
                      </span>
                    </CommandItem>
                  ))}
                </CommandGroup>
              )}
              {(apiKeys.data?.length ?? 0) > 0 && (
                <CommandGroup heading={t("shell.apiKeys")}>
                  {apiKeys.data!.map((k) => (
                    <CommandItem
                      key={k.id}
                      value={`api key ${k.name} ${k.hint}`}
                      onSelect={() => go(`/api-keys/${k.sid}`)}
                    >
                      <KeyRound />
                      <span className="truncate">{k.name}</span>
                      <span className="ml-auto font-mono text-xs text-muted-foreground">
                        {k.hint}
                      </span>
                    </CommandItem>
                  ))}
                </CommandGroup>
              )}
              {(users.data?.length ?? 0) > 0 && (
                <CommandGroup heading={t("shell.accounts")}>
                  {users.data!.map((u) => (
                    <CommandItem
                      key={u.id}
                      value={`account ${u.name}`}
                      onSelect={() => go(`/users/${u.sid}`)}
                    >
                      <IdCard />
                      <span className="truncate">{u.name}</span>
                    </CommandItem>
                  ))}
                </CommandGroup>
              )}
              {models.length > 0 && (
                <CommandGroup heading={t("shell.models")}>
                  {models.map((m) => (
                    <CommandItem
                      key={m}
                      value={`model ${m}`}
                      onSelect={() => go("/upstreams", { model: [m] })}
                    >
                      <Boxes />
                      <span className="truncate font-mono text-xs">{m}</span>
                    </CommandItem>
                  ))}
                </CommandGroup>
              )}
            </>
          )}
        </CommandList>
      </Command>
    </CommandDialog>
  )
}
