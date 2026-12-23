import claude from "@lobehub/icons-static-svg/icons/claudecode-color.svg?url"
import codex from "@lobehub/icons-static-svg/icons/codex-color.svg?url"
import opencode from "@lobehub/icons-static-svg/icons/opencode.svg?url"
import hermes from "@lobehub/icons-static-svg/icons/hermesagent.svg?url"
import openclaw from "@lobehub/icons-static-svg/icons/openclaw-color.svg?url"
import workbuddy from "@lobehub/icons-static-svg/icons/workbuddy-color.svg?url"
import codebuddy from "@lobehub/icons-static-svg/icons/codebuddy-color.svg?url"
import cursor from "@lobehub/icons-static-svg/icons/cursor.svg?url"
import cline from "@lobehub/icons-static-svg/icons/cline.svg?url"
import roocode from "@lobehub/icons-static-svg/icons/roocode.svg?url"
import windsurf from "@lobehub/icons-static-svg/icons/windsurf.svg?url"
import fastllm from "@/assets/brand/fastllm-mark.svg?url"
import geminiCli from "@/assets/vendors/gemini-cli.svg?url"

export const CLIENT_LOGOS = {
  claude,
  codex,
  geminiCli,
  opencode,
  hermes,
  openclaw,
  workbuddy,
  codebuddy,
  cursor,
  cline,
  roocode,
  windsurf,
}
const NAMES: Record<keyof typeof CLIENT_LOGOS, string> = {
  claude: "Claude Code",
  codex: "Codex",
  geminiCli: "Gemini CLI",
  opencode: "OpenCode",
  hermes: "Hermes Agent",
  openclaw: "OpenClaw",
  workbuddy: "WorkBuddy",
  codebuddy: "CodeBuddy",
  cursor: "Cursor",
  cline: "Cline",
  roocode: "Roo Code",
  windsurf: "Windsurf",
}
const MONO = new Set([
  "opencode",
  "hermes",
  "cursor",
  "cline",
  "roocode",
  "windsurf",
])

export function ClientAgent({
  agent,
  system,
}: {
  agent: string | null
  system: boolean
}) {
  if (system) {
    return (
      <span className="inline-flex items-center gap-1.5 text-sm whitespace-nowrap">
        <img src={fastllm} alt="" className="size-4 shrink-0 object-contain" />
        FastLLM
      </span>
    )
  }
  if (!agent) return <span className="text-muted-foreground">—</span>
  const [name, version] = agent.split("/", 2)
  if (!Object.hasOwn(CLIENT_LOGOS, name))
    return <span className="text-muted-foreground">—</span>
  const key = name as keyof typeof CLIENT_LOGOS
  return (
    <span
      className="inline-flex items-center gap-1.5 text-sm whitespace-nowrap"
      title={NAMES[key]}
    >
      <img
        src={CLIENT_LOGOS[key]}
        alt=""
        className={`size-4 ${MONO.has(key) ? "dark:invert" : ""}`}
      />
      <span>{NAMES[key]}</span>
      {version && (
        <span className="text-xs text-muted-foreground">{version}</span>
      )}
    </span>
  )
}
