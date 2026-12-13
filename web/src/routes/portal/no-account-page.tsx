import { useState } from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { Inbox, LogOut, Plus } from "lucide-react"
import { useTranslation } from "react-i18next"

import { setCurrentAccount } from "@/api/client"
import { meQuery } from "@/api/session"
import { CreateAccountDialog } from "@/app/account-menu"
import { useSignOut } from "@/app/session"
import { Button } from "@/components/ui/button"
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from "@/components/ui/empty"

/**
 * `/welcome`: signed in, but in no account yet (left the last one, or
 * not invited yet). Make one where that is allowed, or wait for an
 * invitation.
 */
export function NoAccountPage() {
  const { t } = useTranslation()
  const me = useQuery(meQuery)
  const signOut = useSignOut()
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const [creating, setCreating] = useState(false)
  return (
    <div className="flex min-h-svh items-center justify-center p-6">
      <Empty>
        <EmptyHeader>
          <EmptyMedia variant="icon">
            <Inbox />
          </EmptyMedia>
          <EmptyTitle>{t("welcome.title")}</EmptyTitle>
          <EmptyDescription>
            {t(
              me.data?.can_create_accounts
                ? "welcome.descriptionCreate"
                : "welcome.description"
            )}
          </EmptyDescription>
        </EmptyHeader>
        <EmptyContent className="flex-row justify-center gap-2">
          {me.data?.can_create_accounts && (
            <Button onClick={() => setCreating(true)}>
              <Plus data-icon="inline-start" />
              {t("accountSwitch.create")}
            </Button>
          )}
          <Button variant="outline" onClick={() => signOut.mutate()}>
            <LogOut data-icon="inline-start" />
            {t("auth.signOut")}
          </Button>
        </EmptyContent>
      </Empty>
      {creating && (
        <CreateAccountDialog
          onClose={() => setCreating(false)}
          onCreated={(a) => {
            setCurrentAccount(a.account_id)
            void queryClient.resetQueries()
            void navigate({ to: "/portal" })
          }}
        />
      )}
    </div>
  )
}
