/**
 * The audit log's filter panel: object type, action and source as
 * chips. Counts come from the server for the chosen time and
 * search (`/audit/facets`); each dimension is counted with the other
 * dimensions' choices applied, not its own, so a chip shows what picking
 * it would leave and ones that would leave nothing drop out.
 */

import { useMemo } from "react"
import { useTranslation } from "react-i18next"

import type { AuditFacet } from "@/api/types"
import { SOURCE_ICON, sourceOf } from "@/components/audit-timeline"
import type { FilterSection } from "@/components/filter-panel"
import { cn } from "@/lib/utils"
import {
  TONE,
  TYPES,
  TYPE_ICON,
  type ObjectType,
  actionStyle,
} from "./audit-fields"

export const DIMENSIONS = ["type", "action", "source"] as const
type Dimension = (typeof DIMENSIONS)[number]

/** The values chosen in each dimension; empty for all. */
export type Picked = Record<Dimension, string[]>
export const NONE: Picked = { type: [], action: [], source: [] }

/** Which value of `d` a facet row has. */
function valueOf(f: AuditFacet, d: Dimension): string {
  switch (d) {
    case "type":
      return f.object_type
    case "action":
      return f.action
    case "source":
      return sourceOf(f.source)
  }
}

/** Whether `f` passes every dimension's choice but `except`'s. */
function passes(f: AuditFacet, picked: Picked, except: Dimension): boolean {
  return DIMENSIONS.every(
    (d) =>
      d === except ||
      picked[d].length === 0 ||
      picked[d].includes(valueOf(f, d))
  )
}

const SOURCES = ["web", "cli", "api", "unknown"] as const

/** The panel's sections: type, action and source. The operator is its
 * own searchable dropdown (`ActorFilter`): there can be many people. */
export function useAuditSections(
  facets: AuditFacet[],
  picked: Picked,
  onPick: (next: Picked) => void
): FilterSection[] {
  const { t } = useTranslation()
  return useMemo(() => {
    const count = (d: Dimension) => {
      const n = new Map<string, number>()
      for (const f of facets)
        if (passes(f, picked, d)) {
          const v = valueOf(f, d)
          n.set(v, (n.get(v) ?? 0) + f.count)
        }
      return n
    }
    const types = count("type")
    const actions = count("action")
    const sources = count("source")
    const section = (
      d: Dimension,
      title: string,
      options: FilterSection["options"],
      fold?: boolean
    ): FilterSection => ({
      key: d,
      title,
      options,
      selected: new Set(picked[d]),
      onChange: (v) => onPick({ ...picked, [d]: [...v] }),
      fold,
    })
    const actionLabel = (a: string) =>
      t(`audit.action.${a.replace(".", "_") as "upstream_create"}`, {
        defaultValue: a,
      })

    // Types in the console's order, then any it does not know yet.
    const everyType = [
      ...TYPES.filter((x) => types.has(x) || picked.type.includes(x)),
      ...[...types.keys()].filter((x) => !TYPES.includes(x as ObjectType)),
    ]
    // Actions of the chosen types only (all when none is chosen), by type
    // in that order, so "create" sits with its object.
    const everyAction = [...new Set(facets.map((f) => f.action))]
      .filter(
        (a) =>
          picked.type.length === 0 ||
          picked.type.includes(a.slice(0, a.indexOf(".")))
      )
      .sort((a, b) => {
        const ta = a.slice(0, a.indexOf("."))
        const tb = b.slice(0, b.indexOf("."))
        const rank = (x: string) => {
          const i = TYPES.indexOf(x as ObjectType)
          return i === -1 ? TYPES.length : i
        }
        return rank(ta) - rank(tb) || a.localeCompare(b)
      })
    // People by name; "nobody signed in" (failed logins, scripts before
    // there were members) last.
    const sections = [
      section(
        "type",
        t("audit.objectType"),
        everyType.map((x) => {
          const Icon = TYPE_ICON[x as ObjectType]
          return {
            value: x,
            label: t(`audit.type.${x as ObjectType}`, { defaultValue: x }),
            icon: Icon && <Icon className="text-muted-foreground" />,
            count: types.get(x) ?? 0,
          }
        }),
        false
      ),
      section(
        "action",
        t("audit.actionTitle"),
        everyAction.map((a) => {
          const { tone, icon: Icon } = actionStyle(a)
          return {
            value: a,
            label: actionLabel(a),
            icon: (
              <span
                className={cn(
                  "flex size-4 items-center justify-center rounded-sm ring-1 ring-inset",
                  TONE[tone]
                )}
              >
                <Icon className="size-3" />
              </span>
            ),
            count: actions.get(a) ?? 0,
          }
        })
      ),
      section(
        "source",
        t("audit.source"),
        SOURCES.map((s) => {
          const Icon = SOURCE_ICON[s]
          return {
            value: s,
            label: t(`upstreams.history.source.${s}`),
            icon: <Icon className="text-muted-foreground" />,
            count: sources.get(s) ?? 0,
          }
        }),
        false
      ),
    ]
    return sections
  }, [facets, picked, onPick, t])
}
