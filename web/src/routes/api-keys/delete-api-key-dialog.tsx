/** Asks before deleting an API key. */

import { useMutation } from "@tanstack/react-query"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { deleteApiKey } from "@/api/api-keys"
import type { ApiKey } from "@/api/types"
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog"
import { errorText } from "@/i18n/errors"

export function DeleteApiKeyDialog({
  apiKey,
  onClose,
  onDeleted,
}: {
  apiKey: ApiKey | null
  onClose: () => void
  onDeleted?: () => void
}) {
  const { t } = useTranslation()
  const remove = useMutation({
    mutationFn: (tk: ApiKey) => deleteApiKey(tk.id),
    onSuccess: async (_, tk) => {
      toast.success(t("apiKeys.deleted", { name: tk.name }))
      onClose()
      onDeleted?.()
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  return (
    <AlertDialog open={apiKey !== null} onOpenChange={(o) => !o && onClose()}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>
            {t("apiKeys.deleteTitle", { name: apiKey?.name ?? "" })}
          </AlertDialogTitle>
          <AlertDialogDescription>
            {t("apiKeys.deleteDescription")}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            disabled={remove.isPending}
            onClick={(e) => {
              e.preventDefault()
              if (apiKey) remove.mutate(apiKey)
            }}
          >
            {t("common.delete")}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}
