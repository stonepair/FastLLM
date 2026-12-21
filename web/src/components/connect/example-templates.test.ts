import { describe, expect, it } from "vitest"

import { preferredModel } from "@/api/api-key-models"
import {
  buildApiEnvironment,
  buildApiRequestExample,
} from "./api-example-templates"
import { buildCliExample } from "./cli-config-templates"

describe("connection examples", () => {
  const baseUrl = "http://gateway.test:8080"
  const secret = "test's-key"

  it("keeps a selected model only when the new protocol supports it", () => {
    expect(preferredModel(["one", "two"], "two")).toBe("two")
    expect(preferredModel(["three"], "two")).toBe("three")
    expect(preferredModel(undefined, "two")).toBeUndefined()
  })

  it("uses provider variables and safely quotes cURL values", () => {
    expect(buildApiEnvironment("chat", "curl", baseUrl, secret)).toBe(
      "export OPENAI_BASE_URL='http://gateway.test:8080/v1'\nexport OPENAI_API_KEY='test'\\''s-key'"
    )
    expect(buildApiEnvironment("anthropic", "curl", baseUrl, secret)).toContain(
      "ANTHROPIC_AUTH_TOKEN"
    )
    expect(
      buildApiEnvironment("anthropic", "python", baseUrl, secret)
    ).toContain("ANTHROPIC_API_KEY")
    expect(
      buildApiRequestExample("anthropic", "curl", "team's-model")
    ).toContain("team'\\''s-model")
  })

  it("applies the DeepSeek Claude Code preset only to the supported model family", () => {
    const bash = buildCliExample(
      "claude",
      "bash",
      baseUrl,
      "deepseek-flash",
      secret
    )
    expect(bash.terminal).toContain(
      "export ANTHROPIC_MODEL='deepseek-flash[1m]'"
    )
    expect(bash.terminal).toContain(
      "export CLAUDE_CODE_AUTO_COMPACT_WINDOW='786432'"
    )
    const powershell = buildCliExample(
      "claude",
      "powershell",
      baseUrl,
      "deepseek-flash",
      secret
    )
    expect(powershell.terminal).toContain(
      "$env:ANTHROPIC_AUTH_TOKEN = 'test''s-key'"
    )
    expect(powershell.terminal).toContain(
      "$env:ANTHROPIC_DEFAULT_HAIKU_MODEL = 'deepseek-flash'"
    )
    const other = buildCliExample(
      "claude",
      "bash",
      baseUrl,
      "claude-sonnet-4",
      secret
    )
    expect(other.terminal).toContain("claude --model 'claude-sonnet-4'")
    expect(other.terminal).not.toContain("CLAUDE_CODE_AUTO_COMPACT_WINDOW")
  })
})
