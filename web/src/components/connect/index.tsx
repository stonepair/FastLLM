/**
 * The "Connect" button and sheet, and a lazy wrapper for the examples
 * themselves: they bring the syntax highlighter, which only pages that
 * show them should load.
 */

import { lazy, Suspense } from "react"
import { Plug } from "lucide-react"
import { useTranslation } from "react-i18next"

import { Button } from "@/components/ui/button"
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
  SheetTrigger,
} from "@/components/ui/sheet"
import { Skeleton } from "@/components/ui/skeleton"

const loadExamples = () => import("./connect-examples")
const Examples = lazy(loadExamples)

/** Start loading the example UI while the dialog fetches its data. */
export function preloadConnectExamples() {
  void loadExamples().catch(() => {})
}

/** The examples, loaded on first render. */
export function ConnectExamples(props: React.ComponentProps<typeof Examples>) {
  return (
    <Suspense fallback={<Skeleton className="h-64 w-full" />}>
      <Examples {...props} />
    </Suspense>
  )
}

/** The overview opens generic examples in a side sheet. */
export function ConnectSheet({ model }: { model?: string }) {
  const { t } = useTranslation()
  return (
    <Sheet>
      <SheetTrigger asChild>
        <Button variant="outline">
          <Plug data-icon="inline-start" />
          {t("connect.title")}
        </Button>
      </SheetTrigger>
      <SheetContent className="data-[side=right]:sm:max-w-2xl">
        <SheetHeader>
          <SheetTitle>{t("connect.title")}</SheetTitle>
          <SheetDescription>{t("connect.description")}</SheetDescription>
        </SheetHeader>
        <div className="min-h-0 flex-1 [scrollbar-width:thin] overflow-y-auto px-5 pb-6">
          <ConnectExamples model={model} />
        </div>
      </SheetContent>
    </Sheet>
  )
}
