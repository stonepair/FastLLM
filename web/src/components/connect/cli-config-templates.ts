import type { ConversationProtocol } from "@/api/api-key-models"
import { quotePosixShell } from "./shell"

export const CLI_CLIENTS = ["claude", "codex", "geminiCli", "opencode"] as const
export const SHELLS = ["bash", "powershell"] as const

type CliClient = (typeof CLI_CLIENTS)[number]
type Shell = (typeof SHELLS)[number]

export const CLI_PROTOCOLS = {
  claude: "anthropic",
  codex: "openai_responses",
  geminiCli: "gemini",
  opencode: "openai_chat",
} as const satisfies Record<CliClient, ConversationProtocol>

// The long-context preset from DeepSeek's Claude Code guide is tied to
// these published model IDs; unrelated DeepSeek models use the normal setup.
const DEEPSEEK_CLAUDE_MODEL =
  /^(?:.*[/.])?deepseek-(?:flash|v4-(?:flash|pro))(?:-\d{4,8})?$/i

export function buildCliExample(
  client: CliClient,
  shell: Shell,
  baseUrl: string,
  model: string,
  secret: string
) {
  const quote = (value: string) =>
    shell === "bash"
      ? quotePosixShell(value)
      : "'" + value.replaceAll("'", "''") + "'"
  const env = (name: string, value: string) =>
    shell === "bash"
      ? `export ${name}=${quote(value)}`
      : `$env:${name} = ${quote(value)}`

  switch (client) {
    case "claude": {
      const useLongContextPreset = DEEPSEEK_CLAUDE_MODEL.test(model)
      return {
        terminal: [
          env("ANTHROPIC_BASE_URL", baseUrl),
          env("ANTHROPIC_AUTH_TOKEN", secret),
          ...(useLongContextPreset
            ? [
                env("ANTHROPIC_MODEL", `${model}[1m]`),
                env("ANTHROPIC_DEFAULT_OPUS_MODEL", `${model}[1m]`),
                env("ANTHROPIC_DEFAULT_SONNET_MODEL", `${model}[1m]`),
                env("ANTHROPIC_DEFAULT_HAIKU_MODEL", model),
                env("CLAUDE_CODE_SUBAGENT_MODEL", model),
                env("CLAUDE_CODE_EFFORT_LEVEL", "max"),
                env("CLAUDE_CODE_AUTO_COMPACT_WINDOW", "786432"),
                env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1"),
                env("CLAUDE_CODE_SKIP_FAST_MODE_ORG_CHECK", "1"),
                "claude",
              ]
            : [`claude --model ${quote(model)}`]),
        ].join("\n"),
      }
    }
    case "codex":
      return {
        file: {
          path: "~/.codex/config.toml",
          lang: "toml",
          content: `model_provider = "fastllm"
model = ${JSON.stringify(model)}

[model_providers.fastllm]
name = "FastLLM"
base_url = ${JSON.stringify(`${baseUrl}/v1`)}
env_key = "OPENAI_API_KEY"
wire_api = "responses"
supports_websockets = false`,
        },
        terminal: `${env("OPENAI_API_KEY", secret)}\ncodex`,
      }
    case "geminiCli":
      return {
        terminal: [
          env("GOOGLE_GEMINI_BASE_URL", baseUrl),
          env("GEMINI_API_KEY", secret),
          env("GOOGLE_GENAI_API_VERSION", "v1beta"),
          `gemini --model ${quote(model)}`,
        ].join("\n"),
      }
    case "opencode":
      return {
        file: {
          path: "opencode.json",
          lang: "json",
          content: JSON.stringify(
            {
              $schema: "https://opencode.ai/config.json",
              model: `fastllm/${model}`,
              providers: {
                fastllm: {
                  name: "FastLLM",
                  env: ["OPENAI_API_KEY"],
                  package: "@opencode/ai/providers/openai-compatible",
                  settings: { baseURL: `${baseUrl}/v1` },
                  models: { [model]: { name: model } },
                },
              },
            },
            null,
            2
          ),
        },
        terminal: `${env("OPENAI_API_KEY", secret)}\nopencode`,
      }
  }
}
