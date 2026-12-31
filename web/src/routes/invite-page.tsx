import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link, useNavigate } from "@tanstack/react-router"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { acceptInvite, invitePreviewQuery } from "@/api/accounts"
import { ApiError, setCurrentAccount } from "@/api/client"
import { meQuery } from "@/api/session"
import { isPlatform } from "@/app/can"
import { LanguageMenu } from "@/app/language-menu"
import { ThemeMenu } from "@/app/theme-menu"
import { AccountKindIcon } from "@/components/account-kind"
import { Button } from "@/components/ui/button"
import { LoadingBlock } from "@/components/ui/empty"
import { Spinner } from "@/components/ui/spinner"
import { Wordmark } from "@/components/wordmark"
import { errorText } from "@/i18n/errors"
import { relativeTime } from "@/lib/format"
import { NewLoginForm } from "./login-page"

type Role = "owner" | "admin" | "member" | "viewer"

/**
 * `/invite/<code>`: what an invitation is for, and accepting it. Signed
 * in, one button joins as oneself; signed out, the visitor signs in
 * first (and comes back here), or makes a new login on the spot.
 */
export function InvitePage({ code }: { code: string }) {
  const { t, i18n } = useTranslation()
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const preview = useQuery(invitePreviewQuery(code))
  const me = useQuery({ ...meQuery, retry: false })
  const signedIn = me.isSuccess
  const platform = me.data ? isPlatform(me.data) : false
  const already = me.data?.accounts.some(
    (a) => a.account_name === preview.data?.account_name
  )

  /** Opens the joined account in the portal. */
  const open = async (account?: number) => {
    if (account !== undefined) setCurrentAccount(account)
    void queryClient.resetQueries()
    await navigate({ to: "/portal", replace: true })
  }
  const join = useMutation({
    mutationFn: () => acceptInvite(code),
    onSuccess: async (r) => {
      toast.success(
        t("invites.joined", { name: preview.data?.account_name ?? "" })
      )
      await open(r?.account_id)
    },
  })

  return (
    <div className="flex min-h-svh flex-col">
      <header className="flex justify-end gap-1 p-4">
        <LanguageMenu />
        <ThemeMenu />
      </header>
      <main className="flex flex-1 items-start justify-center px-6 pt-[12vh] pb-24">
        <div className="flex w-full max-w-xs flex-col gap-8">
          <Wordmark className="h-9 self-start" />
          {preview.isPending || me.isPending ? (
            <LoadingBlock className="h-48 w-full" />
          ) : preview.error ? (
            <div className="flex flex-col gap-3">
              <p className="text-sm text-destructive">
                {preview.error instanceof ApiError &&
                preview.error.status === 404
                  ? t("invites.gone")
                  : errorText(t, preview.error)}
              </p>
              <Button asChild variant="outline">
                <Link to="/portal">{t("invites.toConsole")}</Link>
              </Button>
            </div>
          ) : (
            <div className="flex flex-col gap-6">
              <div className="flex flex-col gap-1">
                <h1 className="flex items-center gap-2 text-lg font-medium">
                  <AccountKindIcon kind={preview.data.kind} />
                  {t("invites.title", { name: preview.data.account_name })}
                </h1>
                <p className="text-sm text-muted-foreground">
                  {t("invites.offer", {
                    role: t(`accountMembers.role.${preview.data.role as Role}`),
                    when: relativeTime(
                      preview.data.expires_at * 1000,
                      i18n.language,
                      preview.dataUpdatedAt
                    ),
                  })}
                </p>
              </div>
              {signedIn ? (
                platform ? (
                  <p className="text-sm text-destructive">
                    {t("invites.platformLogin")}
                  </p>
                ) : already ? (
                  <Button onClick={() => void open()}>
                    {t("invites.alreadyIn")}
                  </Button>
                ) : (
                  <div className="flex flex-col gap-2">
                    <Button
                      disabled={join.isPending}
                      onClick={() => join.mutate()}
                    >
                      {join.isPending && <Spinner data-icon="inline-start" />}
                      {t("invites.accept", {
                        name:
                          me.data.member?.display_name ??
                          me.data.member?.username ??
                          "",
                      })}
                    </Button>
                    {join.error && (
                      <p role="alert" className="text-sm text-destructive">
                        {errorText(t, join.error)}
                      </p>
                    )}
                  </div>
                )
              ) : (
                <div className="flex flex-col gap-4">
                  <Button asChild variant="outline">
                    <Link to="/login" search={{ redirect: `/invite/${code}` }}>
                      {t("invites.signInFirst")}
                    </Link>
                  </Button>
                  <p className="text-center text-xs text-muted-foreground">
                    {t("invites.orNew")}
                  </p>
                  <NewLoginForm
                    send={(body) => acceptInvite(code, body)}
                    submit={t("invites.acceptNew")}
                    redirect="/portal"
                  />
                </div>
              )}
            </div>
          )}
        </div>
      </main>
    </div>
  )
}
