import { useMutation, useQuery } from "@tanstack/react-query"
import { LogOut, Monitor, Smartphone } from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { endOtherSignIns, endSignIn, signInsQuery } from "@/api/session"
import type { LoginSession } from "@/api/types"
import { useSignOut } from "@/app/session"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { LoadingBlock } from "@/components/ui/empty"
import { Spinner } from "@/components/ui/spinner"
import { errorText } from "@/i18n/errors"
import { describeBrowser } from "@/lib/user-agent"
import { relativeTime } from "@/lib/format"

/**
 * Where the signed-in person is signed in to the console: each device
 * with its browser, address and last use. Any can be signed out; doing
 * so stops it at its next request.
 */
export function SignInsDialog({ onClose }: { onClose: () => void }) {
  const { t, i18n } = useTranslation()
  const list = useQuery(signInsQuery)
  const signOut = useSignOut()
  const end = useMutation({
    mutationFn: (s: LoginSession) => endSignIn(s.id),
    onSuccess: () => toast.success(t("signIns.ended")),
    onError: (e) => toast.error(errorText(t, e)),
  })
  const endOthers = useMutation({
    mutationFn: endOtherSignIns,
    onSuccess: (r) =>
      toast.success(t("signIns.endedOthers", { count: r.ended })),
    onError: (e) => toast.error(errorText(t, e)),
  })
  const rows = list.data ?? []
  const others = rows.filter((s) => !s.current).length
  const now = list.dataUpdatedAt

  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="max-h-[90svh] overflow-y-auto sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>{t("signIns.title")}</DialogTitle>
          <DialogDescription>{t("signIns.description")}</DialogDescription>
        </DialogHeader>
        {list.isPending ? (
          <LoadingBlock className="h-24 w-full" />
        ) : list.error ? (
          <p role="alert" className="text-sm text-destructive">
            {errorText(t, list.error)}
          </p>
        ) : (
          <ul className="divide-y rounded-panel border bg-card">
            {rows.map((s) => {
              const b = describeBrowser(s.user_agent)
              const Icon = b.mobile ? Smartphone : Monitor
              return (
                <li key={s.id} className="flex items-start gap-3 px-3 py-2.5">
                  <Icon className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
                  <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                    <span className="flex items-center gap-2 text-sm font-medium">
                      <span className="truncate">
                        {b.name ?? t("signIns.unknownBrowser")}
                      </span>
                      {s.current && (
                        <Badge variant="secondary" className="font-normal">
                          {t("signIns.thisDevice")}
                        </Badge>
                      )}
                    </span>
                    <span className="text-xs text-muted-foreground">
                      {[
                        s.ip ?? t("signIns.unknownAddress"),
                        s.current
                          ? t("signIns.activeNow")
                          : t("signIns.lastUsed", {
                              when: relativeTime(
                                s.last_used_at * 1000,
                                i18n.language,
                                now
                              ),
                            }),
                        t("signIns.signedIn", {
                          when: relativeTime(
                            s.created_at * 1000,
                            i18n.language,
                            now
                          ),
                        }),
                      ].join(" · ")}
                    </span>
                  </div>
                  <Button
                    variant="ghost"
                    size="sm"
                    disabled={end.isPending || signOut.isPending}
                    onClick={() =>
                      s.current ? signOut.mutate() : end.mutate(s)
                    }
                  >
                    {t(s.current ? "auth.signOut" : "signIns.end")}
                  </Button>
                </li>
              )
            })}
          </ul>
        )}
        <DialogFooter>
          <Button
            variant="outline"
            disabled={others === 0 || endOthers.isPending}
            onClick={() => endOthers.mutate()}
          >
            {endOthers.isPending ? (
              <Spinner data-icon="inline-start" />
            ) : (
              <LogOut data-icon="inline-start" />
            )}
            {t("signIns.endOthers")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
