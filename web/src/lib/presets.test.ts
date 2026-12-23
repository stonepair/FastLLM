import { describe, expect, it } from "vitest"

import { PRESETS, presetOf, supports, urlFor } from "./presets"

describe("MLX preset", () => {
  it("follows TensorRT-LLM and defaults to the local OpenAI Chat endpoint", () => {
    const tensorRtIndex = PRESETS.findIndex(
      (preset) => preset.vendor === "tensorrt-llm"
    )
    const mlx = PRESETS[tensorRtIndex + 1]

    expect(mlx).toMatchObject({
      vendor: "mlx",
      provider: "generic",
      selfHosted: true,
      protocol: "openai_chat",
      baseUrl: "http://localhost:8080",
    })
    expect(presetOf(mlx.protocol, mlx.baseUrl, mlx.provider)).toBeUndefined()
  })

  it("offers experimental Anthropic without enabling other protocols", () => {
    const mlx = PRESETS.find((preset) => preset.vendor === "mlx")!

    expect(urlFor(mlx, "anthropic")).toBe(mlx.baseUrl)
    expect(supports(mlx, "openai_responses")).toBe(false)
    expect(supports(mlx, "gemini")).toBe(false)
  })
})

describe("llama.cpp preset", () => {
  it("follows MLX and uses the same local address for its supported protocols", () => {
    const mlxIndex = PRESETS.findIndex((preset) => preset.vendor === "mlx")
    const llama = PRESETS[mlxIndex + 1]

    expect(llama).toMatchObject({
      vendor: "llama-cpp",
      provider: "generic",
      selfHosted: true,
      protocol: "openai_chat",
      baseUrl: "http://localhost:9931",
    })
    expect(urlFor(llama, "openai_responses")).toBe(llama.baseUrl)
    expect(urlFor(llama, "anthropic")).toBe(llama.baseUrl)
    expect(urlFor(llama, "openai_embeddings")).toBe(llama.baseUrl)
    expect(urlFor(llama, "rerank")).toBe(llama.baseUrl)
    expect(supports(llama, "gemini")).toBe(false)
  })
})

describe("TokenSpeed preset", () => {
  it("matches saved TokenSpeed channels by provider, including custom addresses", () => {
    const base = "https://inference.example.com"
    const preset = presetOf("anthropic", base, "tokenspeed")!

    expect(preset).toMatchObject({
      vendor: "tokenspeed",
      provider: "tokenspeed",
      selfHosted: true,
      protocol: "openai_chat",
      baseUrl: "http://localhost:8000",
    })
    expect(urlFor(preset, "openai_responses")).toBe(preset.baseUrl)
    expect(urlFor(preset, "anthropic")).toBe(preset.baseUrl)
    expect(presetOf("openai_chat", preset.baseUrl, "generic")).toBeUndefined()
  })
})
