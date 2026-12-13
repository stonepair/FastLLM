/**
 * The "Connect" button and sheet, and a lazy wrapper for the examples
 * themselves: they bring the syntax highlighter, which only pages that
 * show them should load.
 */

import { lazy, Suspense, useState } from "react"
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

const Examples = lazy(() => import("./connect-examples"))

/** The examples, loaded on first render. */
export function ConnectExamples(props: { model?: string; secret?: string }) {
  return (
    <Suspense fallback={<Skeleton className="h-64 w-full" />}>
      <Examples {...props} />
    </Suspense>
  )
}

/** A "Connect" button opening the examples in a side sheet. `secret`,
 * when given, is fetched only once the sheet opens. */
export function ConnectSheet({
  model,
  secret,
}: {
  model?: string
  /** Gets the key to fill in, e.g. an API key's; called on open. `null`:
   * the key is not kept, and the line says where to get one. */
  secret?: () => Promise<string | null>
}) {
  const { t } = useTranslation()
  const [key, setKey] = useState<string | null>()
  return (
    <Sheet
      onOpenChange={(open) => {
        if (open && secret && key === undefined)
          void secret()
            .then(setKey)
            .catch(() => {})
      }}
    >
      <SheetTrigger asChild>
        <Button variant="outline">
          <Plug data-icon="inline-start" />
          {t("connect.title")}
        </Button>
      </SheetTrigger>
      <SheetContent className="data-[side=right]:sm:max-w-2xl">
        <SheetHeader>
          <SheetTitle>{t("connect.title")}</SheetTitle>
          <SheetDescription>
            {secret && key ? t("connect.apiKeyHint") : t("connect.description")}
          </SheetDescription>
        </SheetHeader>
        <div className="min-h-0 flex-1 [scrollbar-width:thin] overflow-y-auto px-5 pb-6">
          <ConnectExamples model={model} secret={key ?? undefined} />
        </div>
      </SheetContent>
    </Sheet>
  )
}
