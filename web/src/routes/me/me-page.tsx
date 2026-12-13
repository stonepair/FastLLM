import { useState } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import { Landmark, Monitor, Moon, Sun } from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { updateMe, meQuery } from "@/api/session"
import { AccessTokensDialog } from "@/app/access-tokens"
import { isPlatform } from "@/app/can"
import { PasswordDialog } from "@/app/password-dialog"
import { SignInsDialog } from "@/app/sign-ins"
import { FormSection } from "@/components/form-section"
import { QueryError } from "@/components/query-error"
import { Button } from "@/components/ui/button"
import { Field, FieldDescription, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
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

  if (me.error) return <QueryError error={me.error} retry={me.refetch} />
  const person = me.data?.member
  if (!me.data || !person) return <Skeleton className="h-64 w-full" />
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

  return (
    <div className="flex flex-col">
      <div className="flex flex-col">
        <FormSection title={t("me.profile")} description={t("me.profileHint")}>
          <Field>
            <FieldLabel>{t("auth.username")}</FieldLabel>
            <p className="font-mono text-sm">{person.username}</p>
            <FieldDescription>
              {[
                role,
                person.created_at > 0 &&
                  t("me.since", {
                    when: relativeTime(person.created_at * 1000, i18n.language),
                  }),
              ]
                .filter(Boolean)
                .join(" · ")}
            </FieldDescription>
          </Field>
          <DisplayName
            key={person.display_name ?? ""}
            saved={person.display_name}
            username={person.username}
          />
        </FormSection>

        {!isPlatform(me.data) && me.data.accounts.length > 0 && (
          <FormSection
            title={t("me.accounts")}
            description={t("me.accountsHint")}
          >
            <ul className="flex flex-col divide-y rounded-md border">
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
                    className="flex items-center gap-2.5 px-3 py-2 text-sm"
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
          </FormSection>
        )}

        {!isPlatform(me.data) && me.data.orgs.length > 0 && (
          <FormSection title={t("me.orgs")} description={t("me.orgsHint")}>
            <ul className="flex flex-col divide-y rounded-md border">
              {me.data.orgs.map((o) => (
                <li
                  key={o.id}
                  className="flex items-center gap-2.5 px-3 py-2 text-sm"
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
          </FormSection>
        )}

        <FormSection
          title={t("me.preferences")}
          description={t("me.preferencesHint")}
        >
          <Field>
            <FieldLabel>{t("shell.language")}</FieldLabel>
            <ToggleGroup
              type="single"
              variant="outline"
              size="sm"
              className="justify-start"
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
          </Field>
          <Field>
            <FieldLabel>{t("shell.theme")}</FieldLabel>
            <ToggleGroup
              type="single"
              variant="outline"
              size="sm"
              className="justify-start"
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
          </Field>
        </FormSection>

        <FormSection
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
        </FormSection>

        <FormSection title={t("pat.title")} description={t("me.tokensHint")}>
          <Action
            label={t("pat.title")}
            hint={t("me.tokensAction")}
            button={t("me.manage")}
            onClick={() => setDialog("tokens")}
          />
        </FormSection>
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
    <div className="flex items-start justify-between gap-6">
      <div className="flex flex-col gap-0.5">
        <span className="text-sm font-medium">{label}</span>
        <span className="text-sm text-muted-foreground">{hint}</span>
      </div>
      <Button variant="outline" size="sm" onClick={onClick}>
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
    <Field>
      <FieldLabel htmlFor="me-display-name">{t("me.displayName")}</FieldLabel>
      <form
        className="flex max-w-md gap-2"
        onSubmit={(e) => {
          e.preventDefault()
          if (dirty && next.length <= 64) save.mutate()
        }}
      >
        <Input
          id="me-display-name"
          value={value}
          maxLength={64}
          placeholder={username}
          onChange={(e) => setValue(e.target.value)}
        />
        <Button type="submit" disabled={!dirty || save.isPending}>
          {save.isPending && <Spinner data-icon="inline-start" />}
          {t("common.save")}
        </Button>
      </form>
      <FieldDescription>{t("me.displayNameHint")}</FieldDescription>
    </Field>
  )
}
