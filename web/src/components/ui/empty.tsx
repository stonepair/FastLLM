import { cva, type VariantProps } from "class-variance-authority"
import { cn } from "cn"
import { useTranslation } from "react-i18next"
import { Spinner } from "./spinner"

function Empty({ className, ...props }: React.ComponentProps<"div">) {
  return (
    <div
      data-slot="empty"
      className={cn(
        "flex w-full min-w-0 flex-1 flex-col items-center justify-center gap-4 rounded-panel border-dashed p-6 text-center text-balance",
        className
      )}
      {...props}
    />
  )
}

function DelayedSpinner() {
  const { t } = useTranslation()
  return (
    <span className="animate-in fill-mode-backwards [animation-delay:180ms] fade-in motion-reduce:animate-none">
      <Spinner aria-label={t("common.loading")} />
    </span>
  )
}

/** Reserve space without flashing a filled panel on fast responses. */
function LoadingBlock({ className }: { className: string }) {
  return (
    <div
      aria-busy="true"
      className={cn("flex items-center justify-center", className)}
    >
      <DelayedSpinner />
    </div>
  )
}

/** Keep the same surface while the first page loads and when it is empty. */
function ListState({
  loading = false,
  className,
  children,
  ...props
}: React.ComponentProps<"div"> & { loading?: boolean }) {
  return (
    <Empty
      aria-busy={loading}
      className={cn("min-h-64 border", className)}
      {...props}
    >
      {loading ? <DelayedSpinner /> : children}
    </Empty>
  )
}

function EmptyHeader({ className, ...props }: React.ComponentProps<"div">) {
  return (
    <div
      data-slot="empty-header"
      className={cn("flex max-w-sm flex-col items-center gap-2", className)}
      {...props}
    />
  )
}

const emptyMediaVariants = cva(
  "mb-2 flex shrink-0 items-center justify-center [&_svg]:pointer-events-none [&_svg]:shrink-0",
  {
    variants: {
      variant: {
        default: "bg-transparent",
        icon: "flex size-8 shrink-0 items-center justify-center rounded-lg bg-muted text-foreground [&_svg:not([class*='size-'])]:size-4",
      },
    },
    defaultVariants: {
      variant: "default",
    },
  }
)

function EmptyMedia({
  className,
  variant = "default",
  ...props
}: React.ComponentProps<"div"> & VariantProps<typeof emptyMediaVariants>) {
  return (
    <div
      data-slot="empty-icon"
      data-variant={variant}
      className={cn(emptyMediaVariants({ variant, className }))}
      {...props}
    />
  )
}

function EmptyTitle({ className, ...props }: React.ComponentProps<"div">) {
  return (
    <div
      data-slot="empty-title"
      className={cn(
        "font-heading text-sm font-medium tracking-tight",
        className
      )}
      {...props}
    />
  )
}

function EmptyDescription({ className, ...props }: React.ComponentProps<"p">) {
  return (
    <div
      data-slot="empty-description"
      className={cn(
        "text-sm/relaxed text-muted-foreground [&>a]:underline [&>a]:underline-offset-4 [&>a:hover]:text-primary",
        className
      )}
      {...props}
    />
  )
}

function EmptyContent({ className, ...props }: React.ComponentProps<"div">) {
  return (
    <div
      data-slot="empty-content"
      className={cn(
        "flex w-full max-w-sm min-w-0 flex-col items-center gap-2.5 text-sm text-balance",
        className
      )}
      {...props}
    />
  )
}

export {
  Empty,
  ListState,
  LoadingBlock,
  EmptyHeader,
  EmptyTitle,
  EmptyDescription,
  EmptyContent,
  EmptyMedia,
}
