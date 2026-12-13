import { describe, expect, it } from "vitest"

import { randomName } from "./random-name"

describe("randomName", () => {
  it("is the prefix and four letters or digits", () => {
    expect(randomName("openai")).toMatch(/^openai-[a-z0-9]{4}$/)
    expect(randomName("vllm")).toMatch(/^vllm-[a-z0-9]{4}$/)
  })

  it("skips names already taken", () => {
    const first = randomName("deepseek")
    for (let i = 0; i < 20; i++)
      expect(randomName("deepseek", new Set([first]))).not.toBe(first)
  })
})
