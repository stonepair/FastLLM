/**
 * An upstream's audit history, and the line under its name saying who
 * made it and when it last changed.
 */

import { useQuery } from "@tanstack/react-query"
import { useTranslation } from "react-i18next"

import {
  upstreamHistoryPagesQuery,
  upstreamHistoryQuery,
} from "@/api/upstreams"
import {
  type FieldLabels,
  PagedAuditHistory,
  stamp,
  who,
} from "@/components/audit-timeline"
import { relativeTime } from "@/lib/format"

/** "Created by Web console (Chrome · macOS), 2026-11-26 15:40": who made the upstream. */
export function CreatedLine({
  upstreamId,
  updatedAt,
}: {
  upstreamId: number
  /** Unix seconds. */
  updatedAt: number
}) {
  const { t, i18n } = useTranslation()
  const history = useQuery(upstreamHistoryQuery(upstreamId))
  const created = history.data?.findLast((e) => e.action === "upstream.create")
  if (!history.data) return null
  return (
    <p className="text-sm text-muted-foreground">
      {created
        ? t("upstreams.history.createdBy", {
            who: who(t, created),
            when: stamp(created.created_at),
          })
        : t("upstreams.history.createdUnknown")}
      {history.data[0] && history.data[0] !== created && (
        <>
          {" · "}
          {t("upstreams.history.updatedAt", {
            when: relativeTime(updatedAt * 1000, i18n.language),
          })}
        </>
      )}
    </p>
  )
}

/**
 * Every recorded change to an upstream, newest first: what was done, by
 * which tool, from where, when; an update opens to the fields it changed.
 */
export function UpstreamHistory({ upstreamId }: { upstreamId: number }) {
  return (
    <PagedAuditHistory
      query={upstreamHistoryPagesQuery(upstreamId)}
      fields={UPSTREAM_FIELDS}
      pageKey="history-upstream"
    />
  )
}

export const UPSTREAM_FIELDS: FieldLabels = {
  labels: {
    name: "upstreams.form.name",
    protocol: "upstreams.form.protocol",
    provider: "upstreams.form.provider",
    base_url: "upstreams.form.baseUrl",
    // Fields of upstreams from before their order moved to groups.
    priority: "upstreams.history.oldPriority",
    weight: "upstreams.history.oldWeight",
    proxy: "upstreams.form.proxy",
    enabled: "upstreams.form.enabled",
    remark: "upstreams.form.remark",
    models: "upstreams.form.models",
    key: "upstreams.form.key",
    keys: "upstreams.form.sectionKeys",
    groups: "upstreams.form.groups",
    max_concurrency: "upstreams.form.maxConcurrency",
    max_sessions: "upstreams.form.maxSessions",
    first_byte_timeout_secs: "upstreams.form.firstByteTimeout",
    allow_conversion: "upstreams.form.allowConversion",
  },
}
