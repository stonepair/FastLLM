import claude from "@lobehub/icons-static-svg/icons/claudecode-color.svg?url"
import cherryStudio from "@lobehub/icons-static-svg/icons/cherrystudio-color.svg?url"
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
import goose from "@lobehub/icons-static-svg/icons/goose.svg?url"
import kilocode from "@lobehub/icons-static-svg/icons/kilocode.svg?url"
import fastllm from "@/assets/brand/fastllm-mark.svg?url"
import geminiCli from "@/assets/vendors/gemini-cli.svg?url"
import type { ClientView } from "@/api/types"

/** Logos for the CLI clients the connect examples offer. */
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

type ClientLogo = { src: string; mono?: boolean }

/** Logos keyed by the client names the gateway's classifier reports. */
const LOGOS: Record<string, ClientLogo> = {
  "Claude Code": { src: claude },
  Codex: { src: codex },
  "Gemini CLI": { src: geminiCli },
  OpenCode: { src: opencode, mono: true },
  "Hermes Agent": { src: hermes, mono: true },
  OpenClaw: { src: openclaw },
  WorkBuddy: { src: workbuddy },
  CodeBuddy: { src: codebuddy },
  Cursor: { src: cursor, mono: true },
  Cline: { src: cline, mono: true },
  "Roo Code": { src: roocode, mono: true },
  Windsurf: { src: windsurf, mono: true },
  "Cherry Studio": { src: cherryStudio },
  Goose: { src: goose, mono: true },
  "Kilo Code": { src: kilocode, mono: true },
}

const KIND_LABELS: Record<string, string> = {
  client: "Client",
  sdk: "SDK",
  raw: "HTTP library",
  unknown: "Unknown",
  empty: "No User-Agent",
}

export function ClientAgent({
  client,
  system,
}: {
  client: ClientView | null
  system: boolean
}) {
  if (system) {
    return (
      <span className="inline-flex items-center gap-1.5 text-sm whitespace-nowrap">
        <img
          src={fastllm}
          alt=""
          className="size-4 shrink-0 object-contain dark:invert"
        />
        FastLLM
      </span>
    )
  }
  if (!client || client.kind === "empty")
    return <span className="text-muted-foreground">—</span>
  const logo = LOGOS[client.name]
  const detail = [
    client.name,
    client.version,
    client.entrypoint && `(${client.entrypoint})`,
    KIND_LABELS[client.kind] ?? client.kind,
  ]
    .filter(Boolean)
    .join(" ")
  // SDKs, HTTP libraries and unrecognized products are shown muted: only
  // interactive clients (the ones with logos) stand out in the log list.
  const muted = client.kind !== "client"
  return (
    <span
      className="inline-flex items-center gap-1.5 text-sm whitespace-nowrap"
      title={detail}
    >
      {logo && (
        <img
          src={logo.src}
          alt=""
          className={`size-4 shrink-0 object-contain ${logo.mono ? "dark:invert" : ""}`}
        />
      )}
      <span className={muted ? "text-muted-foreground" : undefined}>
        {client.name}
      </span>
      {client.version && (
        <span className="text-xs text-muted-foreground tabular-nums">
          {client.version}
        </span>
      )}
    </span>
  )
}
