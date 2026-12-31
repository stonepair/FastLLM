import { useState } from "react"
import type { UseQueryResult } from "@tanstack/react-query"
import { Check, Copy } from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { ConnectExamples } from "@/components/connect"
import type { ApiKeyModels } from "@/api/api-key-models"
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
import { errorText } from "@/i18n/errors"
import { copyTextToClipboard } from "@/lib/clipboard"

/**
 * The full API key, right after it is created: the only time it can be
 * seen. Closing needs an explicit "I have saved it", not a stray click
 * outside, so it is not lost by accident.
 */
export function SecretDialog({
  name,
  secret,
  description,
  examples,
  onDone,
}: {
  name: string
  secret: string
  /** What to say about keeping it; the API key wording by default. */
  description?: string
  examples?: Pick<
    UseQueryResult<ApiKeyModels>,
    "data" | "isPending" | "error" | "refetch"
  >
  onDone: () => void
}) {
  const { t } = useTranslation()
  const [copied, setCopied] = useState(false)

  async function copy(trigger: HTMLElement) {
    if (!(await copyTextToClipboard(secret, trigger))) {
      toast.error(t("common.copyFailed"))
      return
    }
    setCopied(true)
    setTimeout(() => setCopied(false), 2000)
  }

  return (
    <Dialog open onOpenChange={(open) => !open && onDone()}>
      <DialogContent
        className={
          examples ? "flex max-h-[90svh] flex-col sm:max-w-2xl" : "sm:max-w-lg"
        }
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
          <Button
            type="button"
            size="sm"
            onClick={(event) => void copy(event.currentTarget)}
          >
            {copied ? (
              <Check data-icon="inline-start" />
            ) : (
              <Copy data-icon="inline-start" />
            )}
            {copied ? t("apiKeys.secret.copied") : t("apiKeys.secret.copy")}
          </Button>
        </div>
        {examples && (
          <div className="min-h-0 overflow-y-auto">
            {examples.isPending ? (
              <LoadingBlock className="h-64 w-full" />
            ) : examples.error ? (
              <div className="flex flex-wrap items-center gap-2">
                <p role="alert" className="text-sm text-destructive">
                  {errorText(t, examples.error)}
                </p>
                <Button
                  size="sm"
                  variant="outline"
                  onClick={() => void examples.refetch()}
                >
                  {t("common.retry")}
                </Button>
              </div>
            ) : (
              <ConnectExamples
                defaultApi="anthropic"
                modelsByProtocol={examples.data ?? {}}
                secret={secret}
              />
            )}
          </div>
        )}
        <DialogFooter>
          <Button type="button" onClick={onDone}>
            {t("apiKeys.secret.done")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
