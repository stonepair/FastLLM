import { useState } from "react"
import { ArrowRight, X } from "lucide-react"
import { useTranslation } from "react-i18next"

import type { UpstreamModel } from "@/api/types"
import { Badge } from "@/components/ui/badge"
import { Input } from "@/components/ui/input"
import { VendorIcon } from "@/components/vendor-icon"
import { vendorOfModel } from "@/lib/vendors"

/** `alias=upstream` or a plain name, as typed. */
export function parseModel(text: string): UpstreamModel | null {
  const [model, upstream] = text.split("=").map((s) => s.trim())
  if (!model) return null
  return {
    model,
    upstream_model: upstream && upstream !== model ? upstream : null,
  }
}

/**
 * The models an upstream serves, as removable chips. Typing a name and
 * pressing Enter or comma adds it; pasting a list adds every entry.
 * `alias=upstream` maps the name clients request to the upstream's.
 */
export function ModelInput({
  id,
  value,
  onChange,
  invalid,
}: {
  id?: string
  value: UpstreamModel[]
  onChange: (models: UpstreamModel[]) => void
  invalid?: boolean
}) {
  const { t } = useTranslation()
  const [draft, setDraft] = useState("")

  function add(text: string) {
    const known = new Set(value.map((m) => m.model))
    const added: UpstreamModel[] = []
    for (const part of text.split(/[,\n]/)) {
      const m = parseModel(part)
      if (m && !known.has(m.model)) {
        known.add(m.model)
        added.push(m)
      }
    }
    if (added.length) onChange([...value, ...added])
  }

  return (
    <div className="flex flex-col gap-2">
      <Input
        id={id}
        value={draft}
        placeholder={t("upstreams.form.modelsPlaceholder")}
        aria-invalid={invalid}
        className="font-mono"
        onChange={(e) => setDraft(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === ",") {
            e.preventDefault()
            add(draft)
            setDraft("")
          } else if (e.key === "Backspace" && !draft && value.length) {
            onChange(value.slice(0, -1))
          }
        }}
        onPaste={(e) => {
          const text = e.clipboardData.getData("text")
          if (/[,\n]/.test(text)) {
            e.preventDefault()
            add(text)
          }
        }}
        onBlur={() => {
          if (draft.trim()) {
            add(draft)
            setDraft("")
          }
        }}
      />
      {value.length > 0 && (
        <ul className="flex flex-wrap gap-1.5">
          {value.map((m) => (
            <li key={m.model}>
              <Badge variant="secondary" className="gap-1 pr-1 font-mono">
                <VendorIcon
                  name={m.model}
                  vendor={vendorOfModel(m.model)}
                  size="xs"
                />
                {m.model}
                {m.upstream_model && (
                  <>
                    <ArrowRight className="text-muted-foreground" />
                    <span className="text-muted-foreground">
                      {m.upstream_model}
                    </span>
                  </>
                )}
                <button
                  type="button"
                  className="rounded-sm p-0.5 text-muted-foreground hover:bg-background hover:text-foreground"
                  aria-label={`${t("upstreams.form.remove")} ${m.model}`}
                  onClick={() =>
                    onChange(value.filter((x) => x.model !== m.model))
                  }
                >
                  <X className="size-3" />
                </button>
              </Badge>
            </li>
          ))}
        </ul>
      )}
    </div>
  )
}
