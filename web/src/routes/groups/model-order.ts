/**
 * A group's order for one model. The group's order (each member's
 * priority and weight) is the default for every model its upstreams
 * serve; a model may have its own instead, listing a place for each
 * upstream. In a model's own order, a member serving the model without a
 * place (it joined, or began serving the model, after the order was set)
 * goes after all the others until someone orders it: it never takes a
 * share of the model's traffic unnoticed. See `fastllm_core::routing`.
 *
 * No React here, so it can be tested.
 */

import type { Upstream, Group, Membership } from "@/api/types"

/** A member typed into the form: its place as text. */
export type Typed = { id: number; priority: string; weight: string }

/** A model's own order as typed, or `null` to follow the group's. */
export type ModelOrders = Record<string, Typed[] | null>

/** The models the group's upstreams serve: the newest releases first (a
 * model the catalog does not date after every dated one), then those
 * more of its upstreams serve, then by name. */
export function modelsOf(members: number[], upstreams: Upstream[]): string[] {
  const count = new Map<string, number>()
  const released = new Map<string, string>()
  const byId = new Map(upstreams.map((c) => [c.id, c]))
  for (const id of members) {
    const c = byId.get(id)
    for (const m of c?.models ?? []) {
      count.set(m.model, (count.get(m.model) ?? 0) + 1)
      const d = c?.released[m.model]
      if (d && d > (released.get(m.model) ?? "")) released.set(m.model, d)
    }
  }
  return [...count]
    .sort(
      ([a, x], [b, y]) =>
        (released.get(b) ?? "").localeCompare(released.get(a) ?? "") ||
        y - x ||
        a.localeCompare(b)
    )
    .map(([m]) => m)
}

/** The members (of `members`) serving `model`. */
export function servingIn(
  members: Typed[],
  upstreams: Upstream[],
  model: string
): Typed[] {
  const byId = new Map(upstreams.map((c) => [c.id, c]))
  return members.filter((m) =>
    byId.get(m.id)?.models.some((x) => x.model === model)
  )
}

/** The group's models with an order of their own, typed, as the form
 * starts. */
export function typedOrders(group?: Group): ModelOrders {
  return Object.fromEntries(
    (group?.model_orders ?? []).map((o) => [o.model, o.upstreams.map(typedOf)])
  )
}

function typedOf(m: Membership): Typed {
  return { id: m.id, priority: String(m.priority), weight: String(m.weight) }
}

/** A model's own order started from what it follows now: the group's
 * order, for the members serving it. */
export function startOrder(
  members: Typed[],
  upstreams: Upstream[],
  model: string
): Typed[] {
  return servingIn(members, upstreams, model).map((m) => ({ ...m }))
}

/** The members serving `model` that its own order has no place for:
 * they go last until ordered. */
export function unordered(
  order: Typed[],
  members: Typed[],
  upstreams: Upstream[],
  model: string
): Typed[] {
  const placed = new Set(order.map((m) => m.id))
  return servingIn(members, upstreams, model).filter((m) => !placed.has(m.id))
}

/** A model's own order as the API takes it: only members still in the
 * group and serving it. Empty means nothing left to order. */
export function orderInput(
  order: Typed[],
  members: Typed[],
  upstreams: Upstream[],
  model: string
): { id: number; priority: number; weight: number }[] {
  const serving = new Set(servingIn(members, upstreams, model).map((m) => m.id))
  return order
    .filter((m) => serving.has(m.id))
    .map((m) => ({
      id: m.id,
      priority: Number(m.priority),
      weight: Number(m.weight),
    }))
}

/** What changed in the model orders since the form opened, as the API
 * takes it: models given or changed an order, and models sent back to
 * the group's (`upstreams: null`). */
export function changedOrders(
  before: ModelOrders,
  now: ModelOrders,
  members: Typed[],
  upstreams: Upstream[]
): {
  model: string
  upstreams: { id: number; priority: number; weight: number }[] | null
}[] {
  const out = []
  for (const model of new Set([...Object.keys(before), ...Object.keys(now)])) {
    const was = before[model] ?? null
    const is = now[model] ?? null
    if (is === null) {
      if (was !== null) out.push({ model, upstreams: null })
      continue
    }
    const input = orderInput(is, members, upstreams, model)
    // Nothing left to order: the model follows the group's, which is
    // what it already does (the server drops a leaving upstream's places).
    if (input.length === 0) continue
    const same =
      was !== null &&
      JSON.stringify(orderInput(was, members, upstreams, model)) ===
        JSON.stringify(input)
    if (!same) out.push({ model, upstreams: input })
  }
  return out
}

/**
 * What to send to move one upstream of the group to `place`, from the
 * group's page: in the order the card shows. For a model with its own
 * order, that order changes (every serving upstream listed, the others
 * where they are; one not yet ordered takes the place too); otherwise
 * the group's order does, for every model following it.
 */
export function placeChange(
  group: Group,
  upstreams: Upstream[],
  model: string | null,
  upstream: number,
  place: { priority: number; weight: number }
):
  | { add_upstreams: { id: number; priority: number; weight: number }[] }
  | {
      model_orders: {
        model: string
        upstreams: { id: number; priority: number; weight: number }[]
      }[]
    } {
  const own = model ? group.model_orders.find((o) => o.model === model) : null
  if (!model || !own) {
    return { add_upstreams: [{ id: upstream, ...place }] }
  }
  const at = new Map(own.upstreams.map((m) => [m.id, m]))
  const byId = new Map(upstreams.map((c) => [c.id, c]))
  const serving = group.upstreams.filter((m) =>
    byId.get(m.id)?.models.some((x) => x.model === model)
  )
  return {
    model_orders: [
      {
        model,
        upstreams: serving.flatMap((m) => {
          if (m.id === upstream) return [{ id: m.id, ...place }]
          const p = at.get(m.id)
          // Not ordered yet: left out, so it stays unordered.
          return p ? [{ id: m.id, priority: p.priority, weight: p.weight }] : []
        }),
      },
    ],
  }
}
