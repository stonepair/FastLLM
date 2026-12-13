import { useId } from "react"
import { Plus, X } from "lucide-react"
import { useTranslation } from "react-i18next"

import type { TagKey, TagView } from "@/api/types"
import { Badge } from "@/components/ui/badge"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"

/**
 * `key: value` tags, edited as rows. Keys and values already in use are
 * suggested, so one department is not written two ways.
 */
export function TagEditor({
  value,
  onChange,
  suggestions = [],
  disabled = false,
}: {
  value: TagView[]
  onChange: (tags: TagView[]) => void
  suggestions?: TagKey[]
  disabled?: boolean
}) {
  const { t } = useTranslation()
  const id = useId()
  const set = (i: number, patch: Partial<TagView>) =>
    onChange(value.map((tag, j) => (j === i ? { ...tag, ...patch } : tag)))
  const valuesOf = (key: string) =>
    suggestions.find((s) => s.key.toLowerCase() === key.trim().toLowerCase())
      ?.values ?? []

  return (
    <div className="flex flex-col gap-2">
      <datalist id={`${id}-keys`}>
        {suggestions.map((s) => (
          <option key={s.key} value={s.key} />
        ))}
      </datalist>
      {value.map((tag, i) => (
        <div key={i} className="flex items-center gap-2">
          <Input
            className="w-36"
            list={`${id}-keys`}
            placeholder={t("tags.key")}
            aria-label={t("tags.key")}
            value={tag.key}
            disabled={disabled}
            onChange={(e) => set(i, { key: e.target.value })}
          />
          <span className="text-muted-foreground">:</span>
          <datalist id={`${id}-values-${i}`}>
            {valuesOf(tag.key).map((v) => (
              <option key={v} value={v} />
            ))}
          </datalist>
          <Input
            className="min-w-0 flex-1"
            list={`${id}-values-${i}`}
            placeholder={t("tags.value")}
            aria-label={t("tags.value")}
            value={tag.value}
            disabled={disabled}
            onChange={(e) => set(i, { value: e.target.value })}
          />
          {!disabled && (
            <Button
              type="button"
              variant="ghost"
              size="icon-sm"
              aria-label={t("tags.remove")}
              onClick={() => onChange(value.filter((_, j) => j !== i))}
            >
              <X />
            </Button>
          )}
        </div>
      ))}
      {!disabled && (
        <Button
          type="button"
          variant="outline"
          size="sm"
          className="self-start"
          onClick={() => onChange([...value, { key: "", value: "" }])}
        >
          <Plus data-icon="inline-start" />
          {t("tags.add")}
        </Button>
      )}
    </div>
  )
}

/** Tags as small `key: value` badges. */
export function TagList({ tags }: { tags: TagView[] }) {
  if (tags.length === 0) return null
  return (
    <span className="flex flex-wrap gap-1">
      {tags.map((tag) => (
        <Badge key={tag.key} variant="outline" className="font-normal">
          <span className="text-muted-foreground">{tag.key}:</span>
          {tag.value}
        </Badge>
      ))}
    </span>
  )
}

/** Rows left blank are dropped before saving. */
export function filledTags(tags: TagView[]): TagView[] {
  return tags
    .map((tag) => ({ key: tag.key.trim(), value: tag.value.trim() }))
    .filter((tag) => tag.key !== "" || tag.value !== "")
}
