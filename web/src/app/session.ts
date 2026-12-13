/**
 * The signed-in session, as the UI sees it.
 *
 * The server holds the session in HttpOnly cookies, so the page cannot
 * read it. `/api/admin/info` answers 200 when signed in and 401 when not;
 * that query is the session. Pages query their own data and need not
 * check: a 401 from any of them sends the user to the login page (see
 * `onUnauthorized` in lib/query-client.ts).
 */

import { useMutation, useQueryClient } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { toast } from "sonner"
import { useTranslation } from "react-i18next"

import { infoQuery, login, logout, meQuery } from "@/api/session"
import { errorText } from "@/i18n/errors"
import { isPlatform } from "@/app/can"
import { setCurrentAccount } from "@/api/client"

/** Signs in, then opens `redirect` (or the console's or portal's home). */
export function useSignIn(redirect: string | undefined) {
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  return useMutation({
    mutationFn: login,
    onSuccess: async () => {
      await queryClient.invalidateQueries()
      await queryClient.fetchQuery(infoQuery)
      const me = await queryClient.fetchQuery(meQuery)
      const to = safeRedirect(redirect)
      // A customer's home is their portal.
      const home = isPlatform(me) ? "/" : "/portal"
      await navigate({ to: to === "/" ? home : to, replace: true })
    },
  })
}

/** Signs out, forgets every cached answer, and opens the login page. */
export function useSignOut() {
  const { t } = useTranslation()
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  return useMutation({
    mutationFn: logout,
    onSuccess: async () => {
      queryClient.clear()
      setCurrentAccount(null)
      toast.success(t("auth.signedOut"))
      await navigate({ to: "/login", replace: true })
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
}

/**
 * Only same-origin paths are followed after sign-in, so a crafted link
 * (`/login?redirect=https://evil.example`) cannot send the user away.
 */
export function safeRedirect(redirect: string | undefined): string {
  if (!redirect || !redirect.startsWith("/") || redirect.startsWith("//")) {
    return "/"
  }
  return redirect.startsWith("/login") ? "/" : redirect
}
