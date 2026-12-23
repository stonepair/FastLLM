import type { ReactNode } from "react"

/**
 * One part of an editor page: its title and what it is for on the left,
 * the fields on the right. Stacks on narrow screens.
 */
export function FormSection({
  id,
  title,
  description,
  aside,
  children,
}: {
  /** For linking to the section (`#id`), e.g. from a detail page. */
  id?: string
  title: string
  description?: string
  /** Actions beside the title, e.g. "Fetch from upstream". */
  aside?: ReactNode
  children: ReactNode
}) {
  return (
    <section
      id={id}
      className="grid scroll-mt-16 gap-x-12 gap-y-4 border-t py-8 first:border-t-0 first:pt-2 @3xl/main:grid-cols-[15rem_minmax(0,1fr)]"
    >
      <div className="flex flex-col gap-1">
        <h2 className="text-base font-medium">{title}</h2>
        {description && (
          <p className="text-sm text-muted-foreground">{description}</p>
        )}
        {aside && <div className="mt-2 flex flex-wrap gap-2">{aside}</div>}
      </div>
      <div className="flex min-w-0 flex-col gap-6">{children}</div>
    </section>
  )
}
