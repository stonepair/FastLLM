import { useState } from "react"
import { zodResolver } from "@hookform/resolvers/zod"
import { useMutation, useQuery } from "@tanstack/react-query"
import { Check, Copy, KeyRound, Plus, Trash2 } from "lucide-react"
import { Controller, useForm } from "react-hook-form"
import type { TFunction } from "i18next"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"
import { z } from "zod"

import {
  accessTokensQuery,
  createAccessToken,
  deleteAccessToken,
} from "@/api/session"
import type { AccessToken, CreatedAccessTokenResponse } from "@/api/types"
import { AREAS, type Area, useTokenGrants } from "@/app/can"
import { Alert, AlertDescription } from "@/components/ui/alert"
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
import {
  Empty,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from "@/components/ui/empty"
import {
  Field,
  FieldDescription,
  FieldError,
  FieldGroup,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { errorText } from "@/i18n/errors"
import { relativeTime } from "@/lib/format"
import { cn } from "@/lib/utils"

type Access = "none" | "read" | "write"
const EXPIRY = { "30": 30, "90": 90, "365": 365, never: 0 } as const

/**
 * The signed-in member's personal access tokens, for scripts and the
 * remote command line. A token acts as them, within the scopes picked
 * here, which cannot go past what their role may do.
 */
export function AccessTokensDialog({ onClose }: { onClose: () => void }) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  const tokens = useQuery(accessTokensQuery)
  const [creating, setCreating] = useState(false)
  const [made, setMade] = useState<CreatedAccessTokenResponse | null>(null)
  const remove = useMutation({
    mutationFn: (tk: AccessToken) => deleteAccessToken(tk.id),
    onSuccess: async (_, tk) => {
      toast.success(t("pat.deleted", { name: tk.name }))
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  const now = tokens.dataUpdatedAt

  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="max-h-[90svh] overflow-y-auto sm:max-w-xl">
        <DialogHeader>
          <DialogTitle>{t("pat.title")}</DialogTitle>
          <DialogDescription>{t("pat.description")}</DialogDescription>
        </DialogHeader>
        {made ? (
          <Secret made={made} onDone={() => setMade(null)} />
        ) : creating ? (
          <CreateForm
            onCancel={() => setCreating(false)}
            onMade={(m) => {
              setCreating(false)
              setMade(m)
            }}
          />
        ) : (
          <div className="flex flex-col gap-4">
            {tokens.isPending ? (
              <Skeleton className="h-24 w-full" />
            ) : (tokens.data ?? []).length === 0 ? (
              <Empty className="border">
                <EmptyHeader>
                  <EmptyMedia variant="icon">
                    <KeyRound />
                  </EmptyMedia>
                  <EmptyTitle>{t("pat.emptyTitle")}</EmptyTitle>
                  <EmptyDescription>
                    {t("pat.emptyDescription")}
                  </EmptyDescription>
                </EmptyHeader>
              </Empty>
            ) : (
              <ul className="divide-y rounded-md border bg-card">
                {(tokens.data ?? []).map((tk) => {
                  const expired =
                    tk.expires_at !== null && tk.expires_at * 1000 <= now
                  return (
                    <li
                      key={tk.id}
                      className="flex items-start gap-3 px-3 py-2.5"
                    >
                      <div className="flex min-w-0 flex-1 flex-col gap-1">
                        <span className="flex items-center gap-2">
                          <span
                            className={cn(
                              "truncate text-sm font-medium",
                              expired && "text-muted-foreground"
                            )}
                          >
                            {tk.name}
                          </span>
                          <span className="font-mono text-xs text-muted-foreground">
                            {tk.hint}
                          </span>
                        </span>
                        <span className="flex flex-wrap gap-1">
                          {tk.scopes.map((s) => (
                            <Badge
                              key={s}
                              variant="outline"
                              className="font-normal"
                            >
                              {scopeLabel(t, s)}
                            </Badge>
                          ))}
                        </span>
                        <span className="text-xs text-muted-foreground">
                          {expired
                            ? t("apiKeys.expired")
                            : tk.expires_at === null
                              ? t("apiKeys.form.expiryNever")
                              : t("apiKeys.expires", {
                                  when: relativeTime(
                                    tk.expires_at * 1000,
                                    lang,
                                    now
                                  ),
                                })}
                          {" · "}
                          {tk.last_used_at === null
                            ? t("apiKeys.never")
                            : t("pat.lastUsed", {
                                when: relativeTime(
                                  tk.last_used_at * 1000,
                                  lang,
                                  now
                                ),
                              })}
                        </span>
                      </div>
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        aria-label={t("common.delete")}
                        disabled={remove.isPending}
                        onClick={() => remove.mutate(tk)}
                      >
                        <Trash2 />
                      </Button>
                    </li>
                  )
                })}
              </ul>
            )}
            <div className="flex items-center justify-between gap-2">
              <code className="text-xs text-muted-foreground">
                fastllm login --server {window.location.origin}
              </code>
              <Button onClick={() => setCreating(true)}>
                <Plus data-icon="inline-start" />
                {t("pat.create")}
              </Button>
            </div>
          </div>
        )}
      </DialogContent>
    </Dialog>
  )
}

function scopeLabel(t: TFunction, scope: string) {
  const [area, access] = scope.split(":")
  return `${t(`pat.area.${area as Area}`)} · ${t(
    access === "write" ? "pat.write" : "pat.read"
  )}`
}

const schema = z
  .object({
    name: z.string().trim().min(1, "apiKeys.form.nameRequired"),
    expiry: z.enum(["30", "90", "365", "never"]),
    access: z.record(z.string(), z.enum(["none", "read", "write"])),
  })
  .refine((v) => Object.values(v.access).some((a) => a !== "none"), {
    path: ["access"],
    message: "pat.scopesRequired",
  })

type Values = z.infer<typeof schema>

function CreateForm({
  onCancel,
  onMade,
}: {
  onCancel: () => void
  onMade: (m: CreatedAccessTokenResponse) => void
}) {
  const { t } = useTranslation()
  const grants = useTokenGrants()
  // Only areas the role reaches are offered.
  const areas = AREAS.filter((a) => grants(a, false))
  const [opened] = useState(() => Math.floor(Date.now() / 1000))
  const form = useForm<Values>({
    resolver: zodResolver(schema),
    defaultValues: {
      name: "",
      expiry: "90",
      access: Object.fromEntries(areas.map((a) => [a, "none" as Access])),
    },
  })
  const e = form.formState.errors
  const save = useMutation({
    mutationFn: (v: Values) =>
      createAccessToken({
        name: v.name.trim(),
        scopes: Object.entries(v.access)
          .filter(([, a]) => a !== "none")
          .map(([area, a]) => `${area}:${a}`),
        expires_at:
          v.expiry === "never" ? null : opened + EXPIRY[v.expiry] * 86_400,
      }),
    onSuccess: async (m) => {
      onMade(m)
    },
  })
  return (
    <form
      noValidate
      className="flex flex-col gap-5"
      onSubmit={form.handleSubmit((v) => save.mutate(v))}
    >
      <FieldGroup>
        <Field data-invalid={Boolean(e.name)}>
          <FieldLabel htmlFor="pat-name">{t("apiKeys.form.name")}</FieldLabel>
          <Input
            id="pat-name"
            autoComplete="off"
            autoFocus
            placeholder={t("pat.namePlaceholder")}
            aria-invalid={Boolean(e.name)}
            {...form.register("name")}
          />
          {e.name && (
            <FieldError>
              {t(e.name.message as "apiKeys.form.nameRequired")}
            </FieldError>
          )}
        </Field>
        <Field>
          <FieldLabel>{t("apiKeys.form.expiry")}</FieldLabel>
          <Controller
            control={form.control}
            name="expiry"
            render={({ field }) => (
              <ToggleGroup
                type="single"
                variant="outline"
                size="sm"
                spacing={1.5}
                className="justify-start [&_[data-state=on]]:border-primary [&_[data-state=on]]:bg-[color-mix(in_oklab,var(--tone-info)_12%,var(--card))] [&_[data-state=on]]:text-[var(--tone-text-info)]"
                value={field.value}
                onValueChange={(v) => v && field.onChange(v)}
              >
                {(["30", "90", "365"] as const).map((d) => (
                  <ToggleGroupItem key={d} value={d}>
                    {t("apiKeys.form.expiryIn", { days: d })}
                  </ToggleGroupItem>
                ))}
                <ToggleGroupItem value="never">
                  {t("apiKeys.form.expiryNever")}
                </ToggleGroupItem>
              </ToggleGroup>
            )}
          />
        </Field>
        <Field data-invalid={Boolean(e.access)}>
          <FieldLabel>{t("pat.scopes")}</FieldLabel>
          <div className="flex flex-col divide-y rounded-md border bg-card">
            {areas.map((area) => (
              <div key={area} className="flex items-center gap-3 px-3 py-2">
                <span className="flex min-w-0 flex-1 flex-col">
                  <span className="text-sm">{t(`pat.area.${area}`)}</span>
                  <span className="text-xs text-muted-foreground">
                    {t(`pat.areaHint.${area}`)}
                  </span>
                </span>
                <Controller
                  control={form.control}
                  name={`access.${area}`}
                  render={({ field }) => (
                    <ToggleGroup
                      type="single"
                      variant="outline"
                      size="sm"
                      // The pick must stand out: it is what the token may do.
                      className="[&_[data-state=on]]:border-primary [&_[data-state=on]]:bg-[color-mix(in_oklab,var(--tone-info)_12%,var(--card))] [&_[data-state=on]]:text-[var(--tone-text-info)]"
                      value={field.value}
                      onValueChange={(v) => v && field.onChange(v)}
                    >
                      <ToggleGroupItem value="none">
                        {t("pat.none")}
                      </ToggleGroupItem>
                      <ToggleGroupItem value="read">
                        {t("pat.read")}
                      </ToggleGroupItem>
                      <ToggleGroupItem
                        value="write"
                        disabled={!grants(area, true)}
                      >
                        {t("pat.write")}
                      </ToggleGroupItem>
                    </ToggleGroup>
                  )}
                />
              </div>
            ))}
          </div>
          {e.access ? (
            <FieldError>{t("pat.scopesRequired")}</FieldError>
          ) : (
            <FieldDescription>{t("pat.scopesHint")}</FieldDescription>
          )}
        </Field>
      </FieldGroup>
      {save.error && (
        <p role="alert" className="text-sm text-destructive">
          {errorText(t, save.error)}
        </p>
      )}
      <DialogFooter>
        <Button type="button" variant="outline" onClick={onCancel}>
          {t("common.cancel")}
        </Button>
        <Button type="submit" disabled={save.isPending}>
          {save.isPending && <Spinner data-icon="inline-start" />}
          {t("pat.create")}
        </Button>
      </DialogFooter>
    </form>
  )
}

function Secret({
  made,
  onDone,
}: {
  made: CreatedAccessTokenResponse
  onDone: () => void
}) {
  const { t } = useTranslation()
  const [copied, setCopied] = useState(false)
  async function copy() {
    await navigator.clipboard.writeText(made.secret)
    setCopied(true)
    setTimeout(() => setCopied(false), 2000)
  }
  return (
    <div className="flex flex-col gap-4">
      <p className="text-sm">{t("apiKeys.secret.description")}</p>
      <div className="flex items-center gap-2 rounded-md border bg-muted/40 p-2 pl-3">
        <code className="min-w-0 flex-1 font-mono text-sm break-all select-all">
          {made.secret}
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
      <Alert>
        <AlertDescription className="flex flex-col gap-1.5">
          <span>{t("pat.usage")}</span>
          <code className="font-mono text-xs break-all text-foreground">
            fastllm login --server {window.location.origin}
            <br />
            fastllm remote whoami
          </code>
        </AlertDescription>
      </Alert>
      <DialogFooter>
        <Button type="button" onClick={onDone}>
          {t("apiKeys.secret.done")}
        </Button>
      </DialogFooter>
    </div>
  )
}
