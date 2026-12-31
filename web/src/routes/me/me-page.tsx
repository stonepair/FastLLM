import { useRef, useState } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import {
  KeyRound,
  Landmark,
  Monitor,
  Moon,
  Palette,
  Search,
  ShieldCheck,
  Sun,
  UserRound,
  Users,
} from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { updateMe, meQuery } from "@/api/session"
import { AccessTokensDialog } from "@/app/access-tokens"
import { isPlatform } from "@/app/can"
import { PasswordDialog } from "@/app/password-dialog"
import { SignInsDialog } from "@/app/sign-ins"
import { cn } from "@/lib/utils"
import { QueryError } from "@/components/query-error"
import { Button } from "@/components/ui/button"

import { Input } from "@/components/ui/input"
import { LoadingBlock } from "@/components/ui/empty"
import { Spinner } from "@/components/ui/spinner"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import {
  type LanguagePref,
  type Theme,
  usePreferences,
} from "@/hooks/use-preferences"
import { LANGUAGES } from "@/i18n"
import { errorText } from "@/i18n/errors"
import { type CustomerRole } from "@/lib/roles"
import { AccountKindIcon, MemberCount } from "@/components/account-kind"
import { Badge } from "@/components/ui/badge"
import { relativeTime } from "@/lib/format"

const THEMES = [
  { value: "light", icon: Sun },
  { value: "dark", icon: Moon },
  { value: "system", icon: Monitor },
] as const

/**
 * The signed-in person's own settings, the same for the platform's owners
 * and every customer, shown in the personal settings dialog
 * (`app/me-dialog.tsx`). What is theirs whichever account they act in:
 * name, language and theme, password, where they are signed in, and
 * access tokens for scripts.
 */
export function MeSettings() {
  const { t, i18n } = useTranslation()
  const me = useQuery(meQuery)
  const prefs = usePreferences()
  const [dialog, setDialog] = useState<
    "password" | "signIns" | "tokens" | null
  >(null)

  const panel = useRef<HTMLDivElement>(null)
  const [selected, setSelected] = useState("profile")
  const [search, setSearch] = useState("")
  if (me.error) return <QueryError error={me.error} retry={me.refetch} />
  const person = me.data?.member
  if (!me.data || !person) return <LoadingBlock className="h-64 w-full" />
  const role = isPlatform(me.data)
    ? t(
        `members.role.${me.data.platform_role as "owner" | "operator" | "viewer"}`
      )
    : me.data.current
      ? t("accountMembers.roleIn", {
          account: me.data.current.account_name,
          role: t(
            `accountMembers.role.${me.data.current.role as CustomerRole}`
          ),
        })
      : null

  const sections = [
    {
      id: "profile",
      title: t("me.profile"),
      icon: UserRound,
      terms: [
        t("auth.username"),
        t("me.displayName"),
        person.username,
        person.display_name,
      ],
    },
    ...(!isPlatform(me.data) && me.data.accounts.length
      ? [
          {
            id: "accounts",
            title: t("me.accounts"),
            icon: Users,
            terms: me.data.accounts.map((a) => a.account_name),
          },
        ]
      : []),
    ...(!isPlatform(me.data) && me.data.orgs.length
      ? [
          {
            id: "orgs",
            title: t("me.orgs"),
            icon: Landmark,
            terms: me.data.orgs.map((o) => o.name),
          },
        ]
      : []),
    {
      id: "preferences",
      title: t("me.preferences"),
      icon: Palette,
      terms: [
        t("shell.language"),
        t("shell.theme"),
        ...THEMES.map((m) => t(`theme.${m.value}`)),
        ...LANGUAGES.map((l) => l.label),
      ],
    },
    {
      id: "security",
      title: t("me.security"),
      icon: ShieldCheck,
      terms: [
        t("auth.changePassword"),
        t("signIns.title"),
        t("me.securityHint"),
      ],
    },
    {
      id: "tokens",
      title: t("pat.title"),
      icon: KeyRound,
      terms: [t("me.tokensHint"), t("me.tokensAction")],
    },
  ]
  const query = search.trim().toLowerCase()
  const matches = sections.filter((item) =>
    [item.title, ...item.terms].some((term) =>
      term?.toLowerCase().includes(query)
    )
  )
  const sectionProps = (id: string) => ({
    id: "me-section-" + id,
    visible: matches.some((item) => item.id === id),
  })
  const active = matches.find((item) => item.id === selected) ?? matches[0]
  function jumpTo(id: string) {
    setSelected(id)
    const section = document.getElementById("me-section-" + id)
    section?.focus({ preventScroll: true })
    section?.scrollIntoView({ block: "start", inline: "nearest" })
  }
  return (
    <div className="flex min-h-0 flex-1 flex-col md:flex-row">
      <nav
        aria-label={t("me.title")}
        className="flex shrink-0 gap-2 border-b p-3 md:w-56 md:flex-col md:gap-3 md:overflow-y-auto md:border-r md:border-b-0 md:p-4"
      >
        <div className="relative min-w-0 flex-1 md:flex-none">
          <Search
            aria-hidden
            className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground"
          />
          <Input
            type="search"
            aria-label={t("common.search")}
            placeholder={t("common.search")}
            className="h-8 border-transparent bg-muted pl-9 shadow-none"
            value={search}
            onChange={(e) => {
              setSearch(e.target.value)
              setSelected("profile")
              panel.current?.scrollTo(0, 0)
            }}
          />
        </div>
        {active && (
          <select
            aria-label={t("me.title")}
            className="h-8 max-w-1/2 rounded-lg bg-muted px-2 text-sm md:hidden"
            value={active.id}
            onChange={(e) => jumpTo(e.target.value)}
          >
            {matches.map((item) => (
              <option key={item.id} value={item.id}>
                {item.title}
              </option>
            ))}
          </select>
        )}
        <div className="hidden gap-1 md:flex md:flex-col">
          {matches.map(({ id, title, icon: Icon }) => (
            <button
              key={id}
              type="button"
              aria-current={active?.id === id ? "true" : undefined}
              aria-controls={"me-section-" + id}
              onClick={() => jumpTo(id)}
              className={cn(
                "flex shrink-0 items-center gap-2.5 rounded-lg px-2.5 py-2 text-left whitespace-nowrap transition-colors hover:bg-muted focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring",
                active?.id === id && "bg-foreground/10 font-medium",
                !query && id === "preferences" && "md:mt-3"
              )}
            >
              <Icon className="size-4 shrink-0" />
              {title}
            </button>
          ))}
        </div>
      </nav>
      <div
        ref={panel}
        onScroll={({ currentTarget }) => {
          const current = document.getElementById("me-section-" + active?.id)
          if (!current) return
          const bounds = currentTarget.getBoundingClientRect()
          const top = current.getBoundingClientRect().top
          // Near the end several destinations share the same scroll position.
          const atEnd =
            currentTarget.scrollTop + currentTarget.clientHeight >=
            currentTarget.scrollHeight - 1
          if (atEnd && top >= bounds.top && top < bounds.bottom) return
          const first = Array.from(
            currentTarget.querySelectorAll("section:not([hidden])")
          ).find((el) => el.getBoundingClientRect().bottom > bounds.top + 24)
          if (first) setSelected(first.id.slice("me-section-".length))
        }}
        className="flex min-h-0 min-w-0 flex-1 flex-col gap-7 overflow-y-auto overscroll-contain px-4 py-5 sm:px-6"
      >
        {!active && (
          <p role="status" className="py-12 text-center text-muted-foreground">
            {t("shell.noResults")}
          </p>
        )}
        <Section
          {...sectionProps("profile")}
          title={t("me.profile")}
          description={t("me.profileHint")}
        >
          <div className="flex items-center justify-between gap-4 py-4">
            <div className="min-w-0">
              <p>{t("auth.username")}</p>
              <p className="mt-1 text-xs text-muted-foreground">
                {[
                  role,
                  person.created_at > 0 &&
                    t("me.since", {
                      when: relativeTime(
                        person.created_at * 1000,
                        i18n.language
                      ),
                    }),
                ]
                  .filter(Boolean)
                  .join(" · ")}
              </p>
            </div>
            <div className="flex min-w-0 items-center gap-3">
              <span className="truncate">{person.username}</span>
              <span
                aria-hidden
                className="flex size-9 shrink-0 items-center justify-center rounded-full bg-muted text-base font-medium uppercase"
              >
                {Array.from(person.display_name || person.username)[0]}
              </span>
            </div>
          </div>
          <DisplayName
            key={person.display_name ?? ""}
            saved={person.display_name}
            username={person.username}
          />
        </Section>

        {!isPlatform(me.data) && me.data.accounts.length > 0 && (
          <Section
            {...sectionProps("accounts")}
            title={t("me.accounts")}
            description={t("me.accountsHint")}
          >
            <ul className="flex flex-col divide-y">
              {[...me.data.accounts]
                .sort(
                  (a, b) =>
                    Number(b.kind === "personal") -
                      Number(a.kind === "personal") ||
                    a.account_name.localeCompare(b.account_name)
                )
                .map((a) => (
                  <li
                    key={a.account_id}
                    className="flex items-center gap-2.5 py-4 text-sm"
                  >
                    <AccountKindIcon kind={a.kind} />
                    <span className="min-w-0 truncate font-medium">
                      {a.kind === "personal"
                        ? t("accountSwitch.kind.personal")
                        : a.account_name}
                    </span>
                    <MemberCount kind={a.kind} members={a.members} />
                    <span className="ml-auto flex items-center gap-1.5">
                      {!a.enabled && (
                        <Badge variant="outline" className="text-warning">
                          {t("me.accountDisabled")}
                        </Badge>
                      )}
                      <Badge
                        variant="outline"
                        className="font-normal text-muted-foreground"
                      >
                        {t(`accountMembers.role.${a.role as CustomerRole}`)}
                      </Badge>
                    </span>
                  </li>
                ))}
            </ul>
          </Section>
        )}

        {!isPlatform(me.data) && me.data.orgs.length > 0 && (
          <Section
            {...sectionProps("orgs")}
            title={t("me.orgs")}
            description={t("me.orgsHint")}
          >
            <ul className="flex flex-col divide-y">
              {me.data.orgs.map((o) => (
                <li
                  key={o.id}
                  className="flex items-center gap-2.5 py-4 text-sm"
                >
                  <Landmark className="size-4 shrink-0 text-muted-foreground" />
                  <span className="min-w-0 truncate font-medium">{o.name}</span>
                  <Badge
                    variant="outline"
                    className="ml-auto font-normal text-muted-foreground"
                  >
                    {t(o.admin ? "me.orgAdmin" : "me.orgMember")}
                  </Badge>
                </li>
              ))}
            </ul>
          </Section>
        )}

        <Section
          {...sectionProps("preferences")}
          title={t("me.preferences")}
          description={t("me.preferencesHint")}
        >
          <div className="flex flex-wrap items-center justify-between gap-3 py-4">
            <span>{t("shell.language")}</span>
            <ToggleGroup
              type="single"
              variant="outline"
              size="sm"
              aria-label={t("shell.language")}
              className="flex-wrap justify-start"
              value={prefs.language}
              onValueChange={(v) => v && prefs.setLanguage(v as LanguagePref)}
            >
              <ToggleGroupItem value="auto">
                {t("settings.me.languageAuto")}
              </ToggleGroupItem>
              {LANGUAGES.map((l) => (
                <ToggleGroupItem key={l.code} value={l.code}>
                  {l.label}
                </ToggleGroupItem>
              ))}
            </ToggleGroup>
          </div>
          <div className="flex flex-wrap items-center justify-between gap-3 py-4">
            <span>{t("shell.theme")}</span>
            <ToggleGroup
              type="single"
              variant="outline"
              size="sm"
              aria-label={t("shell.theme")}
              className="flex-wrap justify-start"
              value={prefs.theme}
              onValueChange={(v) => v && prefs.setTheme(v as Theme)}
            >
              {THEMES.map((m) => (
                <ToggleGroupItem key={m.value} value={m.value}>
                  <m.icon />
                  {t(`theme.${m.value}`)}
                </ToggleGroupItem>
              ))}
            </ToggleGroup>
          </div>
        </Section>

        <Section
          {...sectionProps("security")}
          title={t("me.security")}
          description={t("me.securityHint")}
        >
          <Action
            label={t("auth.changePassword")}
            hint={t("auth.changePasswordHint")}
            button={t("me.change")}
            onClick={() => setDialog("password")}
          />
          <Action
            label={t("signIns.title")}
            hint={t("me.signInsHint")}
            button={t("me.manage")}
            onClick={() => setDialog("signIns")}
          />
        </Section>

        <Section
          {...sectionProps("tokens")}
          title={t("pat.title")}
          description={t("me.tokensHint")}
        >
          <Action
            label={t("pat.title")}
            hint={t("me.tokensAction")}
            button={t("me.manage")}
            onClick={() => setDialog("tokens")}
          />
        </Section>
      </div>
      {dialog === "password" && (
        <PasswordDialog onClose={() => setDialog(null)} />
      )}
      {dialog === "signIns" && (
        <SignInsDialog onClose={() => setDialog(null)} />
      )}
      {dialog === "tokens" && (
        <AccessTokensDialog onClose={() => setDialog(null)} />
      )}
    </div>
  )
}

function Section({
  id,
  visible,
  title,
  description,
  children,
}: {
  id: string
  visible: boolean
  title: string
  description: string
  children: React.ReactNode
}) {
  return (
    <section
      id={id}
      tabIndex={-1}
      aria-label={title}
      hidden={!visible}
      className="shrink-0 scroll-mt-5 outline-none"
    >
      <h2 className="text-base font-semibold">{title}</h2>
      <p className="mt-1 mb-3 text-sm text-muted-foreground">{description}</p>
      <div className="divide-y divide-border/60">{children}</div>
    </section>
  )
}

/** A row that opens something: what it is, and a button. */
function Action({
  label,
  hint,
  button,
  onClick,
}: {
  label: string
  hint: string
  button: string
  onClick: () => void
}) {
  return (
    <div className="flex items-center justify-between gap-4 py-4">
      <div className="flex flex-col gap-0.5">
        <span className="text-sm font-medium">{label}</span>
        <span className="text-sm text-muted-foreground">{hint}</span>
      </div>
      <Button variant="secondary" size="sm" onClick={onClick}>
        {button}
      </Button>
    </div>
  )
}

/** The name others see, saved on its own. Empty shows the username. */
function DisplayName({
  saved,
  username,
}: {
  saved: string | null
  username: string
}) {
  const { t } = useTranslation()
  const [value, setValue] = useState(saved ?? "")
  const next = value.trim()
  const save = useMutation({
    mutationFn: () => updateMe({ display_name: next || null }),
    onSuccess: () => toast.success(t("me.nameSaved")),
    onError: (e) => toast.error(errorText(t, e)),
  })
  const dirty = next !== (saved ?? "")
  return (
    <div className="flex flex-col gap-3 py-4 sm:flex-row sm:items-center sm:justify-between">
      <div>
        <label htmlFor="me-display-name">{t("me.displayName")}</label>
        <p className="mt-1 text-xs text-muted-foreground">
          {t("me.displayNameHint")}
        </p>
      </div>
      <form
        className="flex min-w-0 items-center gap-2 sm:w-64 sm:shrink-0"
        onSubmit={(e) => {
          e.preventDefault()
          if (dirty && next.length <= 64) save.mutate()
        }}
      >
        <Input
          id="me-display-name"
          className="h-8 min-w-0 border-transparent bg-muted shadow-none"
          value={value}
          maxLength={64}
          placeholder={username}
          onChange={(e) => setValue(e.target.value)}
        />
        {dirty && (
          <Button size="sm" type="submit" disabled={save.isPending}>
            {save.isPending && <Spinner data-icon="inline-start" />}
            {t("common.save")}
          </Button>
        )}
      </form>
    </div>
  )
}
