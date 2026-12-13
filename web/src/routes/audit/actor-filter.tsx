import { useTranslation } from "react-i18next"

import { auditActorsQuery } from "@/api/logs"
import { MemberAvatar } from "@/components/member-avatar"
import { SearchFilter } from "@/components/search-filter"

/** A person picked, by id, with the name to show while they are not in
 * the current page of matches. */
export type Actor = { id: number; username: string }

/**
 * The operator filter: searches the people in the audit log by name, on
 * the server, most active first, loading more as the list scrolls, so it
 * works however many people there are. Several can be picked.
 */
export function ActorFilter({
  since,
  until,
  value,
  onChange,
}: {
  since?: number
  until?: number
  value: Actor[]
  onChange: (next: Actor[]) => void
}) {
  const { t } = useTranslation()
  const known = new Map(value.map((a) => [String(a.id), a.username]))
  return (
    <SearchFilter
      title={t("audit.col.actor")}
      query={(name) => auditActorsQuery({ since, until, name })}
      toHit={(a) => ({ id: a.id, name: a.username })}
      selected={new Set(known.keys())}
      nameOf={(id) => known.get(id)}
      onChange={(ids, names) =>
        onChange(
          [...ids].map((id) => ({
            id: Number(id),
            username: names.get(id) ?? known.get(id) ?? `#${id}`,
          }))
        )
      }
      icon={(a) => <MemberAvatar id={a.id} name={a.name} className="size-5" />}
      text={{
        find: t("audit.findActor"),
        noMatch: t("audit.noActorMatch"),
        none: t("audit.noActors"),
      }}
    />
  )
}
