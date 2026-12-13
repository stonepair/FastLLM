/** A new account's owner login: a suggested username and password, checked as they are typed. */

import { useEffect, useState } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import { Check, Copy, RefreshCw } from "lucide-react"
import {
  type Control,
  type FieldErrors,
  type UseFormRegister,
  type UseFormSetValue,
  useWatch,
} from "react-hook-form"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { checkLogin, suggestLogin } from "@/api/accounts"
import { Button } from "@/components/ui/button"
import {
  Field,
  FieldDescription,
  FieldError,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { errorText } from "@/i18n/errors"
import { cn } from "@/lib/utils"
import type { Values } from "./account-form"

/**
 * A new account's login, in its basics: a username and first password,
 * filled in with fresh ones that can be kept or changed. The username is
 * checked as it is typed and again on save; the server checks last.
 */
export function OwnerFields({
  control,
  register,
  errors,
  setValue,
  team,
}: {
  control: Control<Values>
  register: UseFormRegister<Values>
  errors: FieldErrors<Values>
  setValue: UseFormSetValue<Values>
  team: boolean
}) {
  const { t } = useTranslation()
  const err = (m?: string) => (m ? t(m as "auth.passwordInvalid") : undefined)
  const [username, password, currentName] = useWatch({
    control,
    name: ["ownerUsername", "ownerPassword", "name"],
  })
  const fresh = useMutation({
    mutationFn: suggestLogin,
    onError: (e) => toast.error(errorText(t, e)),
  })
  const fill = (which: "both" | "username" | "password") =>
    fresh.mutate(undefined, {
      onSuccess: (s) => {
        const opts = { shouldValidate: true, shouldDirty: true }
        if (which !== "password") setValue("ownerUsername", s.username, opts)
        if (which !== "username") setValue("ownerPassword", s.password, opts)
      },
    })
  // A new account starts with a login ready to hand over: filled in once,
  // when the first suggestion arrives, unless something was typed first.
  // The account's name too, in the reader's language: a word for its
  // kind and a code the server found free, e.g. "团队 7F3K".
  const words = {
    personal: t("accounts.form.defaultNamePersonal"),
    team: t("accounts.form.defaultNameTeam"),
  }
  const first = useQuery({
    queryKey: ["logins", "suggest", words.personal, words.team],
    queryFn: () => suggestLogin([words.personal, words.team]),
    staleTime: Infinity,
    gcTime: 0,
  })
  const [filled, setFilled] = useState(false)
  if (!filled && first.data) {
    setFilled(true)
    if (username === "") setValue("ownerUsername", first.data.username)
    if (password === "") setValue("ownerPassword", first.data.password)
  }
  // The name follows the kind while it is still the one filled in here;
  // a name typed by hand is left alone.
  const code = first.data?.code
  const defaultName = code
    ? `${team ? words.team : words.personal} ${code}`
    : null
  const [shownName, setShownName] = useState<string | null>(null)
  if (
    defaultName &&
    shownName !== defaultName &&
    (currentName === "" || currentName === shownName)
  ) {
    setShownName(defaultName)
    setValue("name", defaultName)
  }

  // Whether the typed username is free, a moment after typing stops.
  const name = username.trim()
  const [debounced, setDebounced] = useState(name)
  useEffect(() => {
    const id = setTimeout(() => setDebounced(name), 300)
    return () => clearTimeout(id)
  }, [name])
  const check = useQuery({
    queryKey: ["logins", "check", debounced],
    queryFn: ({ signal }) => checkLogin(debounced, signal),
    enabled: debounced !== "",
    staleTime: 5_000,
  })
  const problem =
    debounced === name && check.data && !check.data.free
      ? check.data.problem
      : null
  const taken =
    problem === "taken"
      ? t("accounts.form.usernameTaken", { name })
      : problem === "invalid"
        ? t("members.form.usernameHint")
        : null
  const free = debounced === name && check.data?.free === true

  const copy = () =>
    void navigator.clipboard
      .writeText(
        `${t("auth.username")}: ${name}\n${t("accounts.form.ownerPassword")}: ${password}`
      )
      .then(() => toast.success(t("accounts.form.loginCopied")))

  return (
    <Field>
      <div className="flex items-center justify-between gap-2">
        <FieldLabel>
          {t(
            team ? "accounts.form.ownerLoginTeam" : "accounts.form.ownerLogin"
          )}
        </FieldLabel>
        <Button
          type="button"
          variant="ghost"
          size="sm"
          className="h-7 text-muted-foreground"
          disabled={name === "" || password === ""}
          onClick={copy}
        >
          <Copy data-icon="inline-start" />
          {t("accounts.form.copyLogin")}
        </Button>
      </div>
      <FieldDescription>
        {t(
          team
            ? "accounts.form.sectionOwnerTeamHint"
            : "accounts.form.sectionOwnerHint"
        )}
      </FieldDescription>
      <div className="grid gap-4 sm:max-w-2xl sm:grid-cols-2">
        <Field data-invalid={Boolean(errors.ownerUsername || taken)}>
          <FieldLabel htmlFor="a-owner">{t("auth.username")}</FieldLabel>
          <div className="flex gap-2">
            <Input
              id="a-owner"
              autoComplete="off"
              spellCheck={false}
              className="font-mono"
              aria-invalid={Boolean(errors.ownerUsername || taken)}
              {...register("ownerUsername")}
            />
            <Button
              type="button"
              variant="outline"
              size="icon"
              disabled={fresh.isPending}
              aria-label={t("accounts.form.regenerate")}
              title={t("accounts.form.regenerate")}
              onClick={() => fill("username")}
            >
              <RefreshCw />
            </Button>
          </div>
          {errors.ownerUsername ? (
            <FieldError>{err(errors.ownerUsername.message)}</FieldError>
          ) : taken ? (
            <FieldError>{taken}</FieldError>
          ) : (
            <FieldDescription className={cn(free && "text-success")}>
              {free && <Check className="mr-1 inline size-3.5" />}
              {t(
                free
                  ? "accounts.form.usernameFree"
                  : "members.form.usernameHint"
              )}
            </FieldDescription>
          )}
        </Field>
        <Field data-invalid={Boolean(errors.ownerPassword)}>
          <FieldLabel htmlFor="a-owner-pw">
            {t("accounts.form.ownerPassword")}
          </FieldLabel>
          <div className="flex gap-2">
            {/* Shown: it is made to be read out or copied to the person. */}
            <Input
              id="a-owner-pw"
              autoComplete="off"
              spellCheck={false}
              className="font-mono"
              aria-invalid={Boolean(errors.ownerPassword)}
              {...register("ownerPassword")}
            />
            <Button
              type="button"
              variant="outline"
              size="icon"
              disabled={fresh.isPending}
              aria-label={t("accounts.form.regenerate")}
              title={t("accounts.form.regenerate")}
              onClick={() => fill("password")}
            >
              <RefreshCw />
            </Button>
          </div>
          {errors.ownerPassword ? (
            <FieldError>{err(errors.ownerPassword.message)}</FieldError>
          ) : (
            <FieldDescription>
              {t("accounts.form.ownerPasswordHint")}
            </FieldDescription>
          )}
        </Field>
      </div>
    </Field>
  )
}
