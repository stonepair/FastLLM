import { exactCny, exactUsd } from "@/lib/format"

export function TokenPrice({
  amount,
  lang,
  hasDetails = false,
  currency = "USD",
}: {
  amount: number | null | undefined
  lang: string
  hasDetails?: boolean
  currency?: "USD" | "CNY"
}) {
  if (amount == null) return "—"
  return (
    <span className="whitespace-nowrap tabular-nums">
      <span
        className={
          hasDetails
            ? "underline decoration-muted-foreground/60 decoration-dashed underline-offset-4"
            : undefined
        }
      >
        {currency === "CNY"
          ? exactCny(amount, lang)
          : exactUsd(amount, lang, amount % 1_000_000 === 0 ? 0 : 2)}
      </span>
      <span className="text-xs text-muted-foreground"> / MTok</span>
    </span>
  )
}
