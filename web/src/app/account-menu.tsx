import { useState } from "react"
import { zodResolver } from "@hookform/resolvers/zod"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import {
  Check,
  ChevronsUpDown,
  DoorOpen,
  Languages,
  LogOut,
  Monitor,
  Moon,
  Plus,
  Sun,
  UserCog,
} from "lucide-react"
import { useForm, useWatch } from "react-hook-form"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"
import { z } from "zod"

import { leaveAccount } from "@/api/accounts"
import { setCurrentAccount } from "@/api/client"
import { openMe } from "@/app/me-dialog"
import { createMyAccount, meQuery } from "@/api/session"
import type { MeMembership } from "@/api/types"
import { isPlatform } from "@/app/can"
import {
  AccountKindIcon,
  AccountKindTile,
  MemberCount,
} from "@/components/account-kind"
import { useSignOut } from "@/app/session"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu"
import {
  type LanguagePref,
  type Theme,
  usePreferences,
} from "@/hooks/use-preferences"
import { LANGUAGES } from "@/i18n"
import {
  Field,
  FieldError,
  FieldGroup,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { SidebarMenuButton } from "@/components/ui/sidebar"
import { Spinner } from "@/components/ui/spinner"
import { errorText } from "@/i18n/errors"
import { type CustomerRole } from "@/lib/roles"

/**
 * Who is signed in, at the foot of the sidebar: their name and, for a
 * customer, the account this tab acts in. The menu switches accounts,
 * makes a new one, and changes the password or signs out.
 */
export function AccountMenu() {
  const { t } = useTranslation()
  const me = useQuery(meQuery)
  const signOut = useSignOut()
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const [creating, setCreating] = useState(false)
  const member = me.data?.member
  const name = member ? (member.display_name ?? member.username) : ""
  const current = me.data?.current ?? null
  const platform = me.data ? isPlatform(me.data) : false
  const role = !me.data
    ? ""
    : current
      ? t("accountMembers.roleIn", {
          account: current.account_name,
          role: t(`accountMembers.role.${current.role as CustomerRole}`),
        })
      : platform
        ? t(
            `members.role.${me.data.platform_role as "owner" | "operator" | "viewer"}`
          )
        : ""
  const others = (me.data?.accounts ?? []).filter((a) => a.enabled)

  /** Acts in `a` from now on, in this tab; every page reloads its data. */
  const switchTo = async (a: MeMembership) => {
    setCurrentAccount(a.account_id)
    void queryClient.resetQueries()
    await navigate({ to: "/portal" })
  }
  const leave = useMutation({
    mutationFn: leaveAccount,
    onSuccess: async () => {
      setCurrentAccount(null)
      void queryClient.resetQueries()
      toast.success(t("accountSwitch.left"))
      await navigate({ to: "/portal" })
    },
    onError: (e) => toast.error(errorText(t, e)),
  })

  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <SidebarMenuButton size="lg" tooltip={name}>
            {current ? (
              <AccountKindTile kind={current.kind} />
            ) : (
              <span className="flex size-8 shrink-0 items-center justify-center rounded-md bg-muted text-sm font-medium uppercase">
                {name.charAt(0)}
              </span>
            )}
            <span className="flex min-w-0 flex-1 flex-col text-left leading-tight">
              <span className="truncate text-sm font-medium">{name}</span>
              <span className="truncate text-xs text-muted-foreground">
                {role}
              </span>
            </span>
            <ChevronsUpDown className="ml-auto opacity-60" />
          </SidebarMenuButton>
        </DropdownMenuTrigger>
        <DropdownMenuContent
          side="top"
          align="start"
          className="w-(--radix-dropdown-menu-trigger-width) min-w-56"
        >
          <DropdownMenuLabel className="font-normal">
            <span className="block truncate text-sm">{name}</span>
            {member && (
              <span className="block truncate font-mono text-xs text-muted-foreground">
                {member.username}
              </span>
            )}
          </DropdownMenuLabel>
          <DropdownMenuSeparator />
          {!platform && (others.length > 0 || me.data?.can_create_accounts) && (
            <>
              <DropdownMenuLabel className="text-xs text-muted-foreground">
                {t("accountSwitch.accounts")}
              </DropdownMenuLabel>
              <DropdownMenuGroup>
                {others.map((a) => (
                  <DropdownMenuItem
                    key={a.account_id}
                    onSelect={() => void switchTo(a)}
                  >
                    <AccountKindIcon kind={a.kind} />
                    <span className="min-w-0 flex-1 truncate">
                      {a.account_name}
                    </span>
                    <MemberCount kind={a.kind} members={a.members} />
                    {a.account_id === current?.account_id && <Check />}
                  </DropdownMenuItem>
                ))}
                {me.data?.can_create_accounts && (
                  <DropdownMenuItem onSelect={() => setCreating(true)}>
                    <Plus />
                    {t("accountSwitch.create")}
                  </DropdownMenuItem>
                )}
              </DropdownMenuGroup>
              {current && (
                <DropdownMenuGroup>
                  {current.kind === "team" && (
                    <DropdownMenuItem
                      disabled={leave.isPending}
                      onSelect={() => leave.mutate()}
                    >
                      <DoorOpen />
                      {t("accountSwitch.leave", {
                        name: current.account_name,
                      })}
                    </DropdownMenuItem>
                  )}
                </DropdownMenuGroup>
              )}
              <DropdownMenuSeparator />
            </>
          )}
          <DropdownMenuGroup>
            <PreferenceMenus />
          </DropdownMenuGroup>
          <DropdownMenuSeparator />
          {member && (
            <DropdownMenuGroup>
              <DropdownMenuItem onSelect={() => openMe()}>
                <UserCog />
                {t("me.title")}
              </DropdownMenuItem>
            </DropdownMenuGroup>
          )}
          <DropdownMenuSeparator />
          <DropdownMenuGroup>
            <DropdownMenuItem
              disabled={signOut.isPending}
              onSelect={() => signOut.mutate()}
            >
              <LogOut />
              {t("auth.signOut")}
            </DropdownMenuItem>
          </DropdownMenuGroup>
        </DropdownMenuContent>
      </DropdownMenu>
      {creating && (
        <CreateAccountDialog
          onClose={() => setCreating(false)}
          onCreated={(a) => void switchTo(a)}
        />
      )}
    </>
  )
}

const accountSchema = z.object({
  name: z.string().trim().min(1, "accountSwitch.nameRequired"),
  kind: z.enum(["personal", "team"]),
})

/** An account of one's own: personal, or a team to invite people to
 * where the platform lets customers make teams. */
export function CreateAccountDialog({
  onClose,
  onCreated,
}: {
  onClose: () => void
  onCreated: (a: MeMembership) => void
}) {
  const { t } = useTranslation()
  const teams = useQuery(meQuery).data?.can_create_teams ?? false
  const form = useForm<z.infer<typeof accountSchema>>({
    resolver: zodResolver(accountSchema),
    defaultValues: { name: "", kind: teams ? "team" : "personal" },
  })
  const e = form.formState.errors
  const [kind] = useWatch({ control: form.control, name: ["kind"] })
  const save = useMutation({
    mutationFn: (v: z.infer<typeof accountSchema>) =>
      createMyAccount({ name: v.name.trim(), kind: v.kind }),
    onSuccess: (a) => {
      toast.success(t("accountSwitch.created", { name: a.account_name }))
      onClose()
      onCreated(a)
    },
  })
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="sm:max-w-sm">
        <form
          noValidate
          className="flex flex-col gap-5"
          onSubmit={form.handleSubmit((v) => save.mutate(v))}
        >
          <DialogHeader>
            <DialogTitle>{t("accountSwitch.create")}</DialogTitle>
          </DialogHeader>
          <FieldGroup>
            <Field data-invalid={Boolean(e.name)}>
              <FieldLabel htmlFor="na-name">
                {t("accountSwitch.name")}
              </FieldLabel>
              <Input
                id="na-name"
                autoFocus
                aria-invalid={Boolean(e.name)}
                {...form.register("name")}
              />
              {e.name && (
                <FieldError>{t("accountSwitch.nameRequired")}</FieldError>
              )}
            </Field>
            <Field>
              <div className="grid grid-cols-2 gap-2">
                {(teams
                  ? (["team", "personal"] as const)
                  : (["personal"] as const)
                ).map((k) => (
                  <button
                    key={k}
                    type="button"
                    aria-pressed={kind === k}
                    onClick={() => form.setValue("kind", k)}
                    className={
                      "flex flex-col gap-0.5 rounded-md border bg-card p-2.5 text-left transition-colors hover:bg-muted/50" +
                      (kind === k ? " border-primary bg-primary/5" : "")
                    }
                  >
                    <span className="flex items-center gap-1.5 text-sm font-medium">
                      <AccountKindIcon kind={k} />
                      {t(`accountSwitch.kind.${k}`)}
                    </span>
                    <span className="text-xs text-muted-foreground">
                      {t(`accountSwitch.kindHint.${k}`)}
                    </span>
                  </button>
                ))}
              </div>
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
              {t("accountSwitch.createSubmit")}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

const THEMES = [
  { value: "light", icon: Sun },
  { value: "dark", icon: Moon },
  { value: "system", icon: Monitor },
] as const

/** Language and theme, each a submenu showing the current choice. Both
 * are kept on the account (`usePreferences`), so they follow the person. */
function PreferenceMenus() {
  const { t } = useTranslation()
  const { language, theme, setLanguage, setTheme } = usePreferences()
  const lang = LANGUAGES.find((l) => l.code === language)
  const current = THEMES.find((m) => m.value === theme) ?? THEMES[2]
  return (
    <>
      <DropdownMenuSub>
        <DropdownMenuSubTrigger>
          <Languages />
          {t("shell.language")}
          <span className="ml-auto text-xs text-muted-foreground">
            {lang?.label ?? t("settings.me.languageAuto")}
          </span>
        </DropdownMenuSubTrigger>
        <DropdownMenuSubContent>
          <DropdownMenuRadioGroup
            value={language}
            onValueChange={(l) => setLanguage(l as LanguagePref)}
          >
            <DropdownMenuRadioItem value="auto">
              {t("settings.me.languageAuto")}
            </DropdownMenuRadioItem>
            {LANGUAGES.map((l) => (
              <DropdownMenuRadioItem key={l.code} value={l.code}>
                {l.label}
              </DropdownMenuRadioItem>
            ))}
          </DropdownMenuRadioGroup>
        </DropdownMenuSubContent>
      </DropdownMenuSub>
      <DropdownMenuSub>
        <DropdownMenuSubTrigger>
          <current.icon />
          {t("shell.theme")}
          <span className="ml-auto text-xs text-muted-foreground">
            {t(`theme.${current.value}`)}
          </span>
        </DropdownMenuSubTrigger>
        <DropdownMenuSubContent>
          <DropdownMenuRadioGroup
            value={theme}
            onValueChange={(v) => setTheme(v as Theme)}
          >
            {THEMES.map((m) => (
              <DropdownMenuRadioItem key={m.value} value={m.value}>
                <m.icon />
                {t(`theme.${m.value}`)}
              </DropdownMenuRadioItem>
            ))}
          </DropdownMenuRadioGroup>
        </DropdownMenuSubContent>
      </DropdownMenuSub>
    </>
  )
}
