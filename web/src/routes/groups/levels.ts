/**
 * An order edited as levels rather than numbers: the upstreams tried
 * first, then the fallbacks, each level splitting its traffic by weight.
 * Priorities are what the server stores (higher first, equal ones share
 * a level); here they are worked out from the levels on save, so nobody
 * types one. A member's weight stays as it is.
 *
 * No React here, so it can be tested.
 */

import type { Typed } from "./model-order"

/** The members in levels, first level first, each in the order given.
 * A member whose priority does not parse goes in the last level. */
export function toLevels(members: Typed[]): Typed[][] {
  const at = (m: Typed) =>
    /^-?\d+$/.test(m.priority.trim()) ? Number(m.priority) : -Infinity
  const priorities = [...new Set(members.map(at))].sort((a, b) => b - a)
  return priorities.map((p) => members.filter((m) => at(m) === p))
}

/** The members with priorities from `levels`: the first level highest.
 * The numbers keep their gaps where levels are unchanged (the first
 * level keeps its priority when it can), so saving an untouched order
 * changes nothing. */
export function fromLevels(levels: Typed[][]): Typed[] {
  const kept = levels.filter((l) => l.length > 0)
  const out: Typed[] = []
  let next = Infinity
  for (const level of kept) {
    // The level's priority as it was, if every member shares one and it
    // still fits below the level above; else one below that.
    const own = [...new Set(level.map((m) => m.priority.trim()))]
    const was =
      own.length === 1 && /^-?\d+$/.test(own[0]) ? Number(own[0]) : null
    const p =
      was !== null && was < next ? was : next === Infinity ? 0 : next - 1
    for (const m of level) out.push({ ...m, priority: String(p) })
    next = p
  }
  return out
}

/** `levels` with member `id` moved to the level `by` away (-1 up, +1
 * down), or to a new level of its own past either end. */
export function moveLevel(
  levels: Typed[][],
  id: number,
  by: -1 | 1
): Typed[][] {
  const from = levels.findIndex((l) => l.some((m) => m.id === id))
  if (from === -1) return levels
  const member = levels[from].find((m) => m.id === id)!
  const rest = levels.map((l) => l.filter((m) => m.id !== id))
  const to = from + by
  if (to < 0) return [[member], ...rest].filter((l) => l.length > 0)
  if (to >= levels.length)
    return [...rest, [member]].filter((l) => l.length > 0)
  rest[to] = [...rest[to], member]
  return rest.filter((l) => l.length > 0)
}

/** `levels` with member `id` alone in a new level just below its own. */
export function splitBelow(levels: Typed[][], id: number): Typed[][] {
  const from = levels.findIndex((l) => l.some((m) => m.id === id))
  if (from === -1 || levels[from].length < 2) return levels
  const member = levels[from].find((m) => m.id === id)!
  const out = levels.map((l) => l.filter((m) => m.id !== id))
  out.splice(from + 1, 0, [member])
  return out
}

/** Each member's share of its level, by weight; `null` for a level whose
 * weights are all zero. */
export function levelShares(level: Typed[]): Map<number, number | null> {
  const w = (m: Typed) => (/^\d+$/.test(m.weight.trim()) ? Number(m.weight) : 0)
  const total = level.reduce((s, m) => s + w(m), 0)
  return new Map(level.map((m) => [m.id, total > 0 ? w(m) / total : null]))
}

/** `order` with `member` added in a new level of its own after every
 * other, at its weight: placed, but last, so it takes traffic only once
 * someone moves it up. */
export function placeLast(order: Typed[], member: Typed): Typed[] {
  return fromLevels([...toLevels(order), [{ ...member }]])
}
