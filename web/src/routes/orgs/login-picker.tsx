/**
 * Who a new organization admin or team owner is: an existing login, by
 * username, or a new one made now with a suggested username and password
 * (shown once, to hand over). For the organization dialogs, the
 * platform's and an organization admin's alike.
 */

import { useEffect, useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { RefreshCw } from "lucide-react"
import { useTranslation } from "react-i18next"

import { checkLogin, suggestLogin } from "@/api/accounts"
import { checkMemberLogin, suggestMemberLogin } from "@/api/portal"
import type { LoginCheck, NewAccountOwner } from "@/api/types"
import { Button } from "@/components/ui/button"
import {
  Field,
  FieldDescription,
  FieldError,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"

export type LoginPick = {
  mode: "new" | "existing"
  username: string
  password: string
}

export const emptyPick: LoginPick = {
  mode: "new",
  username: "",
  password: "",
}

/** The request's form of a pick. */
export function toOwner(p: LoginPick): NewAccountOwner {
  return p.mode === "new"
    ? { username: p.username.trim(), password: p.password }
    : { username: p.username.trim() }
}

/** Why a pick cannot be saved yet, as a translation key; `null` if it can. */
export function pickProblem(p: LoginPick, check?: LoginCheck): string | null {
  const name = p.username.trim()
  if (name === "") return "orgs.form.loginRequired"
  if (p.mode === "new") {
    if (p.password.length < 8 || p.password.length > 256)
      return "auth.passwordInvalid"
    if (check && !check.free) return "orgs.form.loginTaken"
  } else if (check?.free) return "orgs.form.loginUnknown"
  return null
}

/**
 * The fields. `org`: acting as that organization's admin (the portal's
 * login checks); else the platform's.
 */
export function LoginPicker({
  value,
  onChange,
  onCheck,
  org,
  label,
  showErrors,
}: {
  value: LoginPick
  onChange: (p: LoginPick) => void
  /** The latest check of the username, for the caller's save button. */
  onCheck: (c: LoginCheck | undefined) => void
  org?: number
  label: string
  /** Whether to say what is wrong (after a save was tried). */
  showErrors: boolean
}) {
  const { t } = useTranslation()
  const suggest = () =>
    org === undefined ? suggestLogin() : suggestMemberLogin(undefined, org)
  // A new login starts filled in, once: when the first suggestion
  // arrives, if nothing was typed meanwhile.
  const first = useQuery({
    queryKey: ["logins", "suggest", org ?? "platform"],
    queryFn: suggest,
    staleTime: Infinity,
    gcTime: 0,
    enabled: value.mode === "new",
  })
  const [filled, setFilled] = useState(false)
  if (!filled && first.data && value.mode === "new") {
    setFilled(true)
    if (value.username === "" && value.password === "")
      onChange({
        ...value,
        username: first.data.username,
        password: first.data.password,
      })
  }
  // The username, checked a moment after typing stops.
  const name = value.username.trim()
  const [debounced, setDebounced] = useState(name)
  useEffect(() => {
    const id = setTimeout(() => setDebounced(name), 300)
    return () => clearTimeout(id)
  }, [name])
  const check = useQuery({
    queryKey: ["logins", "check", org ?? "platform", debounced],
    queryFn: ({ signal }) =>
      org === undefined
        ? checkLogin(debounced, signal)
        : checkMemberLogin(debounced, signal, undefined, org),
    enabled: debounced !== "",
    staleTime: 5_000,
  })
  const settled = debounced === name ? check.data : undefined
  useEffect(() => onCheck(settled), [settled, onCheck])
  const problem = pickProblem(value, settled)
  const regenerate = () =>
    void suggest().then((s) =>
      onChange({ ...value, username: s.username, password: s.password })
    )

  return (
    <>
      <Field>
        <FieldLabel>{label}</FieldLabel>
        <ToggleGroup
          type="single"
          variant="outline"
          size="sm"
          spacing={1.5}
          className="justify-start"
          value={value.mode}
          onValueChange={(v) =>
            v &&
            onChange({
              mode: v as LoginPick["mode"],
              username: "",
              password: "",
            })
          }
        >
          <ToggleGroupItem value="new">
            {t("orgs.form.newLogin")}
          </ToggleGroupItem>
          <ToggleGroupItem value="existing">
            {t("orgs.form.existingLogin")}
          </ToggleGroupItem>
        </ToggleGroup>
      </Field>
      <Field data-invalid={showErrors && problem !== null}>
        <FieldLabel htmlFor="org-login">{t("auth.username")}</FieldLabel>
        <div className="flex gap-2">
          <Input
            id="org-login"
            autoComplete="off"
            className="font-mono"
            value={value.username}
            aria-invalid={showErrors && problem !== null}
            onChange={(e) => onChange({ ...value, username: e.target.value })}
          />
          {value.mode === "new" && (
            <Button
              type="button"
              variant="outline"
              size="icon"
              aria-label={t("accounts.form.regenerate")}
              title={t("accounts.form.regenerate")}
              onClick={regenerate}
            >
              <RefreshCw />
            </Button>
          )}
        </div>
        {showErrors && problem ? (
          <FieldError>
            {t(problem as "auth.passwordInvalid", { name })}
          </FieldError>
        ) : (
          <FieldDescription>
            {t(
              value.mode === "new"
                ? "orgs.form.newLoginHint"
                : "orgs.form.existingLoginHint"
            )}
          </FieldDescription>
        )}
      </Field>
      {value.mode === "new" && (
        <Field>
          <FieldLabel htmlFor="org-password">
            {t("accounts.form.ownerPassword")}
          </FieldLabel>
          <Input
            id="org-password"
            autoComplete="new-password"
            className="font-mono"
            value={value.password}
            onChange={(e) => onChange({ ...value, password: e.target.value })}
          />
        </Field>
      )}
    </>
  )
}
