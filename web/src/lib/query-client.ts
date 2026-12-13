import { MutationCache, QueryCache, QueryClient } from "@tanstack/react-query"

import { ApiError } from "@/api/client"

/**
 * A query or mutation that finds the session gone (401 after the client
 * already tried to refresh it) sends the user to the login page, back to
 * the current page afterwards. Set by main.tsx once the router exists.
 */
let onUnauthorized: (() => void) | null = null

export function setOnUnauthorized(handler: () => void) {
  onUnauthorized = handler
}

function handle(error: unknown) {
  if (error instanceof ApiError && error.needsLogin) onUnauthorized?.()
}

export const queryClient = new QueryClient({
  queryCache: new QueryCache({ onError: handle }),
  mutationCache: new MutationCache({ onError: handle }),
  defaultOptions: {
    queries: {
      staleTime: 10_000,
      // 4xx answers will not change on retry.
      retry: (count, error) =>
        !(error instanceof ApiError && error.status < 500) && count < 2,
    },
  },
})
