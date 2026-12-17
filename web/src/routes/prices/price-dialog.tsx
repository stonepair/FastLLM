import { useState } from "react"
import { zodResolver } from "@hookform/resolvers/zod"
import { useMutation } from "@tanstack/react-query"
import { ChevronDown } from "lucide-react"
import { useForm } from "react-hook-form"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"
import { z } from "zod"

import { putPrice } from "@/api/prices"
import type { ModelPrice } from "@/api/types"
import { Alert, AlertDescription } from "@/components/ui/alert"
import { Button } from "@/components/ui/button"
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from "@/components/ui/collapsible"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import {
  Field,
  FieldDescription,
  FieldError,
  FieldGroup,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Spinner } from "@/components/ui/spinner"
import { errorText } from "@/i18n/errors"
import { cn } from "@/lib/utils"
import { MONEY, dollars, micro } from "@/lib/money"

const required = z
  .string()
  .trim()
  .refine((v) => MONEY.test(v), "prices.form.amountInvalid")
const optional = z
  .string()
  .trim()
  .refine((v) => v === "" || MONEY.test(v), "prices.form.amountInvalid")

const schema = (taken: Set<string>, editing: boolean) =>
  z.object({
    model: z
      .string()
      .trim()
      .min(1, "prices.form.modelRequired")
      .refine((m) => editing || !taken.has(m), "prices.form.modelTaken"),
    input: required,
    output: required,
    cacheRead: optional,
    cacheWrite: optional,
    cacheWriteLong: optional,
    reasoning: optional,
    perRequest: optional,
    webSearch: optional,
    fastRatio: z
      .string()
      .trim()
      .refine(
        (v) => v === "" || /^\d+(\.\d{1,3})?$/.test(v),
        "prices.form.ratioInvalid"
      ),
  })

type Values = z.infer<ReturnType<typeof schema>>

const opt = (v: string) => (v === "" ? null : micro(v))

/**
 * Create a model's price, or change one. The common prices (input,
 * output, cache) are up front; the rest is under "more". Long-context
 * and service tiers, and audio prices, are kept as they are: they are
 * set from the command line (`fastllm price set`) or by importing
 * litellm's prices.
 */
export function PriceDialog({
  price,
  model,
  lockModel,
  taken,
  onClose,
}: {
  price?: ModelPrice
  /** A model to price, e.g. one that has requests but no price. */
  model?: string
  lockModel?: boolean
  taken: Set<string>
  onClose: () => void
}) {
  const { t } = useTranslation()
  const editing = price !== undefined
  const [more, setMore] = useState(
    price !== undefined &&
      (price.cache_write_long != null ||
        price.reasoning != null ||
        (price.per_request ?? 0) > 0 ||
        price.web_search != null ||
        price.fast_ratio != null)
  )
  const form = useForm<Values>({
    resolver: zodResolver(schema(taken, editing)),
    defaultValues: {
      model: price?.model ?? model ?? "",
      input: dollars(price?.input),
      output: dollars(price?.output),
      cacheRead: dollars(price?.cache_read),
      cacheWrite: dollars(price?.cache_write),
      cacheWriteLong: dollars(price?.cache_write_long),
      reasoning: dollars(price?.reasoning),
      perRequest:
        (price?.per_request ?? 0) > 0 ? dollars(price?.per_request) : "",
      webSearch: dollars(price?.web_search),
      fastRatio:
        price?.fast_ratio != null ? String(price.fast_ratio / 1_000_000) : "",
    },
  })
  const e = form.formState.errors
  const err = (m?: string) =>
    m ? t(m as "prices.form.amountInvalid") : undefined
  const kept =
    (price?.tiers?.length ?? 0) +
    (price?.service_tiers?.length ?? 0) +
    (price?.input_audio != null ? 1 : 0)

  const save = useMutation({
    mutationFn: (v: Values) =>
      putPrice({
        // What the form does not edit is sent back as it was.
        ...price,
        model: v.model.trim(),
        input: micro(v.input),
        output: micro(v.output),
        cache_read: opt(v.cacheRead),
        cache_write: opt(v.cacheWrite),
        cache_write_long: opt(v.cacheWriteLong),
        reasoning: opt(v.reasoning),
        per_request: v.perRequest === "" ? 0 : micro(v.perRequest),
        web_search: opt(v.webSearch),
        fast_ratio:
          v.fastRatio === ""
            ? null
            : Math.round(Number(v.fastRatio) * 1_000_000),
        tiers: price?.tiers ?? [],
        service_tiers: price?.service_tiers ?? [],
        source: undefined,
      }),
    onSuccess: async (saved) => {
      toast.success(
        t(editing ? "prices.saved" : "prices.created", { model: saved.model })
      )
      onClose()
    },
  })

  const money = (
    name: keyof Values,
    label: string,
    hint?: string,
    placeholder?: string
  ) => (
    <Field data-invalid={Boolean(e[name])}>
      <FieldLabel htmlFor={`p-${name}`}>{label}</FieldLabel>
      <div className="relative">
        <span className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-sm text-muted-foreground">
          $
        </span>
        <Input
          id={`p-${name}`}
          inputMode="decimal"
          className="pl-6 tabular-nums"
          placeholder={placeholder}
          aria-invalid={Boolean(e[name])}
          {...form.register(name)}
        />
      </div>
      {e[name] ? (
        <FieldError>{err(e[name]?.message)}</FieldError>
      ) : (
        hint && <FieldDescription>{hint}</FieldDescription>
      )}
    </Field>
  )

  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="max-h-[90svh] overflow-y-auto sm:max-w-lg">
        <form
          noValidate
          className="flex flex-col gap-5"
          onSubmit={form.handleSubmit((v) => save.mutate(v))}
        >
          <DialogHeader>
            <DialogTitle>
              {editing
                ? t("prices.form.editTitle", { model: price.model })
                : t("prices.create")}
            </DialogTitle>
            <DialogDescription>
              {t(
                price?.source === "builtin"
                  ? "prices.form.overrideDescription"
                  : "prices.form.description"
              )}
            </DialogDescription>
          </DialogHeader>
          <FieldGroup>
            <Field data-invalid={Boolean(e.model)}>
              <FieldLabel htmlFor="p-model">{t("prices.col.model")}</FieldLabel>
              <Input
                id="p-model"
                autoComplete="off"
                className="font-mono"
                placeholder="gpt-4o"
                disabled={editing}
                readOnly={lockModel}
                aria-invalid={Boolean(e.model)}
                {...form.register("model")}
              />
              {e.model ? (
                <FieldError>{err(e.model.message)}</FieldError>
              ) : (
                <FieldDescription>
                  {t("prices.form.modelHint")}
                </FieldDescription>
              )}
            </Field>
            <div className="grid gap-4 sm:grid-cols-2">
              {money("input", t("prices.col.input"))}
              {money("output", t("prices.col.output"))}
              {money(
                "cacheRead",
                t("prices.col.cacheRead"),
                t("prices.form.fallbackInput"),
                t("prices.sameAsInput")
              )}
              {money(
                "cacheWrite",
                t("prices.form.cacheWrite"),
                t("prices.form.fallbackInput"),
                t("prices.sameAsInput")
              )}
            </div>
            <Collapsible open={more} onOpenChange={setMore}>
              <CollapsibleTrigger asChild>
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="-ml-2.5"
                >
                  <ChevronDown
                    data-icon="inline-start"
                    className={cn("transition-transform", more && "rotate-180")}
                  />
                  {t("prices.form.more")}
                </Button>
              </CollapsibleTrigger>
              <CollapsibleContent className="grid gap-4 pt-3 sm:grid-cols-2">
                {money(
                  "cacheWriteLong",
                  t("prices.form.cacheWriteLong"),
                  t("prices.form.cacheWriteLongHint")
                )}
                {money(
                  "reasoning",
                  t("prices.form.reasoning"),
                  t("prices.form.reasoningHint")
                )}
                {money(
                  "webSearch",
                  t("prices.form.webSearch"),
                  t("prices.form.webSearchHint")
                )}
                {money(
                  "perRequest",
                  t("prices.form.perRequest"),
                  t("prices.form.perRequestHint")
                )}
                <Field data-invalid={Boolean(e.fastRatio)}>
                  <FieldLabel htmlFor="p-fast">
                    {t("prices.form.fastRatio")}
                  </FieldLabel>
                  <div className="relative">
                    <Input
                      id="p-fast"
                      inputMode="decimal"
                      className="pr-7 tabular-nums"
                      aria-invalid={Boolean(e.fastRatio)}
                      {...form.register("fastRatio")}
                    />
                    <span className="pointer-events-none absolute top-1/2 right-2.5 -translate-y-1/2 text-sm text-muted-foreground">
                      ×
                    </span>
                  </div>
                  {e.fastRatio ? (
                    <FieldError>{err(e.fastRatio.message)}</FieldError>
                  ) : (
                    <FieldDescription>
                      {t("prices.form.fastRatioHint")}
                    </FieldDescription>
                  )}
                </Field>
              </CollapsibleContent>
            </Collapsible>
            {kept > 0 && (
              <Alert>
                <AlertDescription>{t("prices.form.kept")}</AlertDescription>
              </Alert>
            )}
          </FieldGroup>
          {save.error && (
            <p role="alert" className="text-sm text-destructive">
              {errorText(t, save.error)}
            </p>
          )}
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose}>
              {t("common.cancel")}
            </Button>
            <Button type="submit" disabled={save.isPending}>
              {save.isPending && <Spinner data-icon="inline-start" />}
              {t(editing ? "common.save" : "prices.create")}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
