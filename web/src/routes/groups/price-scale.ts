/**
 * What a group's API keys pay per model: each price the gateway bills by,
 * times the group's multiplier. The multiplier scales the whole cost of a
 * request (`fastllm_core::pricing::cost`), so scaling every price by it
 * gives the same totals. No React here, so it can be tested.
 */

import type {
  ModelPrice,
  ModelPriceTier,
  ModelServiceTierPrice,
} from "@/api/types"

/** `micro` times `ppm` parts per million, rounded up like the bill. */
function times(micro: number, ppm: number): number {
  return Math.ceil((micro * ppm) / 1_000_000)
}

function opt(micro: number | null | undefined, ppm: number) {
  return micro === null || micro === undefined ? micro : times(micro, ppm)
}

type Tokens = Pick<
  ModelPrice,
  | "input"
  | "output"
  | "cache_read"
  | "cache_write"
  | "cache_write_long"
  | "input_audio"
  | "output_audio"
  | "cache_read_audio"
  | "input_image"
  | "output_image"
  | "cache_read_image"
  | "reasoning"
>

function tokens<T extends Tokens>(p: T, ppm: number): T {
  return {
    ...p,
    input: times(p.input, ppm),
    output: times(p.output, ppm),
    cache_read: opt(p.cache_read, ppm),
    cache_write: opt(p.cache_write, ppm),
    cache_write_long: opt(p.cache_write_long, ppm),
    input_audio: opt(p.input_audio, ppm),
    output_audio: opt(p.output_audio, ppm),
    cache_read_audio: opt(p.cache_read_audio, ppm),
    input_image: opt(p.input_image, ppm),
    output_image: opt(p.output_image, ppm),
    cache_read_image: opt(p.cache_read_image, ppm),
    reasoning: opt(p.reasoning, ppm),
  }
}

/** `p` as a group with multiplier `ppm` charges it. */
export function scaled(p: ModelPrice, ppm: number): ModelPrice {
  if (ppm === 1_000_000) return p
  return {
    ...tokens(p, ppm),
    per_request:
      p.per_request === undefined ? undefined : times(p.per_request, ppm),
    web_search: opt(p.web_search, ppm),
    cny_rates: p.cny_rates && scaled(p.cny_rates, ppm),
    off_peak: p.off_peak && {
      ...p.off_peak,
      input: times(p.off_peak.input, ppm),
      output: times(p.off_peak.output, ppm),
      cache_read: times(p.off_peak.cache_read, ppm),
    },
    tiers: p.tiers?.map((x: ModelPriceTier) => tokens(x, ppm)),
    service_tiers: p.service_tiers?.map((x: ModelServiceTierPrice) =>
      tokens(x, ppm)
    ),
  }
}

/**
 * The prices of the models a group's upstreams serve, as the group
 * charges them, and the models with none (a billed API key is refused
 * them). A model is billed by its client name; a price under it is the
 * one used.
 */
export function groupPrices(
  models: string[],
  prices: ModelPrice[],
  ppm: number
): { priced: ModelPrice[]; unpriced: string[] } {
  const by = new Map(prices.map((p) => [p.model, p]))
  const priced: ModelPrice[] = []
  const unpriced: string[] = []
  for (const m of models) {
    const p = by.get(m)
    if (p) priced.push(scaled(p, ppm))
    else unpriced.push(m)
  }
  return { priced, unpriced: unpriced.sort() }
}
