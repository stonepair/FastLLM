import { useState } from "react"
import { Check, Copy } from "lucide-react"
import { useTranslation } from "react-i18next"

import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"

/**
 * The full API key, right after it is created: the only time it can be
 * seen. Closing needs an explicit "I have saved it", not a stray click
 * outside, so it is not lost by accident.
 */
export function SecretDialog({
  name,
  secret,
  description,
  onDone,
}: {
  name: string
  secret: string
  /** What to say about keeping it; the API key wording by default. */
  description?: string
  onDone: () => void
}) {
  const { t } = useTranslation()
  const [copied, setCopied] = useState(false)

  async function copy() {
    await navigator.clipboard.writeText(secret)
    setCopied(true)
    setTimeout(() => setCopied(false), 2000)
  }

  return (
    <Dialog open onOpenChange={(open) => !open && onDone()}>
      <DialogContent
        className="sm:max-w-lg"
        showCloseButton={false}
        onPointerDownOutside={(e) => e.preventDefault()}
        onEscapeKeyDown={(e) => e.preventDefault()}
      >
        <DialogHeader>
          <DialogTitle>{t("apiKeys.secret.title", { name })}</DialogTitle>
          <DialogDescription>
            {description ?? t("apiKeys.secret.description")}
          </DialogDescription>
        </DialogHeader>
        <div className="flex items-center gap-2 rounded-md border bg-muted/40 p-2 pl-3">
          <code className="min-w-0 flex-1 font-mono text-sm break-all select-all">
            {secret}
          </code>
          <Button type="button" size="sm" onClick={() => void copy()}>
            {copied ? (
              <Check data-icon="inline-start" />
            ) : (
              <Copy data-icon="inline-start" />
            )}
            {copied ? t("apiKeys.secret.copied") : t("apiKeys.secret.copy")}
          </Button>
        </div>
        <DialogFooter>
          <Button type="button" onClick={onDone}>
            {t("apiKeys.secret.done")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
