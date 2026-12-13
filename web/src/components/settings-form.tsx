/**
 * A settings page's form, for any level: the settings come with their
 * kind (bool, int with a range, enum, id list, UTC offset), so a field
 * is drawn from it and checked against it before the server checks
 * again. A page lists its sections and labels; a setting it does not
 * label is not shown, so a new server setting stays hidden until it is
 * given words.
 *
 * Saving sends only what changed. A setting changed back to its default
 * is sent as `null`, so it is stored as "default" and follows the
 * default if that ever moves.
 */

import { type ReactNode, useMemo, useState } from "react"
import { useMutation, type UseQueryResult } from "@tanstack/react-query"
import { RotateCcw } from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { type SettingsLevel, updateSettings } from "@/api/settings"
import type { SettingKind, SettingView, Settings } from "@/api/types"
import { FormSection } from "@/components/form-section"
import { QueryError } from "@/components/query-error"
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
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { Skeleton } from "@/components/ui/skeleton"
import { Spinner } from "@/components/ui/spinner"
import { Switch } from "@/components/ui/switch"
import { useUnsavedChanges } from "@/hooks/use-unsaved-changes"
import { errorText } from "@/i18n/errors"
import { cn } from "@/lib/utils"

/** How a page shows one setting. */
export type SettingField = {
  key: string
  label: string
  hint?: string
  /** Shown under the field while its value differs from the saved one. */
  warnOnChange?: string
  /** Labels of an enum's values, by value. */
  options?: Record<string, string>
  /** "Days, 0 forever" and the like, after a number. */
  unit?: string
  /** Draws the input instead of the default for the kind. */
  render?: (p: FieldInputProps) => ReactNode
}

export type SettingSection = {
  title: string
  description: string
  fields: SettingField[]
}

export type FieldInputProps = {
  id: string
  value: unknown
  onChange: (v: unknown) => void
  disabled: boolean
}

/** `+08:00`, `-05:30`, `UTC`. */
const OFFSET = /^(utc|z|[+-](0\d|1[0-4]):?[0-5]\d)$/i

/** Why `v` is not a valid `kind`, as a translation key, or null. */
export function problem(kind: SettingKind, v: unknown): string | null {
  switch (kind.type) {
    case "int": {
      if (typeof v !== "number" || !Number.isInteger(v))
        return "settings.invalid.int"
      return v < kind.min || v > kind.max ? "settings.invalid.range" : null
    }
    case "utc_offset":
      return typeof v === "string" && OFFSET.test(v.trim())
        ? null
        : "settings.invalid.offset"
    default:
      return null
  }
}

/** Equal as stored JSON (id lists compare as sets). */
export function same(a: unknown, b: unknown): boolean {
  if (Array.isArray(a) && Array.isArray(b))
    return (
      a.length === b.length &&
      [...a].sort().join(",") === [...b].sort().join(",")
    )
  return JSON.stringify(a) === JSON.stringify(b)
}

export function SettingsForm({
  level,
  query,
  sections,
  readOnlyHint,
}: {
  level: SettingsLevel
  query: UseQueryResult<Settings>
  sections: SettingSection[]
  /** Said above the form when the caller may only read. */
  readOnlyHint?: string
}) {
  if (query.error)
    return <QueryError error={query.error} retry={query.refetch} />
  if (!query.data)
    return (
      <div className="flex flex-col gap-4">
        <Skeleton className="h-24 w-full" />
        <Skeleton className="h-24 w-full" />
      </div>
    )
  // Remounted when the saved values change, so the form starts from them.
  return (
    <Form
      key={JSON.stringify(query.data.settings.map((s) => s.value))}
      level={level}
      settings={query.data}
      sections={sections}
      readOnlyHint={readOnlyHint}
    />
  )
}

function Form({
  level,
  settings,
  sections,
  readOnlyHint,
}: {
  level: SettingsLevel
  settings: Settings
  sections: SettingSection[]
  readOnlyHint?: string
}) {
  const { t } = useTranslation()
  const byKey = useMemo(
    () => new Map(settings.settings.map((s) => [s.key, s])),
    [settings]
  )
  const [draft, setDraft] = useState<Record<string, unknown>>({})
  const editable = settings.can_edit
  const valueOf = (s: SettingView) => (s.key in draft ? draft[s.key] : s.value)
  const changed = Object.keys(draft).filter((k) => {
    const s = byKey.get(k)
    return s !== undefined && !same(draft[k], s.value)
  })
  const errors = Object.fromEntries(
    changed
      .map((k) => [k, problem(byKey.get(k)!.kind, draft[k])] as const)
      .filter(([, p]) => p !== null)
  ) as Record<string, string>
  const unsaved = useUnsavedChanges(changed.length > 0)

  const save = useMutation({
    mutationFn: () => {
      const body: Record<string, unknown> = {}
      for (const k of changed) {
        const s = byKey.get(k)!
        const v =
          s.kind.type === "utc_offset" ? String(draft[k]).trim() : draft[k]
        body[k] = same(v, s.default) ? null : v
      }
      return updateSettings(level, body)
    },
    onSuccess: () => {
      unsaved.release()
      toast.success(t("settings.saved"))
    },
  })

  return (
    <form
      noValidate
      className="flex flex-col"
      onSubmit={(e) => {
        e.preventDefault()
        if (changed.length > 0 && Object.keys(errors).length === 0)
          save.mutate()
      }}
    >
      {!editable && readOnlyHint && (
        <p className="pb-4 text-sm text-muted-foreground">{readOnlyHint}</p>
      )}
      {sections.map((sec) => {
        const fields = sec.fields.filter((f) => byKey.has(f.key))
        if (fields.length === 0) return null
        return (
          <FormSection
            key={sec.title}
            title={sec.title}
            description={sec.description}
          >
            {fields.map((f) => {
              const s = byKey.get(f.key)!
              const value = valueOf(s)
              return (
                <SettingRow
                  key={f.key}
                  field={f}
                  setting={s}
                  value={value}
                  error={errors[f.key]}
                  changed={!same(value, s.value)}
                  disabled={!editable}
                  onChange={(v) => setDraft((d) => ({ ...d, [f.key]: v }))}
                  onReset={() =>
                    setDraft((d) => ({ ...d, [f.key]: s.default }))
                  }
                />
              )
            })}
          </FormSection>
        )
      })}
      {editable && (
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
            disabled={changed.length === 0}
            onClick={() => setDraft({})}
          >
            {t("settings.discard")}
          </Button>
          <Button
            type="submit"
            disabled={
              changed.length === 0 ||
              Object.keys(errors).length > 0 ||
              save.isPending
            }
          >
            {save.isPending && <Spinner data-icon="inline-start" />}
            {changed.length > 0
              ? t("settings.saveCount", { count: changed.length })
              : t("common.save")}
          </Button>
        </div>
      )}
      {unsaved.guard}
    </form>
  )
}

function SettingRow({
  field: f,
  setting: s,
  value,
  error,
  changed,
  disabled,
  onChange,
  onReset,
}: {
  field: SettingField
  setting: SettingView
  value: unknown
  error?: string
  changed: boolean
  disabled: boolean
  onChange: (v: unknown) => void
  onReset: () => void
}) {
  const { t } = useTranslation()
  const id = `setting-${s.key}`
  const isDefault = same(value, s.default)
  const reset = !disabled && !isDefault && (
    <Button
      type="button"
      variant="ghost"
      size="xs"
      className="text-muted-foreground"
      onClick={onReset}
    >
      <RotateCcw data-icon="inline-start" />
      {t("settings.reset")}
    </Button>
  )
  const input = f.render ? (
    f.render({ id, value, onChange, disabled })
  ) : (
    <DefaultInput
      id={id}
      kind={s.kind}
      value={value}
      onChange={onChange}
      disabled={disabled}
      options={f.options}
      unit={f.unit}
      invalid={Boolean(error)}
    />
  )
  const below = (
    <>
      {error ? (
        <FieldError>
          {t(error as "settings.invalid.int", {
            min: s.kind.type === "int" ? s.kind.min : 0,
            max: s.kind.type === "int" ? s.kind.max : 0,
          })}
        </FieldError>
      ) : (
        f.hint && <FieldDescription>{f.hint}</FieldDescription>
      )}
      {changed && f.warnOnChange && (
        <p className="text-xs text-warning">{f.warnOnChange}</p>
      )}
      {!isDefault && (
        <p className="text-xs text-muted-foreground">
          {t("settings.default", { value: shown(s.default, f) })}
        </p>
      )}
    </>
  )

  if (s.kind.type === "bool")
    return (
      <Field orientation="horizontal" data-invalid={Boolean(error)}>
        <FieldContent>
          <FieldLabel htmlFor={id}>{f.label}</FieldLabel>
          {below}
        </FieldContent>
        <div className="flex items-center gap-1">
          {reset}
          {input}
        </div>
      </Field>
    )
  return (
    <Field data-invalid={Boolean(error)}>
      <div className="flex items-center justify-between gap-2">
        <FieldLabel htmlFor={id}>{f.label}</FieldLabel>
        {reset}
      </div>
      {input}
      {below}
    </Field>
  )
}

/** A default value as a person reads it. */
function shown(v: unknown, f: SettingField): string {
  if (typeof v === "boolean") return v ? "✓" : "✗"
  if (Array.isArray(v)) return v.length === 0 ? "—" : v.join(", ")
  if (typeof v === "string" && f.options?.[v]) return f.options[v]
  return f.unit ? `${String(v)} ${f.unit}` : String(v)
}

function DefaultInput({
  id,
  kind,
  value,
  onChange,
  disabled,
  options,
  unit,
  invalid,
}: {
  id: string
  kind: SettingKind
  value: unknown
  onChange: (v: unknown) => void
  disabled: boolean
  options?: Record<string, string>
  unit?: string
  invalid: boolean
}) {
  switch (kind.type) {
    case "bool":
      return (
        <Switch
          id={id}
          checked={value === true}
          onCheckedChange={onChange}
          disabled={disabled}
        />
      )
    case "enum":
      return (
        <Select
          value={String(value)}
          onValueChange={onChange}
          disabled={disabled}
        >
          <SelectTrigger id={id} className="w-full sm:max-w-56">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectGroup>
              {kind.values.map((v) => (
                <SelectItem key={v} value={v}>
                  {options?.[v] ?? v}
                </SelectItem>
              ))}
            </SelectGroup>
          </SelectContent>
        </Select>
      )
    case "int":
      return (
        <div className="flex items-center gap-2">
          <Input
            id={id}
            inputMode="numeric"
            className="tabular-nums sm:max-w-40"
            aria-invalid={invalid}
            disabled={disabled}
            value={typeof value === "number" ? String(value) : String(value)}
            onChange={(e) => {
              const raw = e.target.value.trim()
              onChange(/^\d+$/.test(raw) ? Number(raw) : raw)
            }}
          />
          {unit && (
            <span className="text-sm text-muted-foreground">{unit}</span>
          )}
        </div>
      )
    case "utc_offset":
      return (
        <Input
          id={id}
          className={cn("font-mono sm:max-w-40")}
          aria-invalid={invalid}
          disabled={disabled}
          placeholder="+08:00"
          value={String(value)}
          onChange={(e) => onChange(e.target.value)}
        />
      )
    case "id_list":
      // Ids mean nothing without names: a page that shows an id list
      // must render it itself (see `SettingField.render`).
      return null
  }
}
