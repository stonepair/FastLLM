import { createElement } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { expect, it } from "vitest"

import { TokenPrice } from "./token-price"

it.each([
  [6_250_000, "$6.25"],
  [10_000_000, "$10"],
  [500_000, "$0.50"],
  [12_500, "$0.0125"],
])("shows %i microdollars as %s per million tokens", (amount, expected) => {
  const markup = renderToStaticMarkup(
    createElement(TokenPrice, { amount, lang: "en-US" })
  )
  expect(markup).toContain(`<span>${expected}</span>`)
  expect(markup).toContain(" / MTok")
})

it("shows a CNY quote with its original amount and symbol", () => {
  const markup = renderToStaticMarkup(
    createElement(TokenPrice, {
      amount: 5_000_000,
      lang: "zh-CN",
      currency: "CNY",
    })
  )
  expect(markup).toMatch(/[¥￥]5<\/span>/)
})
