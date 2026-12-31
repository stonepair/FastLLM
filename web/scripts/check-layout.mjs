// Run against a production build. All API responses stay inside the browser.
import { execFile } from "node:child_process"
import { mkdtemp, readFile, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { promisify } from "node:util"
import { preview } from "vite"

function checkLayout() {
  const portal = location.pathname === "/portal"
  const membership = {
    account_id: 1,
    account_name: "Demo",
    role: "viewer",
    enabled: true,
    kind: "personal",
  }
  const api = {
    me: {
      platform_role: portal ? null : "viewer",
      member: { username: "user", id: 1 },
      has_members: true,
      accounts: portal ? [membership] : [],
      current: portal ? membership : null,
      orgs: [],
    },
    account: {
      id: 1,
      name: "Demo",
      groups: [],
      enabled: true,
      kind: "personal",
      period: null,
      billing: "prepaid",
      balance: 0,
      spent: 0,
      quota: null,
      me: {},
    },
    info: { version: "test", log_retention_days: 30 },
    upstreams: [
      {
        id: 1,
        base_url: "https://example.test",
        name: "Demo",
        sid: "up_demo",
        enabled: true,
        key: true,
        models: [{ model: "demo" }],
      },
    ],
    "api-keys": [
      {
        id: 1,
        enabled: true,
        groups: [1],
        name: "Test",
        hint: "demo",
        sid: "key_demo",
      },
    ],
    groups: [{ id: 1, upstreams: [{ id: 1 }], disabled_models: [] }],
    logs: [{}],
    daily: { today: "2026-01-30", days: [] },
  }
  let pending = 0
  const samples = new Map()
  let dailyReceived = false
  window.fetch = async (url) => {
    const path = new URL(url, location.href).pathname
    const resource = path.split("/").at(-1)
    if (path.includes("/usage/")) {
      pending++
      await new Promise((done) => setTimeout(done, 500))
      pending--
      if (resource === "daily") dailyReceived = true
    }
    return Response.json(
      path.includes("settings") ? { settings: [] } : (api[resource] ?? [])
    )
  }
  const sample = () => {
    const cards = [
      ...document.querySelectorAll(
        portal ? "[data-slot=card]" : ".rounded-summary"
      ),
    ]
    return cards.map((card) => {
      const { top, height } = card.getBoundingClientRect()
      return [
        Math.round(top),
        Math.round(height),
        getComputedStyle(card).backgroundColor,
      ]
    })
  }
  setInterval(() => {
    const phase = dailyReceived ? "buckets" : "loading"
    if (pending && !samples.has(phase) && sample().length)
      samples.set(phase, sample())
  }, 40)
  setTimeout(() => {
    samples.set("loaded", sample())
    if (!portal) {
      document.querySelector('button[aria-label*="30"]')?.click()
      setTimeout(
        () =>
          document.querySelector("[data-slot=popover-content] button")?.click(),
        80
      )
    }
  }, 1700)
  setTimeout(() => {
    if (pending) samples.set("filtering", sample())
  }, 2000)
  setTimeout(() => {
    const final = sample()
    const ok =
      !pending &&
      final.length === (portal ? 2 : 8) &&
      samples.size === (portal ? 2 : 4) &&
      [...samples.values()].every(
        (value) => JSON.stringify(value) === JSON.stringify(final)
      )
    document.body.dataset.layout = ok
      ? "pass"
      : encodeURIComponent(JSON.stringify([...samples, ["final", final]]))
  }, 3000)
}

const dist = resolve(process.argv[2] ?? "dist")
const html = (await readFile(join(dist, "index.html"), "utf8")).replace(
  "<head>",
  "<head><script>(" + checkLayout.toString() + ")()</script>"
)
const server = await preview({
  configFile: false,
  build: { outDir: dist },
  preview: { host: "127.0.0.1", port: 0 },
  plugins: [
    {
      name: "layout-fixtures",
      configurePreviewServer(server) {
        server.middlewares.use((req, res, next) => {
          if (req.url !== "/" && req.url !== "/portal") return next()
          res.setHeader("Content-Type", "text/html; charset=utf-8")
          res.end(html)
        })
      },
    },
  ],
})
try {
  for (const width of [1440, 390])
    for (const path of ["/", "/portal"]) {
      const profile = await mkdtemp(join(tmpdir(), "fastllm-layout-"))
      try {
        const { stdout } = await promisify(execFile)(
          process.env.CHROME_BIN ?? "google-chrome",
          [
            "--headless",
            "--disable-background-networking",
            "--user-data-dir=" + profile,
            "--window-size=" + width + ",1000",
            "--virtual-time-budget=3500",
            "--dump-dom",
            "http://127.0.0.1:" + server.httpServer.address().port + path,
          ],
          { timeout: 20000, maxBuffer: 4 * 1024 * 1024 }
        )
        const result = stdout.match(/data-layout="([^"]+)"/)?.[1]
        if (result !== "pass")
          throw new Error(
            path +
              " at " +
              width +
              "px: " +
              decodeURIComponent(result ?? "missing layout result")
          )
        console.log("Stable layout", path, width)
      } finally {
        await rm(profile, { recursive: true, force: true, maxRetries: 3 })
      }
    }
} finally {
  await server.close()
}
