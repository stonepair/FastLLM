import { AlertCircle } from "lucide-react"
import { useTranslation } from "react-i18next"

import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert"
import { Button } from "@/components/ui/button"
import { errorText } from "@/i18n/errors"

/** A failed query, with a way to try again. */
export function QueryError({
  error,
  retry,
}: {
  error: Error
  retry?: () => unknown
}) {
  const { t } = useTranslation()
  return (
    <Alert variant="destructive">
      <AlertCircle />
      <AlertTitle>{errorText(t, error)}</AlertTitle>
      {retry && (
        <AlertDescription>
          <Button variant="outline" size="sm" onClick={() => void retry()}>
            {t("common.retry")}
          </Button>
        </AlertDescription>
      )}
    </Alert>
  )
}
