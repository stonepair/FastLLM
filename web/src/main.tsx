import { StrictMode } from "react"
import { createRoot } from "react-dom/client"
import { QueryClientProvider } from "@tanstack/react-query"
import { RouterProvider } from "@tanstack/react-router"

import "./index.css"
import "@/i18n"
import { ThemeProvider } from "@/components/theme-provider"
import { Toaster } from "@/components/ui/sonner"
import { TooltipProvider } from "@/components/ui/tooltip"
import { queryClient, setOnUnauthorized } from "@/lib/query-client"
import { router } from "@/router"

setOnUnauthorized(() => {
  const here = router.state.location
  // An invitation is for people signed out too: its page offers both.
  if (here.pathname === "/login" || here.pathname.startsWith("/invite/")) return
  queryClient.clear()
  void router.navigate({
    to: "/login",
    search: here.href === "/" ? {} : { redirect: here.href },
    replace: true,
  })
})

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <ThemeProvider>
      <QueryClientProvider client={queryClient}>
        <TooltipProvider>
          <RouterProvider router={router} />
          <Toaster richColors position="top-center" />
        </TooltipProvider>
      </QueryClientProvider>
    </ThemeProvider>
  </StrictMode>
)
