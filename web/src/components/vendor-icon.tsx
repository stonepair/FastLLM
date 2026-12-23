import type React from "react"
import { cn } from "cn"
import { vendorOf, type Vendor } from "@/lib/vendors"

const SIZES = {
  xs: { tile: "size-4 rounded-[3px] text-[8px]", mark: "size-3" },
  sm: { tile: "size-5 rounded-sm text-[10px]", mark: "size-3.5" },
  md: { tile: "size-8 rounded-md text-sm", mark: "size-5" },
  lg: { tile: "size-10 rounded-lg text-base", mark: "size-6" },
} as const

/**
 * An upstream's vendor logo in a tile: the bundled logo of the vendor its
 * `provider` or base URL names (see lib/vendors.ts), else the initial of
 * `name`. Decorative: the caller shows the name as text.
 */
export function VendorIcon({
  name,
  provider,
  baseUrl,
  vendor,
  size = "md",
  className,
  style,
}: {
  /** Shown as an initial when no vendor matches. */
  name: string
  provider?: string | null
  baseUrl?: string
  /** Skips the lookup when the caller already has the vendor. */
  vendor?: Vendor
  size?: keyof typeof SIZES
  className?: string
  style?: React.CSSProperties
}) {
  const v = vendor ?? vendorOf(provider, baseUrl)
  const { tile, mark } = SIZES[size]
  return (
    <span
      aria-hidden="true"
      style={style}
      className={cn(
        "flex shrink-0 items-center justify-center border bg-card font-medium text-muted-foreground uppercase",
        tile,
        className,
        v?.logoOnLightBackground && "dark:bg-white"
      )}
    >
      {v?.svg ? (
        // Bundled with the console, not user content.
        <span
          className={cn(mark, "text-foreground [&>svg]:size-full")}
          dangerouslySetInnerHTML={{ __html: v.svg }}
        />
      ) : v?.logo && v.mono ? (
        // One shape in the text colour, so it follows light and dark.
        <span
          className={cn(mark, "bg-foreground")}
          style={{
            mask: `url("${v.logo}") center / contain no-repeat`,
            WebkitMask: `url("${v.logo}") center / contain no-repeat`,
          }}
        />
      ) : v?.logo ? (
        <img src={v.logo} alt="" className={cn(mark, "object-contain")} />
      ) : (
        // No vendor, or one without a logo: its initial.
        (v?.name ?? name).trim().charAt(0) || "?"
      )}
    </span>
  )
}
