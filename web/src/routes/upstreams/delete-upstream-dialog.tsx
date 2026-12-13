/** Asks before deleting an upstream. */

import { useMutation } from "@tanstack/react-query"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { deleteUpstream } from "@/api/upstreams"
import type { Upstream } from "@/api/types"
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

export function DeleteUpstreamDialog({
  upstream,
  onClose,
  onDeleted,
}: {
  upstream: Upstream | null
  onClose: () => void
  onDeleted?: () => void
}) {
  const { t } = useTranslation()
  const remove = useMutation({
    mutationFn: (c: Upstream) => deleteUpstream(c.id),
    onSuccess: async (_, c) => {
      toast.success(t("upstreams.deleted", { name: c.name }))
      onClose()
      onDeleted?.()
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  return (
    <AlertDialog open={upstream !== null} onOpenChange={(o) => !o && onClose()}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>
            {t("upstreams.deleteTitle", { name: upstream?.name ?? "" })}
          </AlertDialogTitle>
          <AlertDialogDescription>
            {t("upstreams.deleteDescription")}
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            disabled={remove.isPending}
            onClick={(e) => {
              e.preventDefault()
              if (upstream) remove.mutate(upstream)
            }}
          >
            {t("common.delete")}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}
