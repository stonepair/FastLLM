/**
 * The small button after an API key's key hint. A API key whose key is kept
 * copies it (fetched from the server, the read audited). One made before
 * keys were kept has none to copy, so the button gives it a new key
 * instead: after a confirmation, since the old key stops working, the new
 * one is shown once and can be copied again from then on.
 */

import { useState } from "react"
import { useMutation } from "@tanstack/react-query"
import { Check, Copy, RefreshCw } from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import type { CreatedApiKeyResponse, ApiKeySecret } from "@/api/types"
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
import { Spinner } from "@/components/ui/spinner"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { errorText } from "@/i18n/errors"
import { copyTextToClipboard } from "@/lib/clipboard"
import { SecretDialog } from "./secret-dialog"

const ICON =
  "inline-flex size-5 shrink-0 items-center justify-center rounded-sm text-muted-foreground hover:bg-muted hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none disabled:opacity-50 [&_svg]:size-3"

export function CopySecret({
  name,
  copyable,
  fetch,
  regenerate,
}: {
  /** The API key's name, for the messages. */
  name: string
  /** Whether its key is kept; if not, the button regenerates it. */
  copyable: boolean
  /** Gets the key: the platform's or the portal's endpoint. */
  fetch: () => Promise<ApiKeySecret>
  /** Gives the API key a new key. */
  regenerate: () => Promise<CreatedApiKeyResponse>
}) {
  const { t } = useTranslation()
  const [copied, setCopied] = useState(false)
  const [confirming, setConfirming] = useState(false)
  const [fresh, setFresh] = useState<string | null>(null)

  const copy = useMutation({
    mutationFn: () => fetch(),
    onSuccess: async ({ secret }, trigger: HTMLButtonElement) => {
      if (secret === null) {
        // Kept no key after all (the list was stale): offer a new one.
        setConfirming(true)
        return
      }
      if (!(await copyTextToClipboard(secret, trigger))) {
        toast.error(t("common.copyFailed"))
        return
      }
      setCopied(true)
      setTimeout(() => setCopied(false), 1500)
      toast.success(t("apiKeys.copied", { name }))
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  const renew = useMutation({
    mutationFn: regenerate,
    onSuccess: (r) => {
      setConfirming(false)
      setFresh(r.secret)
    },
    onError: (e) => toast.error(errorText(t, e)),
  })

  return (
    <>
      <Tooltip>
        <TooltipTrigger asChild>
          <button
            type="button"
            aria-label={t(copyable ? "apiKeys.copy" : "apiKeys.regenerate", {
              name,
            })}
            disabled={copy.isPending || renew.isPending}
            onClick={(e) => {
              e.stopPropagation()
              if (copyable) copy.mutate(e.currentTarget)
              else setConfirming(true)
            }}
            className={ICON}
          >
            {copy.isPending || renew.isPending ? (
              <Spinner className="size-3" />
            ) : copied ? (
              <Check className="text-success" />
            ) : copyable ? (
              <Copy />
            ) : (
              <RefreshCw />
            )}
          </button>
        </TooltipTrigger>
        <TooltipContent className="max-w-xs">
          {t(copyable ? "apiKeys.copyHint" : "apiKeys.regenerateHint")}
        </TooltipContent>
      </Tooltip>
      <AlertDialog open={confirming} onOpenChange={setConfirming}>
        <AlertDialogContent onClick={(e) => e.stopPropagation()}>
          <AlertDialogHeader>
            <AlertDialogTitle>
              {t("apiKeys.regenerateTitle", { name })}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {t("apiKeys.regenerateDescription")}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
            <AlertDialogAction
              disabled={renew.isPending}
              onClick={(e) => {
                e.preventDefault()
                renew.mutate()
              }}
            >
              {renew.isPending && <Spinner data-icon="inline-start" />}
              {t("apiKeys.regenerateConfirm")}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
      {fresh !== null && (
        <SecretDialog
          name={name}
          secret={fresh}
          onDone={() => setFresh(null)}
        />
      )}
    </>
  )
}
