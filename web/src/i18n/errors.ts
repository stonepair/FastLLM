import type { TFunction } from "i18next"

import { ApiError } from "@/api/client"
import type zhCN from "./locales/zh-CN"

type ErrorCode = keyof (typeof zhCN)["errors"]

/**
 * What to show for an error: the translation of an admin API error code
 * that has a fixed meaning, or else the server's own message, which for
 * `bad_request` and `conflict` says what exactly was wrong.
 */
export function errorText(t: TFunction, error: Error): string {
  if (error instanceof ApiError && Object.hasOwn(codes, error.code)) {
    return t(`errors.${error.code as ErrorCode}`)
  }
  return error.message
}

/** `forbidden` is left out: its message says which role may not do what. */
const codes: Record<Exclude<ErrorCode, "forbidden">, true> & {
  forbidden?: never
} = {
  unauthorized: true,
  bad_credentials: true,
  invalid_redeem_code: true,
  top_up_package_changed: true,
  session_expired: true,
  rate_limited: true,
  internal: true,
  http_error: true,
}
