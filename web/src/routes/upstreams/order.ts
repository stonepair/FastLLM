/**
 * Failover order, which belongs to each group: an upstream's place
 * (priority, weight) is set per group, so the same upstream can lead one
 * group and back up another. An API key is always bound to groups, and
 * follows the order of the groups it may use (an upstream reached through
 * several at its best place among them; see `fastllm_core::routing`).
 */

import type { Upstream, Group, Membership } from "@/api/types"
import { isLive } from "./health"

/** An upstream's place in a group. */
export type Place = { priority: number; weight: number }

/** `c`'s place in group `group`, if it is in it. */
export function placeIn(c: Upstream, group: number): Membership | undefined {
  return c.groups.find((m) => m.id === group)
}

/** The upstreams in `group`, each with its place there. */
export function membersOf(
  upstreams: Upstream[],
  group: number
): { upstream: Upstream; place: Membership }[] {
  return upstreams.flatMap((c) => {
    const place = placeIn(c, group)
    return place ? [{ upstream: c, place }] : []
  })
}

/**
 * The rank of each priority in use in a group: 0 for the first level,
 * 1 for the first fallback, ... Only members that take traffic define
 * levels, so a disabled upstream at priority 99 does not push the real
 * first level down; a priority used only by disabled ones ranks after.
 */
export function levelRanks(
  members: { upstream: Upstream; place: Place }[]
): Map<number, number> {
  const live = [
    ...new Set(
      members.filter((m) => isLive(m.upstream)).map((m) => m.place.priority)
    ),
  ].sort((a, b) => b - a)
  const rest = [
    ...new Set(
      members.map((m) => m.place.priority).filter((p) => !live.includes(p))
    ),
  ].sort((a, b) => b - a)
  return new Map([...live, ...rest].map((p, i) => [p, i]))
}

/** For every group, the rank of each upstream in it, by group id then
 * upstream id. */
export function ranksByGroup(
  upstreams: Upstream[]
): Map<number, Map<number, number>> {
  const ids = new Set(upstreams.flatMap((c) => c.groups.map((g) => g.id)))
  const out = new Map<number, Map<number, number>>()
  for (const g of ids) {
    const members = membersOf(upstreams, g)
    const ranks = levelRanks(members)
    out.set(
      g,
      new Map(members.map((m) => [m.upstream.id, ranks.get(m.place.priority)!]))
    )
  }
  return out
}

/** `c`'s best rank among its groups (0 when it is at a first level anywhere), or
 * `null` when it is in no group. For filtering by level. */
export function bestRank(
  c: Upstream,
  ranks: Map<number, Map<number, number>>
): number | null {
  const rs = c.groups.map((g) => ranks.get(g.id)?.get(c.id) ?? Infinity)
  return rs.length ? Math.min(...rs) : null
}

/** `c`'s share of its level's traffic in `group`, among the live
 * members of that level (serving `model`, if given). */
export function shareIn(
  upstreams: Upstream[],
  c: Upstream,
  group: number,
  model?: string[]
): number | null {
  const mine = placeIn(c, group)
  if (!mine || !isLive(c)) return null
  const total = membersOf(upstreams, group)
    .filter(
      (m) =>
        isLive(m.upstream) &&
        m.place.priority === mine.priority &&
        (!model?.length ||
          m.upstream.models.some((x) => model.includes(x.model)))
    )
    .reduce((s, m) => s + m.place.weight, 0)
  return total > 0 ? mine.weight / total : null
}

/** Members in the order failover walks them: priority high to low, then
 * the bigger share first, then by name. */
export function failoverOrder<T extends { upstream: Upstream; place: Place }>(
  members: T[]
): T[] {
  return [...members].sort(
    (a, b) =>
      b.place.priority - a.place.priority ||
      b.place.weight - a.place.weight ||
      a.upstream.name.localeCompare(b.upstream.name)
  )
}

/** Where an upstream sits for a model whose own order has no place for it:
 * after every upstream that has one (`fastllm_core::routing::UNORDERED`). */
export const UNORDERED = Number.MIN_SAFE_INTEGER

/**
 * The order requests for `model` follow in `group`: the members serving
 * it, each at its place for the model. That is the model's own order
 * when it has one (members without a place there last, `unordered`),
 * else the group's. `own` says which.
 */
export function modelOrder(
  upstreams: Upstream[],
  group: Group,
  model: string
): {
  own: boolean
  members: { upstream: Upstream; place: Membership; unordered: boolean }[]
} {
  const serving = membersOf(upstreams, group.id).filter((m) =>
    m.upstream.models.some((x) => x.model === model)
  )
  const own = group.model_orders.find((o) => o.model === model)
  if (!own)
    return {
      own: false,
      members: serving.map((m) => ({ ...m, unordered: false })),
    }
  const at = new Map(own.upstreams.map((m) => [m.id, m]))
  return {
    own: true,
    members: serving.map((m) => {
      const place = at.get(m.upstream.id)
      return place
        ? { upstream: m.upstream, place, unordered: false }
        : {
            upstream: m.upstream,
            place: { id: group.id, priority: UNORDERED, weight: 2 },
            unordered: true,
          }
    }),
  }
}

/** Each member's share of its level's traffic, among the live members of
 * that level, by upstream id; `null` for one taking none. */
export function shares(
  members: { upstream: Upstream; place: Place }[]
): Map<number, number | null> {
  const total = new Map<number, number>()
  for (const m of members)
    if (isLive(m.upstream))
      total.set(
        m.place.priority,
        (total.get(m.place.priority) ?? 0) + m.place.weight
      )
  return new Map(
    members.map((m) => {
      const t = total.get(m.place.priority) ?? 0
      return [
        m.upstream.id,
        isLive(m.upstream) && t > 0 ? m.place.weight / t : null,
      ]
    })
  )
}

/** The models of `group` whose own order leaves out upstreams serving
 * them (they joined after it was set): each with those upstreams, which
 * take none of the model's traffic until someone orders them. */
export function unorderedIn(
  upstreams: Upstream[],
  group: Group
): { model: string; upstreams: Upstream[] }[] {
  return group.model_orders
    .map((o) => ({
      model: o.model,
      upstreams: modelOrder(upstreams, group, o.model)
        .members.filter((m) => m.unordered && isLive(m.upstream))
        .map((m) => m.upstream),
    }))
    .filter((x) => x.upstreams.length > 0)
}

/** Each upstream's rank in `group` for `model`: in that model's order
 * (its own, or the group's among the upstreams serving it), so only the
 * upstreams serving it form levels. By upstream id; upstreams not serving
 * it are absent. */
export function ranksForModel(
  upstreams: Upstream[],
  group: Group,
  model: string
): Map<number, number> {
  const members = modelOrder(upstreams, group, model).members
  const levels = levelRanks(members)
  return new Map(
    members.map((m) => [m.upstream.id, levels.get(m.place.priority) ?? 0])
  )
}
