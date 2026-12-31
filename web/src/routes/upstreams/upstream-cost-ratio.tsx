import { useId, useState } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { meQuery } from "@/api/session"
import {
  updateUpstreamCostRatio,
  upstreamCostRatioQuery,
} from "@/api/upstreams"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog"
import { Field, FieldError, FieldLabel } from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { LoadingBlock } from "@/components/ui/empty"
import { QueryError } from "@/components/query-error"
import { errorText } from "@/i18n/errors"

export function UpstreamCostRatioDialog({ id }: { id: number }) {
  const { t } = useTranslation()
  const role = useQuery(meQuery).data?.platform_role
  const [open, setOpen] = useState(false)
  if (role !== "owner") return null

  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <div>
        <DialogTrigger asChild>
          <Button type="button" variant="outline">
            {t("upstreams.form.costRatio")}
          </Button>
        </DialogTrigger>
      </div>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{t("upstreams.form.costRatio")}</DialogTitle>
          <DialogDescription>
            {t("upstreams.form.costRatioHint")}
          </DialogDescription>
        </DialogHeader>
        {open && <CostRatioSettings id={id} close={() => setOpen(false)} />}
      </DialogContent>
    </Dialog>
  )
}

function CostRatioSettings({ id, close }: { id: number; close: () => void }) {
  const query = useQuery(upstreamCostRatioQuery(id))
  if (query.isPending) return <LoadingBlock className="h-9 w-full" />
  if (query.isError)
    return <QueryError error={query.error} retry={query.refetch} />
  return (
    <CostRatioForm id={id} initial={query.data.cost_ratio_ppm} close={close} />
  )
}

function CostRatioForm({
  id,
  initial,
  close,
}: {
  id: number
  initial: number
  close: () => void
}) {
  const { t } = useTranslation()
  const inputId = useId()
  const errorId = useId()
  const [value, setValue] = useState(String(initial / 1_000_000))
  const [invalid, setInvalid] = useState(false)
  const save = useMutation({
    mutationFn: (ratio: number) => updateUpstreamCostRatio(id, ratio),
    onSuccess: () => {
      toast.success(t("upstreams.form.costRatioSaved"))
      close()
    },
  })

  return (
    <form
      className="grid gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        event.stopPropagation()
        if (save.isPending) return
        const text = value.trim()
        const ratio = Math.round(Number(text) * 1_000_000)
        if (
          !/^(?:\d+(?:\.\d{0,6})?|\.\d{1,6})$/.test(text) ||
          !Number.isSafeInteger(ratio)
        ) {
          setInvalid(true)
          return
        }
        save.mutate(ratio)
      }}
    >
      <Field data-invalid={invalid}>
        <FieldLabel htmlFor={inputId}>
          {t("upstreams.form.costRatio")}
        </FieldLabel>
        <Input
          id={inputId}
          inputMode="decimal"
          value={value}
          disabled={save.isPending}
          aria-invalid={invalid}
          aria-describedby={invalid ? errorId : undefined}
          onChange={(event) => {
            setValue(event.target.value)
            setInvalid(false)
            save.reset()
          }}
        />
        {invalid && (
          <FieldError id={errorId}>
            {t("upstreams.form.costRatioInvalid")}
          </FieldError>
        )}
      </Field>
      {save.error && <FieldError>{errorText(t, save.error)}</FieldError>}
      <div className="flex justify-end gap-2">
        <Button type="button" variant="outline" onClick={close}>
          {t("common.cancel")}
        </Button>
        <Button type="submit" disabled={save.isPending}>
          {t("common.save")}
        </Button>
      </div>
    </form>
  )
}
