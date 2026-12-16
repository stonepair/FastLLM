import { resolve } from "node:path"
import tailwindcss from "@tailwindcss/vite"
import react from "@vitejs/plugin-react"
import { defineConfig } from "vitest/config"

// The gateway to proxy API calls to during `pnpm dev`.
const gateway = process.env.FASTLLM_GATEWAY ?? "http://127.0.0.1:8080"

// https://vite.dev/config/
export default defineConfig({
  plugins: [react(), tailwindcss()],
  resolve: {
    alias: {
      "@": resolve(import.meta.dirname, "./src"),
    },
  },
  server: {
    proxy: {
      // Keep the browser-facing Host for the gateway's same-origin check.
      "/api": { target: gateway, changeOrigin: false },
      "/health": gateway,
    },
  },
  test: {
    // Tests sit beside the code they test, as `*.test.ts`.
    include: ["src/**/*.test.ts"],
    // A fixed zone, so local-time helpers give the same answer anywhere.
    env: { TZ: "UTC" },
  },
  build: {
    // Embedded into the binary by crates/server/build.rs.
    outDir: "dist",
    emptyOutDir: true,
  },
})
