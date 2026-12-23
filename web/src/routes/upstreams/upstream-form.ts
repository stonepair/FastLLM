/**
 * The upstream form's model: what it validates, the values it starts
 * from, and the input it sends. No React here, so it can be tested.
 */

import { z } from "zod"

import type { Upstream, Group, UpstreamInput } from "@/api/types"
import { filledTags } from "@/components/tag-editor"
import { DEFAULT_PRESET } from "@/lib/presets"
import { splitKeys } from "@/lib/split-keys"
import { WEIGHT } from "@/routes/groups/tiers"

/** The weight an upstream joins a group with: the standard tier. */
const STANDARD = WEIGHT.standard

/** An optional whole number typed as text; empty means "not set". */
const optionalInt = z
  .string()
  .trim()
  .regex(/^\d*$/, "upstreams.form.numberInvalid")

export const schema = z
  .object({
    name: z.string().trim().min(1, "upstreams.form.nameRequired"),
    protocol: z.enum([
      "openai_chat",
      "openai_responses",
      "openai_embeddings",
      "rerank",
      "anthropic",
      "gemini",
    ]),
    provider: z.enum([
      "generic",
      "deepseek",
      "fastllm",
      "azure",
      "bedrock",
      "vertex",
      "tokenspeed",
    ]),
    base_url: z
      .string()
      .trim()
      .regex(/^https?:\/\/\S+$/, "upstreams.form.urlInvalid"),
    // A new key, typed; empty keeps the upstream's current one. In a
    // batch, one per line, an upstream each.
    key: z.string(),
    // The upstream's key now, by its hint; `null` for a new upstream.
    current: z.string().nullable(),
    batch: z.boolean(),
    models: z
      .array(
        z.object({
          model: z.string(),
          upstream_model: z.string().nullable().optional(),
        })
      )
      .min(1, "upstreams.form.modelsRequired"),
    // Every group, whether the upstream is in it and its place there.
    groups: z.array(
      z.object({
        id: z.number(),
        on: z.boolean(),
        priority: z.string(),
        weight: z.string(),
      })
    ),
    enabled: z.boolean(),
    proxy: z.string(),
    max_concurrency: optionalInt,
    max_sessions: optionalInt,
    first_byte_timeout_secs: optionalInt,
    allow_conversion: z.boolean(),
    /** "" for the first model. */
    test_model: z.string(),
    remark: z.string(),
    tags: z.array(z.object({ key: z.string(), value: z.string() })),
  })
  .refine((v) => v.key.trim() !== "" || v.current !== null, {
    path: ["key"],
    message: "upstreams.form.keyRequired",
  })
  .refine((v) => v.batch || splitKeys(v.key).length <= 1, {
    path: ["key"],
    message: "upstreams.form.keyOne",
  })
  .refine(
    (v) =>
      v.groups.every(
        (g) =>
          !g.on ||
          (/^-?\d+$/.test(g.priority.trim()) && /^\d+$/.test(g.weight.trim()))
      ),
    { path: ["groups"], message: "upstreams.form.numberInvalid" }
  )

/** The upstream form's values. */
export type Values = z.infer<typeof schema>

/** The form's starting values: `c`'s, or a new upstream's. Every group
 * of `groups` has a row; one the upstream is not in starts at `firstLevel`
 * (its highest level), so joining it makes the upstream a peer of the
 * upstreams of its first level there. A new upstream starts in `startIn`. */
export function defaults(
  c?: Upstream,
  groups: Group[] = [],
  firstLevel: (group: number) => number = () => 0,
  /** A new upstream starts in this group. */
  startIn?: number
): Values {
  const preset = DEFAULT_PRESET
  return {
    name: c?.name ?? "",
    protocol: c?.protocol ?? preset.protocol,
    provider: c?.provider ?? preset.provider,
    base_url: c?.base_url ?? preset.baseUrl,
    key: "",
    current: c?.key?.hint ?? null,
    batch: false,
    models: c?.models ?? [],
    groups: groups.map((g) => {
      const m = c?.groups.find((x) => x.id === g.id)
      return {
        id: g.id,
        on: m !== undefined || (c === undefined && g.id === startIn),
        priority: String(m?.priority ?? firstLevel(g.id)),
        weight: String(m?.weight ?? STANDARD),
      }
    }),
    enabled: c?.enabled ?? true,
    proxy: c?.proxy ?? "",
    max_concurrency: c?.max_concurrency ? String(c.max_concurrency) : "",
    max_sessions: c?.max_sessions ? String(c.max_sessions) : "",
    first_byte_timeout_secs: c?.first_byte_timeout_secs
      ? String(c.first_byte_timeout_secs)
      : "",
    allow_conversion: c?.allow_conversion ?? true,
    test_model: c?.test_model ?? "",
    remark: c?.remark ?? "",
    tags: c?.tags ?? [],
  }
}

const num = (s: string) => (s.trim() === "" ? null : Number(s))

/** The keys a batch makes upstreams of, one each. */
export const batchKeys = (v: Values) => splitKeys(v.key)

/** What the API takes from the form. No key typed keeps the current
 * one; in a batch the keys are sent apart (see {@link batchKeys}). */
export function toInput(v: Values): UpstreamInput {
  return {
    name: v.name.trim(),
    protocol: v.protocol,
    provider: v.provider,
    base_url: v.base_url.trim(),
    proxy: v.proxy.trim() || null,
    enabled: v.enabled,
    remark: v.remark.trim() || null,
    models: v.models,
    key: v.batch ? null : (splitKeys(v.key)[0] ?? null),
    groups: v.groups
      .filter((g) => g.on)
      .map((g) => ({
        id: g.id,
        priority: Number(g.priority),
        weight: Number(g.weight),
      })),
    tags: filledTags(v.tags),
    max_concurrency: num(v.max_concurrency),
    max_sessions: num(v.max_sessions),
    first_byte_timeout_secs: num(v.first_byte_timeout_secs),
    allow_conversion: v.allow_conversion,
    // Dropped when it is no longer one of the models.
    test_model: v.models.some((m) => m.model === v.test_model)
      ? v.test_model
      : null,
  }
}

/** The upstream as the API takes it, unchanged: what a save of one part
 * of it starts from, the update being a whole `PUT`. The key is left
 * out, so the current one stays. */
export function inputOf(c: Upstream): UpstreamInput {
  return {
    name: c.name,
    protocol: c.protocol,
    provider: c.provider,
    base_url: c.base_url,
    proxy: c.proxy ?? null,
    enabled: c.enabled,
    remark: c.remark ?? null,
    models: c.models,
    key: null,
    groups: c.groups.map((g) => ({
      id: g.id,
      priority: g.priority,
      weight: g.weight,
    })),
    tags: c.tags,
    max_concurrency: c.max_concurrency ?? null,
    max_sessions: c.max_sessions ?? null,
    first_byte_timeout_secs: c.first_byte_timeout_secs ?? null,
    allow_conversion: c.allow_conversion,
    test_model: c.test_model ?? null,
  }
}
