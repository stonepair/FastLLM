/**
 * Editing an upstream from its page. Its name, address, key and limits
 * are in the "Settings" dialog from the header, a tab per part; its
 * models are managed on the Models tab (fetched from the upstream, added
 * by name, the test model picked), its groups on the overview. Each
 * change saves the whole upstream (the update is a `PUT`), starting from
 * what it is now. A new upstream is made with the whole form at
 * `/upstreams/new` instead.
 */

import { useState } from "react"
import { zodResolver } from "@hookform/resolvers/zod"
import { useMutation, useQuery } from "@tanstack/react-query"
import { CircleHelp, Download, Eye, EyeOff, Plus } from "lucide-react"
import { Controller, useForm, useWatch } from "react-hook-form"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"
import { z } from "zod"

import {
  listModels,
  testUpstream,
  updateUpstream,
  upstreamTagsQuery,
} from "@/api/upstreams"
import type {
  ListedModel,
  ProtocolName,
  ProviderName,
  Upstream,
  UpstreamInput,
  UpstreamModel,
} from "@/api/types"
import { TagEditor } from "@/components/tag-editor"
import { filledTags } from "@/components/tag-editor"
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
  Field,
  FieldContent,
  FieldDescription,
  FieldError,
  FieldGroup,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import {
  InputGroup,
  InputGroupAddon,
  InputGroupButton,
  InputGroupInput,
} from "@/components/ui/input-group"
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { Spinner } from "@/components/ui/spinner"
import { Switch } from "@/components/ui/switch"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { Textarea } from "@/components/ui/textarea"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { errorText } from "@/i18n/errors"
import { PROTOCOLS, PROVIDERS, presetOf, supports } from "@/lib/presets"
import { FetchModelsDialog } from "./fetch-models-dialog"
import { ModelInput } from "./model-input"
import { inputOf } from "./upstream-form"
import { UpstreamCostRatioDialog } from "./upstream-cost-ratio"

/** Saves a change to the upstream: what it is now, with `change` over
 * it. */
function useUpstreamSave(c: Upstream, onSaved?: () => void) {
  const { t } = useTranslation()
  return useMutation({
    mutationFn: (change: Partial<UpstreamInput>) =>
      updateUpstream(c.id, { ...inputOf(c), ...change }),
    onSuccess: (saved) => {
      toast.success(t("upstreams.saved", { name: saved.name }))
      onSaved?.()
    },
  })
}

/** An optional whole number typed as text; empty means "not set". */
const optionalInt = z
  .string()
  .trim()
  .regex(/^\d*$/, "upstreams.form.numberInvalid")

const num = (s: string) => (s.trim() === "" ? null : Number(s))

const settingsSchema = z.object({
  name: z.string().trim().min(1, "upstreams.form.nameRequired"),
  remark: z.string(),
  tags: z.array(z.object({ key: z.string(), value: z.string() })),
  enabled: z.boolean(),
  protocol: z.enum(["openai_chat", "openai_responses", "openai_embeddings", "rerank", "anthropic", "gemini"]),
  provider: z.enum([
    "generic",
    "deepseek",
    "fastllm",
    "azure",
    "bedrock",
    "vertex",
  ]),
  base_url: z
    .string()
    .trim()
    .regex(/^https?:\/\/\S+$/, "upstreams.form.urlInvalid"),
  /** A new key; empty keeps the current one. */
  key: z.string(),
  max_concurrency: optionalInt,
  max_sessions: optionalInt,
  first_byte_timeout_secs: optionalInt,
  proxy: z.string(),
  allow_conversion: z.boolean(),
})
type Settings = z.infer<typeof settingsSchema>

/** The dialog's tabs; an invalid field opens the tab it is on. */
type SettingsTab = "basics" | "connection" | "advanced"
const TAB_OF: Partial<Record<keyof Settings, SettingsTab>> = {
  name: "basics",
  base_url: "connection",
  key: "connection",
  max_concurrency: "advanced",
  max_sessions: "advanced",
  first_byte_timeout_secs: "advanced",
}

/**
 * The upstream's own settings, in a dialog from its page's header: its
 * name, notes and tags and whether it is on; where it is and its key;
 * its limits, proxy and conversion. One save for all; it starts from the
 * upstream each time it opens.
 */
export function UpstreamSettingsDialog({
  upstream,
  open,
  onOpenChange,
}: {
  upstream: Upstream
  open: boolean
  onOpenChange: (open: boolean) => void
}) {
  const { t } = useTranslation()
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-2xl">
        <DialogHeader>
          <DialogTitle>{t("upstreamSettings.title")}</DialogTitle>
          <DialogDescription>{t("upstreamSettings.hint")}</DialogDescription>
        </DialogHeader>
        {open && (
          <SettingsForm
            upstream={upstream}
            onDone={() => onOpenChange(false)}
          />
        )}
      </DialogContent>
    </Dialog>
  )
}

function SettingsForm({
  upstream: c,
  onDone,
}: {
  upstream: Upstream
  onDone: () => void
}) {
  const { t } = useTranslation()
  const tagKeys = useQuery(upstreamTagsQuery)
  const [tab, setTab] = useState<SettingsTab>("basics")
  const [showKey, setShowKey] = useState(false)
  const form = useForm<Settings>({
    resolver: zodResolver(settingsSchema),
    defaultValues: {
      name: c.name,
      remark: c.remark ?? "",
      tags: c.tags,
      enabled: c.enabled,
      protocol: c.protocol,
      provider: c.provider,
      base_url: c.base_url,
      key: "",
      max_concurrency: c.max_concurrency ? String(c.max_concurrency) : "",
      max_sessions: c.max_sessions ? String(c.max_sessions) : "",
      first_byte_timeout_secs: c.first_byte_timeout_secs
        ? String(c.first_byte_timeout_secs)
        : "",
      proxy: c.proxy ?? "",
      allow_conversion: c.allow_conversion,
    },
  })
  const save = useUpstreamSave(c, onDone)
  const { register, control, formState } = form
  const errors = formState.errors
  const err = (m?: string) =>
    m ? t(m as "upstreams.form.nameRequired") : undefined
  const [protocol, baseUrl, provider] = useWatch({
    control,
    name: ["protocol", "base_url", "provider"],
  })
  const preset = presetOf(protocol, baseUrl, provider)
  const cloud = preset?.cloud ? provider : undefined

  const submit = form.handleSubmit(
    (v) =>
      save.mutate({
        name: v.name.trim(),
        remark: v.remark.trim() || null,
        tags: filledTags(v.tags),
        enabled: v.enabled,
        protocol: v.protocol,
        provider: v.provider,
        base_url: v.base_url.trim(),
        key: v.key.trim() === "" ? null : v.key.trim(),
        max_concurrency: num(v.max_concurrency),
        max_sessions: num(v.max_sessions),
        first_byte_timeout_secs: num(v.first_byte_timeout_secs),
        proxy: v.proxy.trim() || null,
        allow_conversion: v.allow_conversion,
      }),
    // A field left wrong may be on another tab: open the first one's.
    (e) => {
      const first = (Object.keys(TAB_OF) as (keyof Settings)[]).find(
        (k) => e[k]
      )
      if (first) setTab(TAB_OF[first]!)
    }
  )

  return (
    <form noValidate className="flex flex-col gap-4" onSubmit={submit}>
      <Tabs value={tab} onValueChange={(v) => setTab(v as SettingsTab)}>
        <TabsList>
          <TabsTrigger value="basics">
            {t("upstreams.form.sectionBasics")}
          </TabsTrigger>
          <TabsTrigger value="connection">
            {t("upstreamSettings.tabConnection")}
          </TabsTrigger>
          <TabsTrigger value="advanced">
            {t("upstreams.form.sectionAdvanced")}
          </TabsTrigger>
        </TabsList>

        <TabsContent value="basics" className="pt-2">
          <FieldGroup>
            <Field data-invalid={Boolean(errors.name)}>
              <FieldLabel htmlFor="us-name">
                {t("upstreams.form.name")}
              </FieldLabel>
              <Input
                id="us-name"
                autoComplete="off"
                aria-invalid={Boolean(errors.name)}
                {...register("name")}
              />
              {errors.name ? (
                <FieldError>{err(errors.name.message)}</FieldError>
              ) : (
                <FieldDescription>
                  {t("upstreams.form.nameHint")}
                </FieldDescription>
              )}
            </Field>
            <Field>
              <FieldLabel htmlFor="us-remark">
                {t("upstreams.form.remark")}
              </FieldLabel>
              <Textarea id="us-remark" rows={2} {...register("remark")} />
            </Field>
            <Field>
              <FieldLabel>{t("tags.title")}</FieldLabel>
              <Controller
                control={control}
                name="tags"
                render={({ field }) => (
                  <TagEditor
                    value={field.value}
                    onChange={field.onChange}
                    suggestions={tagKeys.data}
                  />
                )}
              />
              <FieldDescription>{t("tags.upstreamHint")}</FieldDescription>
            </Field>
            <Controller
              control={control}
              name="enabled"
              render={({ field }) => (
                <Field orientation="horizontal">
                  <FieldContent>
                    <FieldLabel htmlFor="us-enabled">
                      {t("upstreams.form.enabled")}
                    </FieldLabel>
                    <FieldDescription>
                      {t("upstreams.form.enabledHint")}
                    </FieldDescription>
                  </FieldContent>
                  <Switch
                    id="us-enabled"
                    checked={field.value}
                    onCheckedChange={field.onChange}
                  />
                </Field>
              )}
            />
          </FieldGroup>
        </TabsContent>

        <TabsContent value="connection" className="pt-2">
          <FieldGroup>
            <div className="grid gap-4 sm:grid-cols-2">
              <Field>
                <FieldLabel htmlFor="us-protocol">
                  {t("upstreams.form.protocol")}
                </FieldLabel>
                <Controller
                  control={control}
                  name="protocol"
                  render={({ field }) => (
                    <Select
                      value={field.value}
                      onValueChange={(v) => field.onChange(v as ProtocolName)}
                    >
                      <SelectTrigger id="us-protocol" className="w-full">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectGroup>
                          {Object.entries(PROTOCOLS).map(([value, label]) => (
                            <SelectItem
                              key={value}
                              value={value}
                              disabled={
                                preset !== undefined &&
                                !supports(preset, value as ProtocolName)
                              }
                            >
                              {label}
                            </SelectItem>
                          ))}
                        </SelectGroup>
                      </SelectContent>
                    </Select>
                  )}
                />
              </Field>
              <Field>
                <FieldLabel htmlFor="us-provider">
                  {t("upstreams.form.provider")}
                  <Tooltip>
                    <TooltipTrigger asChild>
                      <button
                        type="button"
                        className="text-muted-foreground hover:text-foreground"
                        aria-label={t("upstreams.form.providerHint")}
                      >
                        <CircleHelp className="size-3.5" />
                      </button>
                    </TooltipTrigger>
                    <TooltipContent className="max-w-64">
                      {t("upstreams.form.providerHint")}
                    </TooltipContent>
                  </Tooltip>
                </FieldLabel>
                <Controller
                  control={control}
                  name="provider"
                  render={({ field }) => (
                    <Select
                      value={field.value}
                      onValueChange={(v) => field.onChange(v as ProviderName)}
                    >
                      <SelectTrigger id="us-provider" className="w-full">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectGroup>
                          <SelectItem value="generic">
                            {t("upstreams.form.providerGeneric")}
                          </SelectItem>
                          {Object.entries(PROVIDERS).map(([id, name]) => (
                            <SelectItem key={id} value={id}>
                              {name}
                            </SelectItem>
                          ))}
                        </SelectGroup>
                      </SelectContent>
                    </Select>
                  )}
                />
              </Field>
            </div>
            <Field data-invalid={Boolean(errors.base_url)}>
              <FieldLabel htmlFor="us-url">
                {t("upstreams.form.baseUrl")}
              </FieldLabel>
              <Input
                id="us-url"
                inputMode="url"
                autoComplete="off"
                className="font-mono"
                aria-invalid={Boolean(errors.base_url)}
                {...register("base_url")}
              />
              {errors.base_url ? (
                <FieldError>{err(errors.base_url.message)}</FieldError>
              ) : (
                <FieldDescription>
                  {t(
                    cloud === "azure"
                      ? "upstreams.form.baseUrlAzure"
                      : cloud === "bedrock"
                        ? "upstreams.form.baseUrlBedrock"
                        : cloud === "vertex"
                          ? "upstreams.form.baseUrlVertex"
                          : preset?.selfHosted
                            ? "upstreams.form.baseUrlSelfHosted"
                            : "upstreams.form.baseUrlHint"
                  )}
                </FieldDescription>
              )}
            </Field>
            <Field data-invalid={Boolean(errors.key)}>
              <FieldLabel htmlFor="us-key">
                {t(c.key ? "upstreams.form.replaceKey" : "upstreams.form.key")}
              </FieldLabel>
              {cloud === "vertex" ? (
                <Textarea
                  id="us-key"
                  rows={4}
                  spellCheck={false}
                  autoComplete="off"
                  placeholder='{"type": "service_account", …}'
                  className="font-mono text-sm"
                  {...register("key")}
                />
              ) : (
                <InputGroup>
                  <InputGroupInput
                    id="us-key"
                    type={showKey ? "text" : "password"}
                    spellCheck={false}
                    autoComplete="off"
                    className="font-mono"
                    placeholder={c.key?.hint}
                    {...register("key")}
                  />
                  <InputGroupAddon align="inline-end">
                    <InputGroupButton
                      size="icon-xs"
                      aria-label={t(
                        showKey
                          ? "upstreams.form.hideKey"
                          : "upstreams.form.showKey"
                      )}
                      aria-pressed={showKey}
                      onClick={() => setShowKey((v) => !v)}
                    >
                      {showKey ? <EyeOff /> : <Eye />}
                    </InputGroupButton>
                  </InputGroupAddon>
                </InputGroup>
              )}
              <FieldDescription>
                {c.key
                  ? t("upstreamSettings.keyKeep", { hint: c.key.hint })
                  : t("upstreams.form.keyHint")}
              </FieldDescription>
            </Field>
          </FieldGroup>
        </TabsContent>

        <TabsContent value="advanced" className="pt-2">
          <FieldGroup>
            <UpstreamCostRatioDialog id={c.id} />
            <div className="grid gap-4 sm:grid-cols-3">
              {(
                [
                  ["max_concurrency", "maxConcurrency"],
                  ["max_sessions", "maxSessions"],
                  ["first_byte_timeout_secs", "firstByteTimeout"],
                ] as const
              ).map(([name, label]) => (
                <Field key={name} data-invalid={Boolean(errors[name])}>
                  <FieldLabel htmlFor={`us-${name}`}>
                    {t(`upstreams.form.${label}`)}
                  </FieldLabel>
                  <Input
                    id={`us-${name}`}
                    inputMode="numeric"
                    aria-invalid={Boolean(errors[name])}
                    {...register(name)}
                  />
                  {errors[name] && (
                    <FieldError>{err(errors[name]?.message)}</FieldError>
                  )}
                </Field>
              ))}
            </div>
            <FieldDescription className="-mt-3">
              {t("upstreams.form.limitsHint")}
            </FieldDescription>
            <Field>
              <FieldLabel htmlFor="us-proxy">
                {t("upstreams.form.proxy")}
              </FieldLabel>
              <Input
                id="us-proxy"
                autoComplete="off"
                className="font-mono"
                placeholder="socks5://127.0.0.1:1080"
                {...register("proxy")}
              />
              <FieldDescription>
                {t("upstreams.form.proxyHint")}
              </FieldDescription>
            </Field>
            <Controller
              control={control}
              name="allow_conversion"
              render={({ field }) => (
                <Field orientation="horizontal">
                  <FieldContent>
                    <FieldLabel htmlFor="us-conversion">
                      {t("upstreams.form.allowConversion")}
                    </FieldLabel>
                    <FieldDescription>
                      {t("upstreams.form.allowConversionHint")}
                    </FieldDescription>
                  </FieldContent>
                  <Switch
                    id="us-conversion"
                    checked={field.value}
                    onCheckedChange={field.onChange}
                  />
                </Field>
              )}
            />
          </FieldGroup>
        </TabsContent>
      </Tabs>

      {save.error && (
        <p role="alert" className="line-clamp-2 text-sm text-destructive">
          {errorText(t, save.error)}
        </p>
      )}
      <DialogFooter>
        <Button type="button" variant="outline" onClick={onDone}>
          {t("common.cancel")}
        </Button>
        <Button type="submit" disabled={!formState.isDirty || save.isPending}>
          {save.isPending && <Spinner data-icon="inline-start" />}
          {t("common.save")}
        </Button>
      </DialogFooter>
    </form>
  )
}

/** The test model select's "the first model" option (a select item
 * cannot have an empty value). */
const FIRST = "__first__"

/**
 * Above the Models tab's table, for those who may change the upstream:
 * fetch its models from the upstream, add some by name, and pick the one
 * its health test uses. Each saves at once.
 */
export function ModelsToolbar({ upstream: c }: { upstream: Upstream }) {
  const { t } = useTranslation()
  const [adding, setAdding] = useState(false)
  const [fetched, setFetched] = useState<ListedModel[] | null>(null)
  const save = useUpstreamSave(c)
  const fetch = useMutation({
    mutationFn: () =>
      listModels({
        protocol: c.protocol,
        provider: c.provider,
        base_url: c.base_url,
        key: null,
        proxy: c.proxy,
        upstream_id: c.id,
      }),
    onSuccess: setFetched,
    onError: (e) => toast.error(errorText(t, e)),
  })
  const names = c.models.map((m) => m.model)
  const testModel =
    c.test_model && names.includes(c.test_model) ? c.test_model : FIRST
  return (
    <div className="flex flex-wrap items-center gap-2">
      <Button
        variant="outline"
        size="sm"
        disabled={c.key === null || fetch.isPending}
        title={c.key === null ? t("upstreams.form.fetchNeedsKey") : undefined}
        onClick={() => fetch.mutate()}
      >
        {fetch.isPending ? (
          <Spinner data-icon="inline-start" />
        ) : (
          <Download data-icon="inline-start" />
        )}
        {t("upstreams.form.fetchModels")}
      </Button>
      <Button variant="outline" size="sm" onClick={() => setAdding(true)}>
        <Plus data-icon="inline-start" />
        {t("upstreamSettings.addModels")}
      </Button>
      <div className="ml-auto flex items-center gap-2">
        <span className="text-sm text-muted-foreground">
          {t("upstreams.form.testModel")}
        </span>
        <Select
          value={testModel}
          disabled={save.isPending || names.length === 0}
          onValueChange={(v) =>
            save.mutate({ test_model: v === FIRST ? null : v })
          }
        >
          <SelectTrigger
            size="sm"
            className="w-56"
            aria-label={t("upstreams.form.testModel")}
          >
            <SelectValue />
          </SelectTrigger>
          <SelectContent align="end">
            <SelectGroup>
              <SelectItem value={FIRST}>
                {t("upstreams.form.testModelFirst")}
              </SelectItem>
              {names.map((n) => (
                <SelectItem key={n} value={n} className="font-mono">
                  {n}
                </SelectItem>
              ))}
            </SelectGroup>
          </SelectContent>
        </Select>
      </div>
      {fetched && (
        <FetchModelsDialog
          open
          onOpenChange={(o) => !o && setFetched(null)}
          available={fetched}
          current={c.models}
          upstream={c}
          test={(model, stream) => testUpstream(c.id, { model, stream })}
          onConfirm={(models) => save.mutate({ models })}
        />
      )}
      {adding && (
        <AddModelsDialog upstream={c} onOpenChange={(o) => setAdding(o)} />
      )}
    </div>
  )
}

/** Adds models by name (or `name=upstream-name` for an alias), as the
 * new upstream form takes them. Saved when confirmed. */
function AddModelsDialog({
  upstream: c,
  onOpenChange,
}: {
  upstream: Upstream
  onOpenChange: (open: boolean) => void
}) {
  const { t } = useTranslation()
  const [models, setModels] = useState<UpstreamModel[]>(c.models)
  const save = useUpstreamSave(c, () => onOpenChange(false))
  const added = models.length - c.models.length
  return (
    <Dialog open onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>
            {t("upstreamSettings.addModelsTitle", { name: c.name })}
          </DialogTitle>
          <DialogDescription>
            {t("upstreams.form.modelsHint")}
          </DialogDescription>
        </DialogHeader>
        <ModelInput value={models} onChange={setModels} />
        {save.error && (
          <p role="alert" className="line-clamp-2 text-sm text-destructive">
            {errorText(t, save.error)}
          </p>
        )}
        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)}>
            {t("common.cancel")}
          </Button>
          <Button
            disabled={
              save.isPending ||
              models.length === 0 ||
              JSON.stringify(models) === JSON.stringify(c.models)
            }
            onClick={() => save.mutate({ models })}
          >
            {save.isPending && <Spinner data-icon="inline-start" />}
            {added > 0
              ? t("upstreamSettings.addCount", { count: added })
              : t("common.save")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
