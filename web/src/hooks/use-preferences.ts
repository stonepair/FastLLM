/**
 * The signed-in person's language and theme, kept on their account so
 * they follow them to any browser (`/me/settings`).
 *
 * The browser keeps its own copy too (localStorage), which is what shows
 * before sign-in and while the account's settings load, so nothing
 * flickers. Once they load, an explicit choice on the account wins;
 * changing either here updates both.
 */

import { useEffect } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import { useTranslation } from "react-i18next"

import { settingValue, settingsQuery, updateSettings } from "@/api/settings"
import { useTheme } from "@/components/theme-provider"
import { type Language, LANG_KEY, toSupported } from "@/i18n"

/** The themes a person picks from; `system` follows the OS. */
export type Theme = "light" | "dark" | "system"

/** `auto` follows the browser's language. */
export type LanguagePref = Language | "auto"

const isTheme = (v: unknown): v is Theme =>
  v === "light" || v === "dark" || v === "system"

/**
 * Applies the account's language and theme once they load. Mount once,
 * inside the signed-in layout.
 *
 * Only an explicit choice is applied. An account that never chose
 * (language `auto`, theme `system`: the defaults) leaves the browser's
 * own choice alone, so nobody's existing preference is overridden by
 * a default they never picked.
 */
export function useApplyPreferences() {
  const { i18n } = useTranslation()
  const { theme, setTheme } = useTheme()
  const me = useQuery(settingsQuery("me"))
  const lang = settingValue<string>(me.data, "language", "auto")
  const wanted = settingValue<string>(me.data, "theme", "system")
  useEffect(() => {
    if (!me.data || lang === "auto") return
    const target = toSupported(lang)
    if (i18n.resolvedLanguage !== target) void i18n.changeLanguage(target)
  }, [me.data, lang, i18n])
  useEffect(() => {
    if (me.data && wanted !== "system" && isTheme(wanted) && wanted !== theme)
      setTheme(wanted)
  }, [me.data, wanted, theme, setTheme])
}

/** The account's language and theme, and setters that save them. */
export function usePreferences() {
  const { i18n } = useTranslation()
  const { theme, setTheme } = useTheme()
  const me = useQuery(settingsQuery("me"))
  const save = useMutation({
    mutationFn: (body: Record<string, unknown>) => updateSettings("me", body),
  })
  const language = settingValue<LanguagePref>(me.data, "language", "auto")
  return {
    language,
    theme,
    setLanguage(next: LanguagePref) {
      if (next === "auto") {
        // Forget the browser's stored pick, or detection keeps it.
        localStorage.removeItem(LANG_KEY)
        void i18n.changeLanguage(toSupported(navigator.language))
      } else void i18n.changeLanguage(next)
      // `auto` is the default: stored as "no choice".
      save.mutate({ language: next === "auto" ? null : next })
    },
    setTheme(next: Theme) {
      setTheme(next)
      save.mutate({ theme: next === "system" ? null : next })
    },
  }
}
