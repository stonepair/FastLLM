/**
 * Personal settings in a large dialog over whatever page is open, from
 * the account menu, the command menu, or an old `/me` link. Opened from
 * anywhere with `openMe()`; the layout shows it.
 */

import { useSyncExternalStore } from "react"
import { useTranslation } from "react-i18next"

import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import { MeSettings } from "@/routes/me/me-page"

let open = false
const listeners = new Set<() => void>()

function set(next: boolean) {
  open = next
  for (const l of listeners) l()
}

/** Opens the personal settings dialog. */
export function openMe() {
  set(true)
}

function subscribe(l: () => void) {
  listeners.add(l)
  return () => listeners.delete(l)
}

/** The dialog, mounted once in the layout. */
export function MeDialog() {
  const { t } = useTranslation()
  const isOpen = useSyncExternalStore(subscribe, () => open)
  return (
    <Dialog open={isOpen} onOpenChange={set}>
      <DialogContent className="flex max-h-[90svh] flex-col gap-0 overflow-hidden p-0 sm:max-w-4xl">
        <DialogHeader className="border-b px-6 py-4">
          <DialogTitle>{t("me.title")}</DialogTitle>
          <DialogDescription>{t("me.description")}</DialogDescription>
        </DialogHeader>
        {/* The sections lay out as on a page: label on the left. */}
        <div className="@container/main min-h-0 flex-1 overflow-y-auto px-6 pb-6">
          {isOpen && <MeSettings />}
        </div>
      </DialogContent>
    </Dialog>
  )
}
