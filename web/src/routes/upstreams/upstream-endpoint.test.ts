import { describe, expect, it } from "vitest"

import { PRESETS, presetOf } from "@/lib/presets"

import {
  upstreamEndpoint,
  upstreamEndpointDetails,
  upstreamEndpoints,
} from "./upstream-endpoint"

describe("upstream endpoint preview", () => {
  it.each(["vllm", "sglang"])(
    "lists %s APIs at the entered address",
    (vendor) => {
      const preset = PRESETS.find((item) => item.vendor === vendor)!
      const config = {
        baseUrl: "https://inference.example.com/proxy/v1",
        protocol: preset.protocol,
        provider: preset.provider,
        allowConversion: true,
      }
      const details = upstreamEndpointDetails(config, preset)
      expect(details.map(({ url }) => url.replace(config.baseUrl, ""))).toEqual(
        [
          "/chat/completions",
          "/responses",
          "/embeddings",
          "/rerank",
          "/messages",
        ]
      )
      expect(upstreamEndpointDetails(config)).toHaveLength(1)
    }
  )

  it("lists supported APIs without duplicating direct routes", () => {
    const preset = PRESETS.find((item) => item.vendor === "deepseek")!
    const details = upstreamEndpointDetails(
      { ...preset, allowConversion: true },
      preset
    )
    expect(details).toHaveLength(3)
    expect(details).toEqual(
      upstreamEndpoints({ ...preset, allowConversion: true })
    )
  })

  it("previews Moonshot's three native protocols only for official endpoints", () => {
    for (const root of ["https://api.moonshot.cn", "https://api.moonshot.ai"]) {
      for (const suffix of ["", "/v1", "/anthropic", "/anthropic/v1"]) {
        const config = {
          baseUrl: root + suffix,
          protocol: "openai_chat",
          provider: "generic",
          allowConversion: true,
        } as const
        expect(upstreamEndpoints(config)).toEqual([
          { protocol: "openai_chat", url: `${root}/v1/chat/completions` },
          { protocol: "openai_responses", url: `${root}/v1/responses` },
          { protocol: "anthropic", url: `${root}/anthropic/v1/messages` },
        ])
        expect(
          upstreamEndpoints({ ...config, allowConversion: false })
        ).toHaveLength(1)
      }
    }
    expect(
      upstreamEndpoints({
        baseUrl: "https://api.moonshot.cn.proxy.example",
        protocol: "openai_chat",
        provider: "generic",
        allowConversion: true,
      })
    ).toHaveLength(1)
  })
  it("lists Zhipu and MiniMax presets and keeps their official endpoint families", () => {
    expect(PRESETS.some((preset) => preset.vendor === "zhipu")).toBe(true)
    expect(PRESETS.some((preset) => preset.vendor === "minimax")).toBe(true)
    const coding = "https://open.bigmodel.cn/api/coding/paas/v4"
    const config = {
      baseUrl: coding,
      protocol: "openai_chat",
      provider: "generic",
      allowConversion: true,
    } as const
    expect(presetOf(config.protocol, coding, "generic")?.vendor).toBe("zhipu")
    expect(upstreamEndpoints(config)).toEqual([
      { protocol: "openai_chat", url: `${coding}/chat/completions` },
      {
        protocol: "openai_responses",
        url: "https://open.bigmodel.cn/api/v1/responses",
      },
      {
        protocol: "anthropic",
        url: "https://open.bigmodel.cn/api/anthropic/v1/messages",
      },
    ])
    expect(
      upstreamEndpoints({
        ...config,
        protocol: "openai_responses",
        baseUrl: "https://open.bigmodel.cn/api/v1",
      }).map(({ protocol }) => protocol)
    ).toEqual(["openai_responses", "anthropic"])
    expect(
      upstreamEndpoints({
        ...config,
        protocol: "anthropic",
        baseUrl: "https://api-us.minimax.io/anthropic",
      })
    ).toEqual([
      {
        protocol: "anthropic",
        url: "https://api-us.minimax.io/anthropic/v1/messages",
      },
      {
        protocol: "openai_chat",
        url: "https://api-us.minimax.io/v1/chat/completions",
      },
      {
        protocol: "openai_responses",
        url: "https://api-us.minimax.io/v1/responses",
      },
    ])
    expect(
      upstreamEndpoints({
        ...config,
        baseUrl: "https://api.minimax.cn.proxy.example/v1",
      })
    ).toHaveLength(1)
  })
  it("previews all three DeepSeek wire protocols on its official URLs", () => {
    const config = {
      baseUrl: "https://api.deepseek.com/",
      protocol: "openai_chat",
      provider: "deepseek",
      allowConversion: true,
    } as const
    const chat = {
      protocol: "openai_chat",
      url: "https://api.deepseek.com/v1/chat/completions",
    }
    const responses = {
      protocol: "openai_responses",
      url: "https://api.deepseek.com/v1/responses",
    }
    const messages = {
      protocol: "anthropic",
      url: "https://api.deepseek.com/anthropic/v1/messages",
    }
    expect(upstreamEndpoints(config)).toEqual([chat, responses, messages])
    expect(upstreamEndpoints({ ...config, allowConversion: false })).toEqual([
      chat,
    ])
    expect(
      upstreamEndpoints({ ...config, baseUrl: "https://proxy.example" })
    ).toHaveLength(1)
    expect(upstreamEndpoints({ ...config, provider: "generic" })).toEqual([
      chat,
    ])
    expect(
      upstreamEndpoints({
        ...config,
        baseUrl: "https://api.deepseek.com/anthropic/v1",
        protocol: "anthropic",
      })
    ).toEqual([messages, chat, responses])
  })
  it.each([
    ["openai_chat", "/v1/chat/completions"],
    ["openai_responses", "/v1/responses"],
    ["openai_embeddings", "/v1/embeddings"],
    ["rerank", "/v1/rerank"],
    ["anthropic", "/v1/messages"],
    ["gemini", "/v1beta/models/{model}:generateContent"],
  ] as const)("keeps the port and uses the %s path", (protocol, path) => {
    expect(
      upstreamEndpoint({
        baseUrl: " http://[::1]:9931/ ",
        protocol,
        provider: "generic",
      })
    ).toBe(`http://[::1]:9931${path}`)
  })

  it("keeps an explicitly versioned path", () => {
    expect(
      upstreamEndpoint({
        baseUrl: "https://example.com/api/v3beta1/",
        protocol: "openai_chat",
        provider: "generic",
      })
    ).toBe("https://example.com/api/v3beta1/chat/completions")
  })

  it("uses the provider-specific paths for Azure and Bedrock", () => {
    expect(
      upstreamEndpoint({
        baseUrl: "https://resource.openai.azure.com/openai/v1",
        provider: "azure",
        protocol: "anthropic",
      })
    ).toBe("https://resource.openai.azure.com/anthropic/v1/messages")
    expect(
      upstreamEndpoint({
        baseUrl: "https://bedrock-mantle.us-east-1.amazonaws.com",
        provider: "bedrock",
        protocol: "openai_responses",
      })
    ).toBe("https://bedrock-mantle.us-east-1.amazonaws.com/v1/responses")
  })

  it("resolves Vertex paths using the service account project or Express mode", () => {
    const baseUrl = "https://us-east5-aiplatform.googleapis.com"
    expect(
      upstreamEndpoint({
        baseUrl,
        provider: "vertex",
        protocol: "anthropic",
        model: "claude-example",
        vertexKey: '{"project_id":"example-project"}',
      })
    ).toBe(
      `${baseUrl}/v1/projects/example-project/locations/us-east5/publishers/anthropic/models/claude-example:rawPredict`
    )
    expect(
      upstreamEndpoint({
        baseUrl,
        provider: "vertex",
        protocol: "gemini",
        vertexKey: "example-key",
      })
    ).toBe(`${baseUrl}/v1/publishers/google/models/{model}:generateContent`)
  })

  it("waits until the base address is valid", () => {
    expect(
      upstreamEndpoint({
        baseUrl: "http://localhost:99999",
        provider: "generic",
        protocol: "openai_chat",
      })
    ).toBeUndefined()
  })
})
