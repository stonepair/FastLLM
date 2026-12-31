import { zodResolver } from "@hookform/resolvers/zod"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { useForm } from "react-hook-form"
import { useTranslation } from "react-i18next"
import { z } from "zod"

import { useState } from "react"

import { infoQuery, setup, setupQuery, signup } from "@/api/session"
import type { SetupRequest } from "@/api/types"
import { LanguageMenu } from "@/app/language-menu"
import { useSignIn } from "@/app/session"
import { ThemeMenu } from "@/app/theme-menu"
import { QueryError } from "@/components/query-error"
import { Wordmark } from "@/components/wordmark"
import { Button } from "@/components/ui/button"
import {
  Field,
  FieldDescription,
  FieldError,
  FieldGroup,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { LoadingBlock } from "@/components/ui/empty"
import { Spinner } from "@/components/ui/spinner"
import { errorText } from "@/i18n/errors"

/** Messages are i18n keys, translated when shown. */
const signInSchema = z.object({
  username: z.string().trim().min(1, "auth.usernameRequired"),
  password: z.string().min(1, "auth.passwordRequired"),
})

const setupSchema = z
  .object({
    username: z.string().trim().min(1, "auth.usernameRequired"),
    displayName: z.string(),
    password: z
      .string()
      .refine((v) => v.length >= 8 && v.length <= 256, "auth.passwordInvalid"),
    confirm: z.string(),
  })
  .refine((v) => v.password === v.confirm, {
    path: ["confirm"],
    message: "auth.passwordMismatch",
  })

/**
 * `/login`: sign in with a username and password. Before the console has
 * any administrator, it asks for the first one instead, who becomes the
 * owner and is signed in. Where signing up is open, a visitor can make a
 * login with a personal account of their own.
 */
export function LoginPage({ redirect }: { redirect?: string }) {
  const { t } = useTranslation()
  const state = useQuery(setupQuery)
  const firstRun = state.data?.needed === true
  const [signingUp, setSigningUp] = useState(false)

  return (
    <div className="flex min-h-svh flex-col">
      <header className="flex justify-end gap-1 p-4">
        <LanguageMenu />
        <ThemeMenu />
      </header>
      <main className="flex flex-1 items-start justify-center px-6 pt-[12vh] pb-24">
        <div className="flex w-full max-w-xs flex-col gap-8">
          <div className="flex flex-col gap-2">
            <Wordmark className="h-9 self-start" />
            <p className="text-sm text-muted-foreground">
              {t(
                firstRun
                  ? "auth.setupDescription"
                  : signingUp
                    ? "auth.signupDescription"
                    : "auth.description"
              )}
            </p>
          </div>
          {state.isPending ? (
            <LoadingBlock className="h-48 w-full" />
          ) : state.isError && !state.data ? (
            <QueryError error={state.error} retry={state.refetch} />
          ) : firstRun ? (
            <NewLoginForm
              send={setup}
              submit={t("auth.setupSubmit")}
              redirect={redirect}
              onError={() => void state.refetch()}
            />
          ) : signingUp ? (
            <div className="flex flex-col gap-4">
              <NewLoginForm
                send={signup}
                submit={t("auth.signupSubmit")}
                redirect={redirect ?? "/portal"}
              />
              <Button variant="link" onClick={() => setSigningUp(false)}>
                {t("auth.haveLogin")}
              </Button>
            </div>
          ) : (
            <div className="flex flex-col gap-4">
              <SignInForm redirect={redirect} />
              {state.data?.signup && (
                <Button variant="link" onClick={() => setSigningUp(true)}>
                  {t("auth.signupLink")}
                </Button>
              )}
            </div>
          )}
        </div>
      </main>
    </div>
  )
}

function SignInForm({ redirect }: { redirect?: string }) {
  const { t } = useTranslation()
  const signIn = useSignIn(redirect)
  const form = useForm<z.infer<typeof signInSchema>>({
    resolver: zodResolver(signInSchema),
    defaultValues: { username: "", password: "" },
  })
  const e = form.formState.errors
  const shown =
    (e.username?.message && t(e.username.message as "auth.usernameRequired")) ||
    (e.password?.message && t(e.password.message as "auth.passwordRequired")) ||
    (signIn.error && errorText(t, signIn.error))
  return (
    <form
      noValidate
      onSubmit={form.handleSubmit((v) =>
        signIn.mutate({ username: v.username.trim(), password: v.password })
      )}
    >
      <FieldGroup>
        <Field data-invalid={Boolean(e.username)}>
          <FieldLabel htmlFor="username">{t("auth.username")}</FieldLabel>
          <Input
            id="username"
            autoComplete="username"
            autoFocus
            aria-invalid={Boolean(e.username)}
            {...form.register("username")}
          />
        </Field>
        <Field data-invalid={Boolean(e.password || signIn.error)}>
          <FieldLabel htmlFor="password">{t("auth.password")}</FieldLabel>
          <Input
            id="password"
            type="password"
            autoComplete="current-password"
            aria-invalid={Boolean(e.password)}
            {...form.register("password")}
          />
          {shown && <FieldError>{shown}</FieldError>}
        </Field>
        <Button type="submit" disabled={signIn.isPending}>
          {signIn.isPending && <Spinner data-icon="inline-start" />}
          {t("auth.signIn")}
        </Button>
        <FieldDescription className="text-xs">
          {t("auth.forgotHint")}
        </FieldDescription>
      </FieldGroup>
    </form>
  )
}

/**
 * A new login: username, display name and password, sent with `send`
 * (the first administrator, signing up, or accepting an invitation),
 * which signs it in; then opens `redirect`.
 */
export function NewLoginForm({
  send,
  submit,
  redirect,
  onError,
}: {
  send: (body: SetupRequest) => Promise<unknown>
  submit: string
  redirect?: string
  onError?: () => void
}) {
  const { t } = useTranslation()
  const qc = useQueryClient()
  const navigate = useNavigate()
  const form = useForm<z.infer<typeof setupSchema>>({
    resolver: zodResolver(setupSchema),
    defaultValues: { username: "", displayName: "", password: "", confirm: "" },
  })
  const e = form.formState.errors
  const err = (m?: string) => (m ? t(m as "auth.passwordInvalid") : undefined)
  const create = useMutation({
    mutationFn: (v: z.infer<typeof setupSchema>) =>
      send({
        username: v.username.trim(),
        password: v.password,
        display_name: v.displayName.trim() || null,
      }),
    onSuccess: async () => {
      await qc.invalidateQueries()
      await qc.fetchQuery(infoQuery)
      await navigate({ to: redirect ?? "/", replace: true })
    },
    onError,
  })
  return (
    <form noValidate onSubmit={form.handleSubmit((v) => create.mutate(v))}>
      <FieldGroup>
        <Field data-invalid={Boolean(e.username)}>
          <FieldLabel htmlFor="s-username">{t("auth.username")}</FieldLabel>
          <Input
            id="s-username"
            autoComplete="username"
            autoFocus
            aria-invalid={Boolean(e.username)}
            {...form.register("username")}
          />
          {e.username ? (
            <FieldError>{err(e.username.message)}</FieldError>
          ) : (
            <FieldDescription>
              {t("members.form.usernameHint")}
            </FieldDescription>
          )}
        </Field>
        <Field>
          <FieldLabel htmlFor="s-display">
            {t("members.form.displayName")}
          </FieldLabel>
          <Input
            id="s-display"
            autoComplete="name"
            placeholder={t("members.form.displayNamePlaceholder")}
            {...form.register("displayName")}
          />
        </Field>
        <Field data-invalid={Boolean(e.password)}>
          <FieldLabel htmlFor="s-password">{t("auth.password")}</FieldLabel>
          <Input
            id="s-password"
            type="password"
            autoComplete="new-password"
            aria-invalid={Boolean(e.password)}
            {...form.register("password")}
          />
          {e.password ? (
            <FieldError>{err(e.password.message)}</FieldError>
          ) : (
            <FieldDescription>{t("auth.newPasswordHint")}</FieldDescription>
          )}
        </Field>
        <Field data-invalid={Boolean(e.confirm)}>
          <FieldLabel htmlFor="s-confirm">
            {t("auth.confirmPassword")}
          </FieldLabel>
          <Input
            id="s-confirm"
            type="password"
            autoComplete="new-password"
            aria-invalid={Boolean(e.confirm)}
            {...form.register("confirm")}
          />
          {e.confirm && <FieldError>{err(e.confirm.message)}</FieldError>}
        </Field>
        {create.error && (
          <p role="alert" className="text-sm text-destructive">
            {errorText(t, create.error)}
          </p>
        )}
        <Button type="submit" disabled={create.isPending}>
          {create.isPending && <Spinner data-icon="inline-start" />}
          {submit}
        </Button>
      </FieldGroup>
    </form>
  )
}
