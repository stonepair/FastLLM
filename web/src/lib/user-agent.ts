/**
 * A readable name for a browser's User-Agent, for the list of signed-in
 * devices: "Chrome on macOS". Only the common browsers and systems are
 * named; anything else shows as unknown rather than as a raw string.
 */
export function describeBrowser(ua: string | null): {
  name: string | null
  mobile: boolean
} {
  if (!ua) return { name: null, mobile: false }
  const browser = BROWSERS.find(([re]) => re.test(ua))?.[1]
  const os = SYSTEMS.find(([re]) => re.test(ua))?.[1]
  const mobile = /Mobi|Android|iPhone|iPad/.test(ua)
  if (!browser && !os) return { name: null, mobile }
  return {
    name: browser && os ? `${browser} · ${os}` : (browser ?? os ?? null),
    mobile,
  }
}

// Order matters: Edge and Opera say "Chrome" too, Chrome says "Safari".
const BROWSERS: [RegExp, string][] = [
  [/Edg\//, "Edge"],
  [/OPR\/|Opera/, "Opera"],
  [/Firefox\/|FxiOS/, "Firefox"],
  [/Chrome\/|CriOS/, "Chrome"],
  [/Safari\//, "Safari"],
  [/^curl\//, "curl"],
]

const SYSTEMS: [RegExp, string][] = [
  [/iPhone|iPad|iPod/, "iOS"],
  [/Android/, "Android"],
  [/Mac OS X|Macintosh/, "macOS"],
  [/Windows/, "Windows"],
  [/CrOS/, "ChromeOS"],
  [/Linux/, "Linux"],
]
