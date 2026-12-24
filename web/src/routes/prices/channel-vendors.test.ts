import { createElement } from "react"
import { renderToStaticMarkup } from "react-dom/server"
import { expect, it, vi } from "vitest"

import { ChannelVendors } from "./channel-vendors"
import { PriceRow } from "./price-row"
import { UnpricedModelRow } from "./model-price-table"

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string) => key,
    i18n: { language: "en-US" },
  }),
}))

const dashscope = "https://dashscope.aliyuncs.com/compatible-mode"

function channelMarkup(model: string, baseUrl = dashscope) {
  return renderToStaticMarkup(
    createElement(ChannelVendors, {
      upstreams: [{ base_url: baseUrl, models: [{ model }] }],
      model,
    })
  )
}

it.each([
  ["kimi/kimi-k3", "Moonshot"],
  ["MiniMax/MiniMax-M4", "MiniMax"],
  ["deepseek-v4-pro", "DeepSeek"],
])("adds the %s model maker to the Qwen channel logo", (model, maker) => {
  const markup = channelMarkup(model)
  expect(markup).toContain("通义千问")
  expect(markup).toContain(`title="${maker}"`)
  expect(markup).toContain("absolute -right-0.5 -bottom-0.5")
})

it.each(["qwen4-max", "gui-plus", "unknown-model"])(
  "keeps just the channel logo for %s",
  (model) => {
    expect(channelMarkup(model)).not.toContain("title=")
  }
)

it("does not repeat the maker when the channel has the same brand", () => {
  expect(
    channelMarkup("deepseek-v4-pro", "https://api.deepseek.com")
  ).not.toContain('title="DeepSeek"')
})

it("uses the model sent to each upstream and deduplicates matching badges", () => {
  const model = "team-chat"
  const kimi = {
    base_url: dashscope,
    models: [{ model, upstream_model: "kimi/kimi-k3" }],
  }
  const markup = renderToStaticMarkup(
    createElement(ChannelVendors, {
      model,
      upstreams: [
        kimi,
        kimi,
        {
          base_url: dashscope,
          models: [{ model, upstream_model: "MiniMax/MiniMax-M4" }],
        },
        {
          base_url: "https://api.deepseek.com",
          models: [{ model, upstream_model: "deepseek-v4-pro" }],
        },
      ],
    })
  )

  expect(markup.match(/title="Moonshot"/g)).toHaveLength(1)
  expect(markup).toContain('title="MiniMax"')
  expect(markup).not.toContain('title="DeepSeek"')
})

it("keeps the channel badge out of the model column for priced and unpriced rows", () => {
  const model = "kimi/kimi-k3"
  const vendorCell = createElement(ChannelVendors, {
    model,
    upstreams: [{ base_url: dashscope, models: [{ model }] }],
  })
  for (const row of [
    createElement(PriceRow, {
      price: { model, input: 5_000_000, output: 20_000_000 },
      canWrite: false,
      onEdit: vi.fn(),
      onDelete: vi.fn(),
      vendorCell,
    }),
    createElement(UnpricedModelRow, { model, vendorCell }),
  ]) {
    const [channel, name] =
      renderToStaticMarkup(row).match(/<td\b[^>]*>.*?<\/td>/g)!
    expect(channel).toContain('title="Moonshot"')
    expect(name).toContain(model)
    expect(name).toContain("whitespace-nowrap")
    expect(name).not.toMatch(/<img|<svg|Moonshot/)
  }
})
