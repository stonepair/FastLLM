import { useState } from "react"
import { useNavigate } from "@tanstack/react-router"
import { zodResolver } from "@hookform/resolvers/zod"
import { useMutation, useQuery } from "@tanstack/react-query"
import { CircleHelp, Dices, Download, Eye, EyeOff } from "lucide-react"
import {
  Controller,
  type FieldErrors,
  useForm,
  useWatch,
} from "react-hook-form"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import {
  upstreamsQuery,
  upstreamTagsQuery,
  createUpstream,
  createUpstreams,
  listModels,
  testDraftUpstream,
} from "@/api/upstreams"
import { groupsQuery } from "@/api/groups"
import type {
  Upstream,
  Group,
  UpstreamModel,
  ProtocolName,
  ProviderName,
  ListedModel,
  TestDraftModelRequest,
} from "@/api/types"
import { Button } from "@/components/ui/button"
import {
  Field,
  FieldContent,
  FieldDescription,
  FieldError,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import {
  InputGroup,
  InputGroupAddon,
  InputGroupButton,
  InputGroupInput,
  InputGroupTextarea,
} from "@/components/ui/input-group"
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip"
import { Spinner } from "@/components/ui/spinner"
import { Switch } from "@/components/ui/switch"
import { Textarea } from "@/components/ui/textarea"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { VendorIcon } from "@/components/vendor-icon"
import { errorText } from "@/i18n/errors"
import { splitKeys } from "@/lib/split-keys"
import {
  DEFAULT_PRESET,
  PRESETS,
  PROTOCOLS,
  PROVIDERS,
  presetOf,
  supports,
  urlFor,
} from "@/lib/presets"
import { randomName } from "@/lib/random-name"
import { cn } from "@/lib/utils"
import { vendorById } from "@/lib/vendors"
import { FetchModelsDialog } from "./fetch-models-dialog"
import { ModelInput } from "./model-input"
import { isLive } from "./health"
import { useCanWrite } from "@/app/can"
import { useCrumbs } from "@/app/crumbs"
import { listView } from "@/app/last-list"
import { TagEditor } from "@/components/tag-editor"
import { FormSection } from "@/components/form-section"
import { useUnsavedChanges } from "@/hooks/use-unsaved-changes"
import { GroupsField } from "./routing-field"
import { membersOf } from "./order"
import {
  batchKeys,
  defaults,
  schema,
  toInput,
  type Values,
} from "./upstream-form"
import { PlaceDialog } from "./place-dialog"
import { QueryError } from "@/components/query-error"

/** The test model select's "the first model" option (a select item
 * cannot have an empty value). */
const FIRST = "__first__"

/**
 * `/upstreams/new`. `batch` opens it in bulk mode: one upstream per key.
 * An upstream is edited on its own page (`upstream-settings.tsx`), not
 * through this form.
 */
export function UpstreamEditorPage({
  batch,
  group,
  fromSetup,
}: {
  batch?: boolean
  /** A new upstream starts in this group (its short id). */
  group?: string
  fromSetup?: boolean
}) {
  const upstreams = useQuery(upstreamsQuery)
  // The form starts from every group (a row each), so it waits for them.
  const groups = useQuery(groupsQuery)
  if (groups.error)
    return <QueryError error={groups.error} retry={groups.refetch} />
  if (upstreams.isPending || groups.isPending) return null
  return (
    <UpstreamForm
      groups={groups.data}
      firstLevel={firstLevelIn(upstreams.data ?? [])}
      batch={batch}
      startIn={groups.data.find((g) => g.sid === group)?.id}
      fromSetup={fromSetup}
    />
  )
}

/** Where an upstream joining a group starts: the group's highest live
 * level, so it shares the first level there. */
function firstLevelIn(upstreams: Upstream[]) {
  return (group: number) => {
    const ps = membersOf(upstreams, group)
      .filter((m) => isLive(m.upstream))
      .map((m) => m.place.priority)
    return ps.length ? Math.max(...ps) : 0
  }
}

/** The new-upstream form: every part at once. */
function UpstreamForm({
  groups: allGroups,
  firstLevel,
  batch: startBatch = false,
  startIn,
  fromSetup,
}: {
  /** Every group, a row each in the form. */
  groups: Group[]
  /** Where the upstream starts in a group it joins. */
  firstLevel: (group: number) => number
  /** A new upstream's form starts in bulk mode. */
  batch?: boolean
  /** A new upstream's form starts with this group checked. */
  startIn?: number
  fromSetup?: boolean
}) {
  const { t } = useTranslation()
  useCrumbs({ label: t("upstreams.form.createTitle") })
  const canWrite = useCanWrite("upstreams")
  const navigate = useNavigate()
  const tagKeys = useQuery(upstreamTagsQuery)
  // A new upstream starts with a name of its vendor and four random
  // characters (openai-k3f9); while it is untouched, picking another
  // vendor renames it to match.
  const [generated, setGenerated] = useState(() =>
    randomName(DEFAULT_PRESET.vendor)
  )
  const form = useForm<Values>({
    resolver: zodResolver(schema),
    defaultValues: {
      ...defaults(undefined, allGroups, firstLevel, startIn),
      ...(generated !== null && { name: generated }),
      batch: startBatch,
    },
  })
  const { register, control, setValue, getValues, formState } = form
  const errors = formState.errors
  const err = (m?: string) =>
    m ? t(m as "upstreams.form.nameRequired") : undefined
  const [protocol, baseUrl, typedKey, models, enabled, provider, batch] =
    useWatch({
      control,
      name: [
        "protocol",
        "base_url",
        "key",
        "models",
        "enabled",
        "provider",
        "batch",
      ],
    })
  const allUpstreams = useQuery(upstreamsQuery)
  const hasKey = typedKey.trim() !== ""
  const live = enabled && hasKey
  // How many upstreams a batch makes.
  const batchCount = batch ? splitKeys(typedKey).length : 0
  // A self-hosted server matches no URL of its own: the one picked here
  // stays chosen while the protocol is still OpenAI Chat.
  // A new upstream starts on the default preset, which may be one.
  const [picked, setPicked] = useState<string | null>(DEFAULT_PRESET.vendor)
  const pickedSelfHosted = PRESETS.find(
    (p) => p.selfHosted && p.vendor === picked && supports(p, protocol)
  )
  const preset = pickedSelfHosted ?? presetOf(protocol, baseUrl, provider)
  const cloud = preset?.cloud ? provider : undefined
  // The vendor adaptation follows the vendor picked; it is chosen by hand
  // only for an address no vendor matches, or one set apart from it.
  const pickProvider = !preset || preset.provider !== provider
  const [fetched, setFetched] = useState<{
    models: ListedModel[]
    target: Omit<TestDraftModelRequest, "model" | "stream">
  } | null>(null)
  // The typed key, shown by default to check it against the one copied;
  // hidden on request.
  const [showKey, setShowKey] = useState(true)
  // Up a level: back to the list as it was left; a new upstream started
  // from a group's page goes back there, saved or not.
  const fromGroup =
    startIn !== undefined ? allGroups.find((g) => g.id === startIn) : undefined
  const back = () => {
    if (fromSetup) return void navigate({ to: "/", replace: true })
    if (fromGroup)
      return void navigate({ to: "/groups/$id", params: { id: fromGroup.sid } })
    void navigate(listView("/upstreams"))
  }
  // Leaving with changes asks first; saving lets the page go.
  const unsaved = useUnsavedChanges(formState.isDirty)

  // Where saving goes: a new upstream to its own page, a batch to the
  // list.
  const done = async (saved: Upstream[]) => {
    if (fromSetup) await navigate({ to: "/", replace: true })
    else if (saved.length > 1) await navigate(listView("/upstreams"))
    else
      await navigate({
        to: "/upstreams/$id",
        params: { id: saved[0].sid },
        replace: true,
      })
  }
  const [placing, setPlacing] = useState<{
    saved: Upstream[]
    joined: Group[]
  } | null>(null)

  const save = useMutation({
    mutationFn: async (v: Values): Promise<Upstream[]> =>
      v.batch
        ? createUpstreams(toInput(v), batchKeys(v))
        : [await createUpstream(toInput(v))],
    onSuccess: async (saved, v) => {
      unsaved.release()
      toast.success(
        saved.length > 1
          ? t("upstreams.createdMany", {
              count: saved.length,
              name: saved[0].name,
            })
          : t("upstreams.created", { name: saved[0].name })
      )
      // Groups joined just now: the upstream starts at their first level,
      // and its place there is set on the group. Ask before moving on.
      const joined = allGroups.filter((g) =>
        v.groups.some((x) => x.on && x.id === g.id)
      )
      // Started from a group's page: back there, where the upstream now
      // shows in the group's order.
      if (fromGroup) {
        await navigate({
          to: "/groups/$id",
          params: { id: fromGroup.sid },
          replace: true,
        })
      } else if (joined.length > 0) setPlacing({ saved, joined })
      else await done(saved)
    },
  })

  // The form can be long: a field left wrong may be out of sight. Say
  // which ones in a toast, and bring the first into view.
  function invalid(e: FieldErrors<Values>) {
    const labels: Partial<Record<keyof Values, string>> = {
      name: t("upstreams.form.name"),
      base_url: t("upstreams.form.baseUrl"),
      key: t("upstreams.form.key"),
      models: t("upstreams.form.models"),
      groups: t("upstreams.form.groups"),
      max_concurrency: t("upstreams.form.maxConcurrency"),
      max_sessions: t("upstreams.form.maxSessions"),
      first_byte_timeout_secs: t("upstreams.form.firstByteTimeout"),
    }
    const wrong = (Object.keys(labels) as (keyof Values)[]).filter((k) => e[k])
    toast.error(t("upstreams.form.invalidTitle"), {
      description: wrong.map((k) => labels[k]).join(t("common.listSep")),
    })
    // After React draws the errors, so the first marked field is found.
    requestAnimationFrame(() =>
      document
        .querySelector('[data-invalid="true"]')
        ?.scrollIntoView({ behavior: "smooth", block: "center" })
    )
  }

  const fetchModels = useMutation({
    mutationFn: async () => {
      const v = getValues()
      const typed = splitKeys(v.key)[0]
      const target = {
        protocol: v.protocol,
        provider: v.provider,
        base_url: v.base_url.trim(),
        key: typed ?? "",
        proxy: v.proxy.trim() || null,
      }
      const models = await listModels({
        ...target,
        key: typed ?? null,
        upstream_id: null,
      })
      setFetched({ models, target })
    },
    onError: (e) => toast.error(errorText(t, e)),
  })

  // Another protocol of the chosen vendor moves to that protocol's base
  // URL. A self-hosted server or cloud platform keeps the address typed:
  // one root serves all of its protocols.
  function pickProtocol(next: ProtocolName) {
    setValue("protocol", next)
    if (!preset || preset.selfHosted || preset.cloud) return
    const url = urlFor(preset, next)
    if (url)
      setValue("base_url", url, { shouldValidate: formState.isSubmitted })
  }

  // Custom: an address of one's own, so a hosted vendor's is cleared to
  // be typed over; a self-hosted server's stays as a starting point.
  function pickCustom() {
    setPicked(null)
    setValue("provider", "generic")
    if (preset && !preset.selfHosted) setValue("base_url", "")
  }

  function pickPreset(vendor: string) {
    const p = PRESETS.find((x) => x.vendor === vendor)
    if (!p) return
    setPicked(p.vendor)
    setValue("protocol", p.protocol)
    setValue("base_url", p.baseUrl, { shouldValidate: formState.isSubmitted })
    setValue("provider", p.provider)
    const name = getValues("name").trim()
    if (name === "" || name === generated) rename(p.vendor)
  }

  /** A new random name with `prefix` (the vendor's id). */
  function rename(prefix: string) {
    const taken = new Set((allUpstreams.data ?? []).map((c) => c.name))
    const name = randomName(prefix, taken)
    setGenerated(name)
    setValue("name", name, { shouldValidate: formState.isSubmitted })
  }

  const canFetch = /^https?:\/\/\S+$/.test(baseUrl.trim()) && hasKey

  return (
    <form
      noValidate
      className="mx-auto flex w-full max-w-5xl flex-col"
      onSubmit={form.handleSubmit((v) => save.mutate(v), invalid)}
    >
      <div className="flex flex-col gap-1 pb-6">
        <h1 className="truncate text-xl font-semibold tracking-tight">
          {t("upstreams.form.createTitle")}
        </h1>
        <p className="text-sm text-muted-foreground">
          {t("upstreams.form.description")}
        </p>
      </div>

      <FormSection
        id="section-endpoint"
        title={t("upstreams.form.sectionBasics")}
        description={t("upstreams.form.sectionBasicsHint")}
      >
        <Field>
          <FieldLabel>{t("upstreams.form.preset")}</FieldLabel>
          <ToggleGroup
            type="single"
            variant="outline"
            spacing={2}
            className="grid w-full grid-cols-2 sm:grid-cols-3 lg:grid-cols-4"
            value={preset?.vendor ?? "custom"}
            onValueChange={(v) => {
              if (v === "custom") pickCustom()
              else if (v) pickPreset(v)
            }}
          >
            {PRESETS.map((p) => {
              const vendor = vendorById.get(p.vendor)
              return (
                <ToggleGroupItem
                  key={p.vendor}
                  value={p.vendor}
                  className="h-10 justify-start px-3 data-[state=on]:border-primary data-[state=on]:bg-primary/5"
                >
                  <VendorIcon
                    name={p.vendor}
                    vendor={vendor}
                    size="sm"
                    className="border-0 bg-transparent"
                  />
                  <span className="truncate">{vendor?.name ?? p.vendor}</span>
                </ToggleGroupItem>
              )
            })}
            <ToggleGroupItem
              value="custom"
              disabled={!preset}
              className="h-10 justify-start px-3 data-[state=on]:border-primary data-[state=on]:bg-primary/5"
            >
              {t("upstreams.form.custom")}
            </ToggleGroupItem>
          </ToggleGroup>
        </Field>
        <div
          className={cn(
            "grid gap-6",
            pickProvider
              ? "sm:grid-cols-[12rem_12rem_minmax(0,1fr)]"
              : "sm:grid-cols-[12rem_minmax(0,1fr)]"
          )}
        >
          <Field>
            <FieldLabel htmlFor="ch-protocol">
              {t("upstreams.form.protocol")}
            </FieldLabel>
            <Controller
              control={control}
              name="protocol"
              render={({ field }) => (
                <Select
                  value={field.value}
                  onValueChange={(v) => pickProtocol(v as ProtocolName)}
                >
                  <SelectTrigger id="ch-protocol" className="w-full">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    <SelectGroup>
                      {Object.entries(PROTOCOLS).map(([value, label]) => (
                        <SelectItem
                          key={value}
                          value={value}
                          // A vendor's undocumented protocols are greyed
                          // out; "custom" allows any.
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
          {pickProvider && (
            <Field>
              <FieldLabel htmlFor="ch-provider">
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
                    <SelectTrigger id="ch-provider" className="w-full">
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
          )}
          <Field data-invalid={Boolean(errors.base_url)}>
            <FieldLabel htmlFor="ch-url">
              {t("upstreams.form.baseUrl")}
            </FieldLabel>
            <Input
              id="ch-url"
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
        </div>
        <Field data-invalid={Boolean(errors.name)} className="sm:max-w-sm">
          <FieldLabel htmlFor="ch-name">{t("upstreams.form.name")}</FieldLabel>
          <div className="flex gap-2">
            <Input
              id="ch-name"
              autoComplete="off"
              aria-invalid={Boolean(errors.name)}
              {...register("name")}
            />
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  type="button"
                  variant="outline"
                  size="icon"
                  aria-label={t("upstreams.form.renameRandom")}
                  onClick={() => rename(preset?.vendor ?? "upstream")}
                >
                  <Dices />
                </Button>
              </TooltipTrigger>
              <TooltipContent>
                {t("upstreams.form.renameRandom")}
              </TooltipContent>
            </Tooltip>
          </div>
          {errors.name ? (
            <FieldError>{err(errors.name.message)}</FieldError>
          ) : (
            <FieldDescription>{t("upstreams.form.nameHint")}</FieldDescription>
          )}
        </Field>
        <Field>
          <FieldLabel htmlFor="ch-remark">
            {t("upstreams.form.remark")}
          </FieldLabel>
          <Textarea id="ch-remark" rows={2} {...register("remark")} />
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
      </FormSection>

      <FormSection
        id="section-keys"
        title={t("upstreams.form.sectionKeys")}
        description={t("upstreams.form.sectionKeysHint")}
      >
        <Field orientation="horizontal">
          <FieldContent>
            <FieldLabel htmlFor="ch-batch">
              {t("upstreams.form.batch")}
            </FieldLabel>
            <FieldDescription>{t("upstreams.form.batchHint")}</FieldDescription>
          </FieldContent>
          <Controller
            control={control}
            name="batch"
            render={({ field }) => (
              <Switch
                id="ch-batch"
                checked={field.value}
                onCheckedChange={(on) => {
                  field.onChange(on)
                  if (formState.isSubmitted) void form.trigger("key")
                }}
              />
            )}
          />
        </Field>
        <Field data-invalid={Boolean(errors.key)}>
          <FieldLabel htmlFor="ch-key">
            {t(batch ? "upstreams.form.batchKeys" : "upstreams.form.key")}
          </FieldLabel>
          {batch || cloud === "vertex" ? (
            <Textarea
              id="ch-key"
              rows={batch ? 6 : 4}
              spellCheck={false}
              autoComplete="off"
              placeholder={
                cloud === "vertex"
                  ? '{"type": "service_account", …}'
                  : undefined
              }
              className="font-mono text-sm"
              aria-invalid={Boolean(errors.key)}
              {...register("key")}
            />
          ) : (
            <InputGroup>
              {showKey ? (
                // Shown, it wraps, so a long key reads whole.
                <InputGroupTextarea
                  id="ch-key"
                  rows={1}
                  spellCheck={false}
                  autoComplete="off"
                  placeholder={
                    cloud === "bedrock" ? "ABSK…  AKIA…|SECRET" : undefined
                  }
                  className="min-h-0 font-mono break-all"
                  aria-invalid={Boolean(errors.key)}
                  onKeyDown={(e) => e.key === "Enter" && e.preventDefault()}
                  {...register("key")}
                />
              ) : (
                <InputGroupInput
                  id="ch-key"
                  type="password"
                  spellCheck={false}
                  autoComplete="off"
                  className="font-mono"
                  aria-invalid={Boolean(errors.key)}
                  {...register("key")}
                />
              )}
              <InputGroupAddon align="inline-end" className="self-start">
                <InputGroupButton
                  size="icon-xs"
                  aria-label={t(
                    showKey
                      ? "upstreams.form.hideKey"
                      : "upstreams.form.showKey"
                  )}
                  aria-pressed={!showKey}
                  onClick={() => setShowKey((v) => !v)}
                >
                  {showKey ? <EyeOff /> : <Eye />}
                </InputGroupButton>
              </InputGroupAddon>
            </InputGroup>
          )}
          {errors.key ? (
            <FieldError>{err(errors.key.message)}</FieldError>
          ) : (
            <FieldDescription>
              {batch && batchCount > 0
                ? t("upstreams.form.batchCount", { count: batchCount })
                : t(
                    cloud === "azure"
                      ? "upstreams.form.keysAzure"
                      : cloud === "bedrock"
                        ? "upstreams.form.keysBedrock"
                        : cloud === "vertex"
                          ? "upstreams.form.keysVertex"
                          : preset?.selfHosted
                            ? "upstreams.form.keysSelfHosted"
                            : "upstreams.form.keyHint"
                  )}
            </FieldDescription>
          )}
        </Field>
      </FormSection>

      <FormSection
        id="section-models"
        title={t("upstreams.form.sectionModels")}
        description={t("upstreams.form.sectionModelsHint")}
        aside={
          <>
            <Button
              type="button"
              variant="outline"
              size="sm"
              disabled={!canFetch || fetchModels.isPending}
              title={canFetch ? undefined : t("upstreams.form.fetchNeedsKey")}
              onClick={() => fetchModels.mutate()}
            >
              {fetchModels.isPending ? (
                <Spinner data-icon="inline-start" />
              ) : (
                <Download data-icon="inline-start" />
              )}
              {t("upstreams.form.fetchModels")}
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              disabled={models.length === 0}
              onClick={() => setValue("models", [], { shouldDirty: true })}
            >
              {t("upstreams.form.clearModels")}
            </Button>
          </>
        }
      >
        <Field data-invalid={Boolean(errors.models)}>
          <FieldLabel htmlFor="ch-models">
            {t("upstreams.form.models")}
          </FieldLabel>
          <Controller
            control={control}
            name="models"
            render={({ field }) => (
              <ModelInput
                id="ch-models"
                value={field.value as UpstreamModel[]}
                onChange={field.onChange}
                invalid={Boolean(errors.models)}
              />
            )}
          />
          {errors.models ? (
            <FieldError>{err(errors.models.message)}</FieldError>
          ) : (
            <FieldDescription>
              {t("upstreams.form.modelsHint")}
            </FieldDescription>
          )}
        </Field>
        <Field>
          <FieldLabel htmlFor="ch-test-model">
            {t("upstreams.form.testModel")}
          </FieldLabel>
          <Controller
            control={control}
            name="test_model"
            render={({ field }) => {
              const names = (models as UpstreamModel[]).map((m) => m.model)
              // A test model since removed from the list falls back to
              // the first.
              const value = names.includes(field.value) ? field.value : FIRST
              return (
                <Select
                  value={value}
                  onValueChange={(v) => field.onChange(v === FIRST ? "" : v)}
                  disabled={names.length === 0}
                >
                  <SelectTrigger id="ch-test-model" className="w-full sm:w-80">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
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
              )
            }}
          />
          <FieldDescription>
            {t("upstreams.form.testModelHint")}
          </FieldDescription>
        </Field>
      </FormSection>

      <FormSection
        id="section-routing"
        title={t("upstreams.form.sectionRouting")}
        description={t("upstreams.form.sectionRoutingHint")}
      >
        <Field data-invalid={Boolean(errors.groups)}>
          <FieldLabel>{t("upstreams.form.groups")}</FieldLabel>
          {allGroups.length > 0 ? (
            <Controller
              control={control}
              name="groups"
              render={({ field }) => (
                <GroupsField
                  groups={allGroups}
                  upstreams={allUpstreams.data ?? []}
                  live={live}
                  value={field.value}
                  onChange={field.onChange}
                />
              )}
            />
          ) : (
            <p className="text-sm text-muted-foreground">
              {t("upstreams.form.noGroups")}
            </p>
          )}
          {errors.groups ? (
            <FieldError>{err(errors.groups.message)}</FieldError>
          ) : (
            <FieldDescription>
              {t("upstreams.form.groupsHint")}
            </FieldDescription>
          )}
        </Field>
        <Controller
          control={control}
          name="enabled"
          render={({ field }) => (
            <Field orientation="horizontal">
              <FieldContent>
                <FieldLabel htmlFor="ch-enabled">
                  {t("upstreams.form.enabled")}
                </FieldLabel>
                <FieldDescription>
                  {t("upstreams.form.enabledHint")}
                </FieldDescription>
              </FieldContent>
              <Switch
                id="ch-enabled"
                checked={field.value}
                onCheckedChange={field.onChange}
              />
            </Field>
          )}
        />
      </FormSection>

      <FormSection
        id="section-advanced"
        title={t("upstreams.form.sectionAdvanced")}
        description={t("upstreams.form.sectionAdvancedHint")}
      >
        <div className="grid gap-6 sm:grid-cols-3">
          {(
            [
              ["max_concurrency", "maxConcurrency"],
              ["max_sessions", "maxSessions"],
              ["first_byte_timeout_secs", "firstByteTimeout"],
            ] as const
          ).map(([name, label]) => (
            <Field key={name} data-invalid={Boolean(errors[name])}>
              <FieldLabel htmlFor={`ch-${name}`}>
                {t(`upstreams.form.${label}`)}
              </FieldLabel>
              <Input
                id={`ch-${name}`}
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
        <div className="grid gap-6 sm:grid-cols-2">
          <Field>
            <FieldLabel htmlFor="ch-proxy">
              {t("upstreams.form.proxy")}
            </FieldLabel>
            <Input
              id="ch-proxy"
              autoComplete="off"
              className="font-mono"
              placeholder="socks5://127.0.0.1:1080"
              {...register("proxy")}
            />
            <FieldDescription>{t("upstreams.form.proxyHint")}</FieldDescription>
          </Field>
        </div>
        <Controller
          control={control}
          name="allow_conversion"
          render={({ field }) => (
            <Field orientation="horizontal">
              <FieldContent>
                <FieldLabel htmlFor="ch-conversion">
                  {t("upstreams.form.allowConversion")}
                </FieldLabel>
                <FieldDescription>
                  {t("upstreams.form.allowConversionHint")}
                </FieldDescription>
              </FieldContent>
              <Switch
                id="ch-conversion"
                checked={field.value}
                onCheckedChange={field.onChange}
              />
            </Field>
          )}
        />
      </FormSection>

      {/* Actions stay in reach however long the form is. */}
      {canWrite && (
        <div className="sticky bottom-0 flex items-center justify-end gap-2 border-t bg-background/95 py-3 backdrop-blur">
          {save.error && (
            <p
              role="alert"
              className="mr-auto line-clamp-2 text-sm text-destructive"
            >
              {errorText(t, save.error)}
            </p>
          )}
          <Button
            type="button"
            variant="outline"
            onClick={() => {
              unsaved.release()
              back()
            }}
          >
            {t("common.cancel")}
          </Button>
          <Button type="submit" disabled={save.isPending}>
            {save.isPending && <Spinner data-icon="inline-start" />}
            {t("upstreams.create")}
          </Button>
        </div>
      )}

      {placing && (
        <PlaceDialog
          groups={placing.joined}
          onDone={() => void done(placing.saved)}
        />
      )}

      {fetched && (
        <FetchModelsDialog
          open
          onOpenChange={(o) => !o && setFetched(null)}
          available={fetched.models}
          current={getValues("models") as UpstreamModel[]}
          test={(model, stream) =>
            testDraftUpstream({ ...fetched.target, model, stream })
          }
          onConfirm={(models) =>
            setValue("models", models, {
              shouldDirty: true,
              shouldValidate: formState.isSubmitted,
            })
          }
        />
      )}
      {unsaved.guard}
    </form>
  )
}
