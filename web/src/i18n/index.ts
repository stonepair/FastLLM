/**
 * Internationalisation with i18next.
 *
 * Chinese (`zh-CN`) is the default and the fallback; English (`en-US`) is
 * the second language. The browser's language picks one on first visit,
 * and the choice is remembered in localStorage (`fastllm.lang`).
 *
 * Keys are typed: `t("auth.signIn")` is checked against the Chinese
 * strings, and every locale must have the same keys (see `Messages`).
 * Add a language by adding a file under `locales/` and an entry to
 * `LANGUAGES`.
 */

import i18n from "i18next"
import LanguageDetector from "i18next-browser-languagedetector"
import { initReactI18next } from "react-i18next"

import enUS from "./locales/en-US"
import zhCN from "./locales/zh-CN"

export const LANGUAGES = [
  { code: "zh-CN", label: "简体中文" },
  { code: "en-US", label: "English" },
] as const

export type Language = (typeof LANGUAGES)[number]["code"]

/** Where the browser remembers its language pick (localStorage). */
export const LANG_KEY = "fastllm.lang"

/**
 * The supported language nearest to a browser language: any `zh-*` is
 * Chinese, any `en-*` English, and anything else the default, Chinese.
 */
export function toSupported(lng: string): Language {
  const exact = LANGUAGES.find(
    (l) => l.code.toLowerCase() === lng.toLowerCase()
  )
  if (exact) return exact.code
  const base = lng.toLowerCase().split("-")[0]
  return (
    LANGUAGES.find((l) => l.code.toLowerCase().startsWith(`${base}-`))?.code ??
    "zh-CN"
  )
}

export const resources = {
  "zh-CN": { translation: zhCN },
  "en-US": { translation: enUS },
} as const

void i18n
  .use(LanguageDetector)
  .use(initReactI18next)
  .init({
    resources,
    fallbackLng: "zh-CN",
    supportedLngs: LANGUAGES.map((l) => l.code),
    load: "currentOnly",
    interpolation: {
      // React escapes output already.
      escapeValue: false,
    },
    detection: {
      order: ["localStorage", "navigator"],
      lookupLocalStorage: LANG_KEY,
      caches: ["localStorage"],
      convertDetectedLanguage: toSupported,
    },
  })

// Keep <html lang> in step, for screen readers and the browser's own UI.
i18n.on("languageChanged", (lng) => {
  document.documentElement.lang = lng
})

export default i18n
