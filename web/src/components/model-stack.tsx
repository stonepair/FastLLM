import { Box } from "lucide-react"

import { VendorIcon } from "@/components/vendor-icon"
import { cn } from "@/lib/utils"
import { vendorOfModel } from "@/lib/vendors"

/** Most logos stacked before the rest are left to the count. */
const MOST = 3

/**
 * Who makes a set of models, at a glance: each maker's logo, overlapping
 * so each shows enough to tell apart, the maker of the most models first;
 * a plain box when none is known. Decorative: the count says the rest.
 */
export function ModelStack({
  models,
  size = "xs",
  className,
}: {
  models: string[]
  /** `md` for a page's or a card's title, in place of a tile. */
  size?: "xs" | "sm" | "md"
  className?: string
}) {
  const count = new Map<string, { n: number; model: string }>()
  for (const m of models) {
    const v = vendorOfModel(m)
    if (!v) continue
    const c = count.get(v.id)
    count.set(v.id, { n: (c?.n ?? 0) + 1, model: c?.model ?? m })
  }
  const makers = [...count.entries()]
    .sort((a, b) => b[1].n - a[1].n || a[0].localeCompare(b[0]))
    .slice(0, MOST)
  if (makers.length === 0)
    return (
      <Box
        aria-hidden
        className={cn(
          "shrink-0 text-muted-foreground",
          { xs: "size-3.5", sm: "size-5", md: "size-8" }[size],
          className
        )}
      />
    )
  return (
    // Each logo half under the next: enough of every one shows to tell
    // the makers apart.
    <span
      aria-hidden
      className={cn(
        "flex shrink-0",
        { xs: "-space-x-1", sm: "-space-x-1.5", md: "-space-x-3" }[size],
        className
      )}
    >
      {makers.map(([id, { model }], i) => (
        <VendorIcon
          key={id}
          name={model}
          vendor={vendorOfModel(model)}
          size={size}
          // Solid, on top of the one before it: no logo shows through,
          // and no gap between them, only the tile's own border. At the
          // title's size a faint shadow to the right sets each tile off
          // the one under it; the last, with none under it, has none.
          className={cn(
            "relative bg-background",
            size === "md" &&
              i < makers.length - 1 &&
              "shadow-[2px_0_4px_-1px_rgb(0_0_0/0.12)]"
          )}
          style={{ zIndex: makers.length - i }}
        />
      ))}
    </span>
  )
}
