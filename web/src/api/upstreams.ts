/** Upstreams: `crates/server/src/admin/upstreams/`. */

import { queryOptions } from "@tanstack/react-query"

import { queryClient } from "@/lib/query-client"

import { api } from "./client"
import { changes, keys, modelPriceKeys } from "./keys"
import { pages } from "./logs"
import type {
  BatchUpstreamInput,
  AuditEntryView,
  Upstream,
  UpstreamInput,
  ApplyListing,
  ListModelsRequest,
  ModelTest,
  TestModelRequest,
  TestDraftModelRequest,
  ListedModel,
  TagKey,
  UsageReportView,
} from "./types"

type UpstreamCostRatio = { cost_ratio_ppm: number }

export const upstreamCostRatioQuery = (id: number) =>
  queryOptions({
    queryKey: ["upstream-cost-ratio", id],
    queryFn: ({ signal }) =>
      api<UpstreamCostRatio>(`/upstreams/${id}/cost-ratio`, { signal }),
    gcTime: 0,
  })

export const updateUpstreamCostRatio = (id: number, cost_ratio_ppm: number) =>
  changes(
    api<UpstreamCostRatio>(`/upstreams/${id}/cost-ratio`, {
      method: "PUT",
      body: { cost_ratio_ppm },
    }),
    keys.upstreams.all
  )

export const upstreamsQuery = queryOptions({
  queryKey: keys.upstreams.all,
  queryFn: ({ signal }) => api<Upstream[]>("/upstreams", { signal }),
  // Runtime state (cooldowns, requests in flight) changes on its own.
  refetchInterval: 10_000,
})

/** Upstream tag keys and values in use, for suggestions. */
export const upstreamTagsQuery = queryOptions({
  queryKey: keys.upstreams.tags,
  queryFn: ({ signal }) => api<TagKey[]>("/upstreams/tags", { signal }),
})

/** An upstream's audit history, newest first. */
export const upstreamHistoryQuery = (id: number) =>
  queryOptions({
    queryKey: keys.upstreams.history(id),
    queryFn: ({ signal }) =>
      api<AuditEntryView[]>(`/upstreams/${id}/history`, { signal }),
  })

/** The same, a page at a time from the audit log, for the history tab. */
export const upstreamHistoryPagesQuery = (id: number) =>
  pages<AuditEntryView>([...keys.upstreams.history(id), "pages"], "/audit", {
    type: "upstream",
    id,
  })

/** The requests an upstream served over the last `hours`. */
export const upstreamUsageQuery = (id: number, hours: number) =>
  queryOptions({
    queryKey: keys.upstreams.usage(id, hours),
    queryFn: ({ signal }) =>
      api<UsageReportView>(`/upstreams/${id}/usage`, {
        query: { hours },
        signal,
      }),
  })

// An upstream's groups are shown on both pages.

export const createUpstream = (body: UpstreamInput) =>
  changes(
    api<Upstream>("/upstreams", { method: "POST", body }),
    keys.upstreams.all,
    keys.groups.all
  )

/** One upstream per key, alike but for the key: `name`, `name-2`, ...
 * All or none. */
export const createUpstreams = (upstream: UpstreamInput, secrets: string[]) =>
  changes(
    api<Upstream[]>("/upstreams/batch", {
      method: "POST",
      body: { upstream, keys: secrets } satisfies BatchUpstreamInput,
    }),
    keys.upstreams.all,
    keys.groups.all
  )

export const updateUpstream = (id: number, body: UpstreamInput) =>
  changes(
    api<Upstream>(`/upstreams/${id}`, { method: "PUT", body }),
    keys.upstreams.all,
    keys.groups.all
  )

export const deleteUpstream = (id: number) =>
  changes(
    api<void>(`/upstreams/${id}`, { method: "DELETE" }),
    keys.upstreams.all,
    keys.groups.all
  )

/** Turns an upstream on or off; the list shows the answer at once. */
export async function setUpstreamEnabled(id: number, enabled: boolean) {
  const saved = await api<Upstream>(`/upstreams/${id}`, {
    method: "PATCH",
    body: { enabled },
  })
  queryClient.setQueryData<Upstream[]>(keys.upstreams.all, (list) =>
    list?.map((x) => (x.id === saved.id ? { ...x, ...saved } : x))
  )
  return saved
}

/** Tests one of an upstream's models with a real request, logged as a
 * test. It changes the upstream's cooldown and adds a request, so the
 * upstreams and logs are refreshed whatever the outcome. */
export async function testUpstream(
  id: number,
  body: TestModelRequest = { stream: false }
) {
  try {
    return await api<ModelTest>(`/upstreams/${id}/test`, {
      method: "POST",
      body,
    })
  } finally {
    void queryClient.invalidateQueries({ queryKey: keys.upstreams.all })
    void queryClient.invalidateQueries({ queryKey: ["logs"] })
  }
}

/** Tests the new-upstream form's settings without saving the upstream. */
export async function testDraftUpstream(body: TestDraftModelRequest) {
  try {
    return await api<ModelTest>("/upstreams/test", { method: "POST", body })
  } finally {
    void queryClient.invalidateQueries({ queryKey: ["logs"] })
  }
}

/** The models an upstream lists, for filling in an upstream's. */
export const listModels = (body: ListModelsRequest) =>
  api<ListedModel[]>("/upstreams/models", { method: "POST", body })

/** Puts an upstream the server answered with into the list. */
function saved(c: Upstream) {
  queryClient.setQueryData<Upstream[]>(keys.upstreams.all, (list) =>
    list?.map((x) => (x.id === c.id ? c : x))
  )
  void queryClient.invalidateQueries({ queryKey: keys.upstreams.history(c.id) })
  return c
}

/** Lists the upstream's models and records what changed; the
 * upstream's models stay as they are. */
export const checkListing = (id: number) =>
  api<Upstream>(`/upstreams/${id}/listing/check`, {
    method: "POST",
  }).then(saved)

/** Adds or ignores new upstream models, removes or keeps delisted ones. */
export const applyListing = (id: number, body: ApplyListing) =>
  api<Upstream>(`/upstreams/${id}/listing/apply`, {
    method: "POST",
    body,
  }).then(refreshModelPrices)

/** Removes one model from an upstream. */
export const deleteUpstreamModel = (id: number, model: string) =>
  api<Upstream>(`/upstreams/${id}/models/${encodeURIComponent(model)}`, {
    method: "DELETE",
  }).then(refreshModelPrices)

function refreshModelPrices(upstream: Upstream) {
  return changes(
    Promise.resolve(saved(upstream)),
    [...modelPriceKeys.upstream, upstream.id],
    modelPriceKeys.group
  )
}
