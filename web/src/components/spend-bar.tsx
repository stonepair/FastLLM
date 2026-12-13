import { cn } from "@/lib/utils"

/** How much of a spending cap is used: accent, amber past 80%, red when
 * spent. */
export function SpendBar({ spent, limit }: { spent: number; limit: number }) {
  const used = limit === 0 ? 1 : spent / limit
  return (
    <div className="h-1 w-24 overflow-hidden rounded-full bg-muted">
      <div
        className={cn(
          "h-full rounded-full",
          used >= 1
            ? "bg-destructive"
            : used > 0.8
              ? "bg-warning"
              : "bg-primary"
        )}
        style={{ width: `${Math.min(100, used * 100)}%` }}
      />
    </div>
  )
}
