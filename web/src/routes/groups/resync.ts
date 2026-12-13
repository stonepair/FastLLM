/**
 * "重新同步": updates upstreams synced from a supplier in place and preserves
 * their existing group assignments.
 */

import { useMutation } from "@tanstack/react-query"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { syncFromSupplier } from "@/api/suppliers"
import { errorText } from "@/i18n/errors"

export function useResync() {
  const { t } = useTranslation()
  return useMutation({
    mutationFn: ({ supplier, uids }: { supplier: number; uids: string[] }) =>
      syncFromSupplier(supplier, { upstreams: uids }),
    onSuccess: (r) => {
      if (r.failed.length === 0) {
        toast.success(t("resync.done", { count: r.updated.length }))
        return
      }
      toast.error(t("resync.failed", { count: r.failed.length }), {
        description: r.failed
          .map((f) => `${f.name ?? f.uid}: ${f.reason}`)
          .join("\n"),
        classNames: { description: "whitespace-pre-line" },
      })
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
}
