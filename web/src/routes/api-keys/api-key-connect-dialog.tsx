import { useEffect, useId, useRef, useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { Check, CodeXml, Copy } from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { apiKeyModelsQuery, apiKeySecret } from "@/api/api-keys"
import { preferredModel, type ConversationProtocol } from "@/api/api-key-models"
import type { ApiKey } from "@/api/types"
import { ConnectExamples, preloadConnectExamples } from "@/components/connect"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog"
import {
  InputGroup,
  InputGroupAddon,
  InputGroupButton,
} from "@/components/ui/input-group"
import { Skeleton } from "@/components/ui/skeleton"
import { errorText } from "@/i18n/errors"
import { copyTextToClipboard } from "@/lib/clipboard"
import { ModelPicker } from "@/components/model-picker"

export function ApiKeyConnectDialog({
  apiKey,
  canReadSecret,
}: {
  apiKey: ApiKey
  canReadSecret: boolean
}) {
  const { t } = useTranslation()
  const [open, setOpen] = useState(false)
  const [secret, setSecret] = useState<string | null>()
  const [error, setError] = useState<string>()
  const request = useRef<AbortController>(null)
  const title = useRef<HTMLHeadingElement>(null)
  const canFill = canReadSecret && apiKey.copyable

  useEffect(() => () => request.current?.abort(), [])

  async function loadSecret() {
    request.current?.abort()
    const controller = new AbortController()
    request.current = controller
    setError(undefined)
    try {
      const result = await apiKeySecret(apiKey.id, controller.signal)
      if (!controller.signal.aborted) setSecret(result.secret)
    } catch (error) {
      if (!controller.signal.aborted) {
        setError(errorText(t, error instanceof Error ? error : new Error()))
      }
    }
  }

  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        setOpen(next)
        if (next) {
          preloadConnectExamples()
          if (canFill) void loadSecret()
        } else {
          request.current?.abort()
          setSecret(undefined)
          setError(undefined)
        }
      }}
    >
      <DialogTrigger asChild>
        <Button
          type="button"
          variant="outline"
          size="sm"
          className="gap-1.5 bg-transparent pr-2 pl-1 text-xs hover:border-info/30 hover:bg-info/5 dark:border-border dark:bg-transparent dark:hover:bg-info/10"
          aria-label={t("connect.keyActionLabel", { name: apiKey.name })}
        >
          <span
            className="grid size-5 shrink-0 place-items-center rounded bg-info/10 text-info"
            aria-hidden
          >
            <CodeXml className="size-3.5" />
          </span>
          {t("connect.keyAction")}
        </Button>
      </DialogTrigger>
      <DialogContent
        className="flex h-[min(41rem,90svh)] flex-col gap-0 p-0 sm:max-w-4xl"
        onOpenAutoFocus={(event) => {
          event.preventDefault()
          title.current?.focus({ preventScroll: true })
        }}
      >
        <DialogHeader className="shrink-0 border-b p-4 pr-12 sm:px-6">
          <DialogTitle
            ref={title}
            tabIndex={-1}
            className="break-all outline-none"
          >
            {t("connect.keyTitle", { name: apiKey.name })}
          </DialogTitle>
          <DialogDescription>{t("connect.keyDescription")}</DialogDescription>
        </DialogHeader>
        <div className="min-h-0 flex-1 [scrollbar-gutter:stable] space-y-4 overflow-y-auto p-4 sm:px-6">
          {error && (
            <div className="flex flex-wrap items-center justify-between gap-2 rounded-md border p-3">
              <p role="alert" className="text-sm text-destructive">
                {error}
              </p>
              <Button
                size="sm"
                variant="outline"
                onClick={() => void loadSecret()}
              >
                {t("common.retry")}
              </Button>
            </div>
          )}
          {open && (
            <ApiKeyConnectContent
              apiKeyId={apiKey.id}
              secretPending={canFill && secret === undefined && !error}
              secret={canFill ? (secret ?? undefined) : undefined}
            />
          )}
        </div>
      </DialogContent>
    </Dialog>
  )
}

function ApiKeyConnectContent({
  apiKeyId,
  secretPending,
  secret,
}: {
  apiKeyId: number
  secretPending: boolean
  secret?: string
}) {
  const { t } = useTranslation()
  const id = useId()
  const [model, setModel] = useState<string>()
  const [protocol, setProtocol] = useState<ConversationProtocol>("anthropic")
  const query = useQuery(apiKeyModelsQuery(apiKeyId))
  const models = query.data?.[protocol] ?? []
  const current = preferredModel(models, model)
  return (
    <div className="space-y-4">
      <div className="grid gap-3 sm:grid-cols-2">
        <div className="min-w-0 space-y-1.5">
          <label htmlFor={`${id}-model`} className="font-medium">
            {t("connect.model")}
          </label>
          <ModelPicker
            id={`${id}-model`}
            className="w-full"
            models={models}
            value={current ?? ""}
            onChange={setModel}
            placeholder={t(
              query.isPending ? "common.loading" : "connect.noModels"
            )}
          />
          {query.error && (
            <div className="flex flex-wrap items-center gap-2 text-destructive">
              <p role="alert">{errorText(t, query.error)}</p>
              <Button
                size="xs"
                variant="outline"
                onClick={() => void query.refetch()}
              >
                {t("common.retry")}
              </Button>
            </div>
          )}
        </div>
        <GatewayAddress id={`${id}-gateway`} />
      </div>
      {secretPending || query.isPending ? (
        <Skeleton className="h-64 w-full" />
      ) : (
        <ConnectExamples
          clientTools
          defaultApi="anthropic"
          model={current}
          modelsByProtocol={query.data ?? {}}
          onProtocolChange={(next) => {
            setProtocol(next)
            setModel(preferredModel(query.data?.[next], current))
          }}
          secret={secret}
        />
      )}
    </div>
  )
}

function GatewayAddress({ id }: { id: string }) {
  const { t } = useTranslation()
  const [copied, setCopied] = useState(false)
  const address = window.location.origin

  useEffect(() => {
    if (!copied) return
    const timeout = window.setTimeout(() => setCopied(false), 1500)
    return () => window.clearTimeout(timeout)
  }, [copied])

  async function copyAddress(trigger: HTMLElement) {
    if (await copyTextToClipboard(address, trigger)) setCopied(true)
    else toast.error(t("common.copyFailed"))
  }

  return (
    <div className="min-w-0 space-y-1.5">
      <span id={`${id}-label`} className="font-medium">
        {t("connect.gatewayUrl")}
      </span>
      <InputGroup aria-labelledby={`${id}-label`} className="bg-muted/40">
        <span
          id={id}
          title={address}
          className="min-w-0 flex-1 cursor-default truncate pl-2.5 font-mono text-sm select-text"
        >
          {address}
        </span>
        <InputGroupAddon align="inline-end" className="cursor-default">
          <InputGroupButton
            className="text-xs"
            aria-label={t(copied ? "common.copied" : "connect.copyGateway")}
            onClick={(event) => void copyAddress(event.currentTarget)}
          >
            {copied ? <Check aria-hidden /> : <Copy aria-hidden />}
            <span aria-live="polite">
              {t(copied ? "common.copied" : "common.copy")}
            </span>
          </InputGroupButton>
        </InputGroupAddon>
      </InputGroup>
    </div>
  )
}
