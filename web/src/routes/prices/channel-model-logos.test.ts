import { describe, expect, it } from "vitest"

import {
  vendorById,
  vendorOf,
  vendorOfEndpoint,
  vendorOfModel,
} from "@/lib/vendors"
import { presetOf } from "@/lib/presets"

describe("Beijing DashScope model logos", () => {
  it.each([
    ["fun-asr-flash-2026-06-15", "alibaba"],
    ["gui-plus", "alibaba"],
    ["gui-plus-2026-02-26", "alibaba"],
    ["tongyi-intent-detect-v3", "qwen"],
    ["tongyi-xiaomi-analysis-flash", "alibaba"],
    ["tongyi-xiaomi-analysis-pro", "alibaba"],
    ["wan2.7-image", "wan"],
    ["wan2.7-image-pro", "wan"],
    ["z-image-turbo", "alibaba"],
    ["unisound/unisound-u2", "unisound"],
    ["Xing/Xing4.1-Preview", "xing"],
    ["vanchin/deepseek-v4.1-flash", "deepseek"],
  ])("uses a bundled logo for %s", (model, vendor) => {
    expect(vendorOfModel(model)).toMatchObject({ id: vendor })
    expect(vendorOfModel(model)?.logo).toBeTruthy()
  })

  it("uses the Qwen brand on Beijing DashScope channels", () => {
    const model = "qwen4-max"
    const baseUrl = "https://dashscope.aliyuncs.com/compatible-mode"
    expect(presetOf("openai_chat", baseUrl, "generic")?.vendor).toBe("qwen")
    expect(vendorOf("generic", baseUrl)).toBe(vendorOfModel(model))
    expect(vendorOfModel(model)?.id).toBe("qwen")
  })

  it("identifies Vanchin separately from the model maker", () => {
    expect(vendorOfEndpoint("https://wanqing.streamlakeapi.com/api")?.id).toBe(
      "vanchin"
    )
    expect(vendorById.get("vanchin")?.logo).toBeTruthy()
  })
})
