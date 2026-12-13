import { zodResolver } from "@hookform/resolvers/zod"
import { useMutation } from "@tanstack/react-query"
import { useForm } from "react-hook-form"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"
import { z } from "zod"

import { updateMe } from "@/api/session"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"
import {
  Field,
  FieldDescription,
  FieldError,
  FieldGroup,
  FieldLabel,
} from "@/components/ui/field"
import { Input } from "@/components/ui/input"
import { Spinner } from "@/components/ui/spinner"
import { errorText } from "@/i18n/errors"

const schema = z.object({
  current: z.string().min(1, "auth.passwordRequired"),
  next: z
    .string()
    .refine((v) => v.length >= 8 && v.length <= 256, "auth.passwordInvalid"),
})

/** Changes one's own password, given the current one. Other devices are
 * signed out; this one stays. */
export function PasswordDialog({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation()
  const form = useForm<z.infer<typeof schema>>({
    resolver: zodResolver(schema),
    defaultValues: { current: "", next: "" },
  })
  const e = form.formState.errors
  const err = (m?: string) => (m ? t(m as "auth.passwordInvalid") : undefined)
  const save = useMutation({
    mutationFn: (v: z.infer<typeof schema>) =>
      updateMe({
        current_password: v.current,
        new_password: v.next,
      }),
    onSuccess: () => {
      toast.success(t("auth.passwordChanged"))
      onClose()
    },
  })
  return (
    <Dialog open onOpenChange={(o) => !o && onClose()}>
      <DialogContent className="sm:max-w-sm">
        <form
          noValidate
          className="flex flex-col gap-5"
          onSubmit={form.handleSubmit((v) => save.mutate(v))}
        >
          <DialogHeader>
            <DialogTitle>{t("auth.changePassword")}</DialogTitle>
            <DialogDescription>
              {t("auth.changePasswordHint")}
            </DialogDescription>
          </DialogHeader>
          <FieldGroup>
            <Field data-invalid={Boolean(e.current)}>
              <FieldLabel htmlFor="pw-current">
                {t("auth.currentPassword")}
              </FieldLabel>
              <Input
                id="pw-current"
                type="password"
                autoComplete="current-password"
                autoFocus
                aria-invalid={Boolean(e.current)}
                {...form.register("current")}
              />
              {e.current && <FieldError>{err(e.current.message)}</FieldError>}
            </Field>
            <Field data-invalid={Boolean(e.next)}>
              <FieldLabel htmlFor="pw-next">{t("auth.newPassword")}</FieldLabel>
              <Input
                id="pw-next"
                type="password"
                autoComplete="new-password"
                aria-invalid={Boolean(e.next)}
                {...form.register("next")}
              />
              {e.next ? (
                <FieldError>{err(e.next.message)}</FieldError>
              ) : (
                <FieldDescription>{t("auth.newPasswordHint")}</FieldDescription>
              )}
            </Field>
          </FieldGroup>
          {save.error && (
            <p role="alert" className="text-sm text-destructive">
              {errorText(t, save.error)}
            </p>
          )}
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose}>
              {t("common.cancel")}
            </Button>
            <Button type="submit" disabled={save.isPending}>
              {save.isPending && <Spinner data-icon="inline-start" />}
              {t("common.save")}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
