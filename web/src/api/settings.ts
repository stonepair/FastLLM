/**
 * Settings of the platform, of the account this tab acts in, and of the
 * signed-in person. The three levels share
 * one shape (`Settings`): every setting with its value, default and
 * kind, and whether the caller may change them.
 */

import { queryOptions } from "@tanstack/react-query"

import { api } from "./client"
import { changes, keys, modelPriceKeys } from "./keys"
import type { SettingView, Settings } from "./types"

export type SettingsLevel = "platform" | "account" | "me"

const PATH: Record<SettingsLevel, string> = {
  platform: "/settings",
  account: "/portal/settings",
  me: "/me/settings",
}

export const settingsQuery = (level: SettingsLevel) =>
  queryOptions({
    queryKey: keys.settings(level),
    queryFn: ({ signal }) => api<Settings>(PATH[level], { signal }),
  })

/** The settings of another account one is in, by id: its defaults for a
 * new API key made there. */
export const accountInSettingsQuery = (account: number) =>
  queryOptions({
    queryKey: [...keys.settings("account"), account],
    queryFn: ({ signal }) => api<Settings>(PATH.account, { signal, account }),
  })

/** An account's settings as the platform sees them: read-only. */
export const accountSettingsQuery = (account: number) =>
  queryOptions({
    queryKey: keys.users.settings(account),
    queryFn: ({ signal }) =>
      api<Settings>(`/users/${account}/settings`, { signal }),
  })

/**
 * Changes some settings of `level`; `null` puts one back to its default.
 * The server checks every key before writing any. Platform settings
 * change what the console shows elsewhere (signup, retention, prices),
 * so those refresh too (the price catalog nests under prices).
 */
export const updateSettings = (
  level: SettingsLevel,
  body: Record<string, unknown>
) =>
  changes(
    api<Settings>(PATH[level], { method: "PATCH", body }),
    keys.settings(level),
    ...(level === "platform"
      ? [
          keys.info,
          keys.setup,
          keys.prices,
          modelPriceKeys.group,
          modelPriceKeys.upstream,
        ]
      : [])
  )

/** The value of `key` in `s`, or `fallback` while it loads. */
export function settingValue<T>(
  s: Settings | undefined,
  key: string,
  fallback: T
): T {
  const found = s?.settings.find((x: SettingView) => x.key === key)
  return found === undefined ? fallback : (found.value as T)
}
