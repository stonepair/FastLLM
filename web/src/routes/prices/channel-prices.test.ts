import { describe, expect, it } from "vitest"

import type { ModelPrice } from "@/api/types"
import { matchesChannelPrice } from "./channel-prices"

const model = "kimi-k2.7-code"
const official = {
  base_url: "https://api.moonshot.cn/v1",
  models: [{ model }],
}
const dashscope = {
  base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1",
  models: [{ model }],
}
const price: ModelPrice = {
  model,
  input: 950_000,
  output: 4_000_000,
  source: "builtin",
  price_setter: "moonshot",
}

describe("channel model quotes", () => {
  it("requires the quote and the channel to match on vendor", () => {
    expect(matchesChannelPrice(price, [official])).toBe(true)
    expect(matchesChannelPrice(price, [dashscope])).toBe(false)
    expect(matchesChannelPrice(price, [official, dashscope])).toBe(false)
    expect(
      matchesChannelPrice({ ...price, price_setter: "dashscope" }, [official])
    ).toBe(false)
    expect(
      matchesChannelPrice({ ...price, price_setter: "dashscope" }, [dashscope])
    ).toBe(true)
  })

  it("does not reuse a quote for an unknown host or a different upstream model", () => {
    expect(
      matchesChannelPrice(price, [
        { ...official, base_url: "https://api.moonshot.cn.proxy.example" },
      ])
    ).toBe(false)
    expect(
      matchesChannelPrice(price, [
        { ...official, models: [{ model, upstream_model: "kimi-k3" }] },
      ])
    ).toBe(false)
  })

  it("keeps explicit administrator prices for the requested model", () => {
    expect(
      matchesChannelPrice({ ...price, source: "override" }, [
        official,
        dashscope,
      ])
    ).toBe(true)
  })
})
