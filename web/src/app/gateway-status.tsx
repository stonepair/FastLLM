/**
 * The gateway's live state: all well, upstreams cooling down or an upstream's
 * breaker open, or nothing serving. The sidebar marks Upstreams with a
 * dot while it is anything but well.
 */

import { useQuery } from "@tanstack/react-query"
import { type TFunction } from "i18next"
import { useTranslation } from "react-i18next"

import { gatewayStatusQuery } from "@/api/session"
import type { Info } from "@/api/types"

export type Tone = "ok" | "warn" | "down" | "none"

/** The status as a tone and a line of text. */
export function useGatewayStatus(
  enabled = true
): { tone: Tone; text: string } | null {
  const { t } = useTranslation()
  const info = useQuery({ ...gatewayStatusQuery, enabled })
  if (!info.data) return null
  return describe(info.data, t)
}

function describe(i: Info, t: TFunction): { tone: Tone; text: string } {
  if (i.configured === 0) {
    return { tone: "none", text: t("shell.status.none") }
  }
  if (i.upstreams === 0) return { tone: "down", text: t("shell.status.down") }
  if (i.tripped > 0)
    return {
      tone: "warn",
      text: t("shell.status.tripped", { count: i.tripped }),
    }
  if (i.cooling > 0)
    return {
      tone: "warn",
      text: t("shell.status.cooling", { count: i.cooling }),
    }
  return {
    tone: "ok",
    text: t("shell.status.okDetail", {
      serving: i.upstreams - i.tripped,
      total: i.upstreams,
    }),
  }
}
