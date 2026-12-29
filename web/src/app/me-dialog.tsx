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
      <DialogContent className="flex h-[min(90dvh,41rem)] flex-col gap-0 overflow-hidden rounded-2xl p-0 sm:max-w-[min(64rem,calc(100%-2rem))]">
        <DialogHeader className="h-12 shrink-0 justify-center border-b px-4 pr-12">
          <DialogTitle>{t("me.title")}</DialogTitle>
          <DialogDescription className="sr-only">
            {t("me.description")}
          </DialogDescription>
        </DialogHeader>
        {isOpen && <MeSettings />}
      </DialogContent>
    </Dialog>
  )
}
