/**
 * Asks before leaving a form with changes not saved: through the header's
 * back arrow, a breadcrumb, the sidebar, the browser's back, or closing
 * the tab. A form that has not been touched lets you go at once.
 */

import { useRef } from "react"
import { useBlocker } from "@tanstack/react-router"
import { useTranslation } from "react-i18next"

import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog"

/**
 * Guards navigation while `dirty`. Call the returned `release` just
 * before navigating away on purpose (after a save, on Cancel), so that
 * navigation goes through: state set in the same tick would come too
 * late for the blocker.
 */
export function useUnsavedChanges(dirty: boolean): {
  guard: React.ReactNode
  release: () => void
} {
  const released = useRef(false)
  const guard = <Guard dirty={dirty} released={released} />
  return { guard, release: () => void (released.current = true) }
}

function Guard({
  dirty,
  released,
}: {
  dirty: boolean
  released: React.RefObject<boolean>
}) {
  const { t } = useTranslation()
  const blocker = useBlocker({
    shouldBlockFn: () => dirty && !released.current,
    enableBeforeUnload: () => dirty && !released.current,
    withResolver: true,
  })
  return (
    <AlertDialog
      open={blocker.status === "blocked"}
      onOpenChange={(open) => !open && blocker.reset?.()}
    >
      <AlertDialogContent size="sm">
        <AlertDialogHeader>
          <AlertDialogTitle>{t("shell.unsaved.title")}</AlertDialogTitle>
          <AlertDialogDescription>
            {t("shell.unsaved.description")}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel onClick={() => blocker.reset?.()}>
            {t("shell.unsaved.stay")}
          </AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            onClick={() => blocker.proceed?.()}
          >
            {t("shell.unsaved.leave")}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}
