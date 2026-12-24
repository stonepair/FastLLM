import { createElement } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { expect, it, vi } from "vitest"

import { QuoteRates } from "./supplier-quotes"
import type { QuoteColumn, QuoteRate } from "./supplier-rate-display"

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, options?: { defaultValue?: string }) =>
      options?.defaultValue ?? key,
    i18n: { language: "zh-CN" },
  }),
}))

function rate(
  kind: string,
  amount: string,
  conditions: QuoteRate["conditions"] = {}
): QuoteRate {
  return { kind, amount, conditions, currency: "CNY", unit: "MTok" }
}

function renderRates(column: QuoteColumn, rates: QuoteRate[]) {
  return renderToStaticMarkup(
    createElement(QuoteRates, { column, rates, scope: "" })
  )
}

it("shows the five-minute cache write price as a dashed details button", () => {
  const markup = renderRates("cacheWrite", [
    rate("cacheWrite1h", "26"),
    rate("cacheWrite5m", "13"),
  ])

  expect(markup).toContain("<button")
  expect(markup).toMatch(/decoration-dashed[^>]*>[¥￥]13<\/span>/)
  expect(markup).not.toMatch(/[¥￥]26|<svg/)
})

it("keeps thinking and implicit cache conditions inside the closed details", () => {
  const output = renderRates("output", [
    rate("output", "8", { mode: "Thinking" }),
  ])
  const cache = renderRates("cacheRead", [
    rate("cacheRead", "2", { modality: "Implicit cache" }),
  ])

  expect(output).toMatch(/decoration-dashed[^>]*>[¥￥]8<\/span>/)
  expect(cache).toMatch(/decoration-dashed[^>]*>[¥￥]2<\/span>/)
  expect(output + cache).not.toMatch(/Thinking|Implicit cache|<svg/)
})

it("shows the first published price when distinct prices have no standard rate", () => {
  const markup = renderRates("output", [
    rate("output", "8", { mode: "Thinking" }),
    rate("output", "2", { mode: "Non-thinking" }),
  ])

  expect(markup).toMatch(/decoration-dashed[^>]*>[¥￥]8<\/span>/)
  expect(markup).not.toMatch(/[¥￥]2|<svg/)
})

it("shows a numeric price when the other quote is only a note", () => {
  const markup = renderRates("cacheRead", [
    { kind: "cacheRead", text: "No separate price published", conditions: {} },
    rate("cacheRead", "0.16", { modality: "Implicit cache" }),
  ])

  expect(markup).toMatch(/decoration-dashed[^>]*>[¥￥]0\.16<\/span>/)
  expect(markup).not.toContain("Implicit cache")
})

it("shows an unconditional price as plain text", () => {
  const markup = renderRates("input", [rate("input", "5")])

  expect(markup).toMatch(/[¥￥]5<\/span>/)
  expect(markup).not.toMatch(/<button|decoration-dashed/)
})

it("labels quota-only access as a free trial", () => {
  const markup = renderRates("input", [
    {
      kind: "input",
      text: "Free trial only",
      conditions: { Feature: "100,000 Token" },
    },
  ])

  expect(markup).toContain("prices.supplierQuotes.freeTrialOnly")
  expect(markup).not.toContain("prices.supplierQuotes.freeRate")
})
