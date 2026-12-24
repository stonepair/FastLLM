import { useTranslation } from "react-i18next"

import type { Upstream } from "@/api/types"
import { VendorIcon } from "@/components/vendor-icon"
import { vendorOf, vendorOfModel, type Vendor } from "@/lib/vendors"

export function ChannelVendors({
  upstreams = [],
  model,
}: {
  upstreams?: readonly Pick<Upstream, "base_url" | "models">[]
  model: string
}) {
  const { t } = useTranslation()
  const vendors = new Map<string, { vendor?: Vendor; badge?: Vendor }>()
  for (const upstream of upstreams) {
    const vendor = vendorOf(null, upstream.base_url)
    const entry = upstream.models.find((entry) => entry.model === model)
    const maker = vendorOfModel(entry?.upstream_model ?? model)
    const badge =
      vendor &&
      maker &&
      vendor.id !== maker.id &&
      !(vendor.id === "qwen" && maker.id === "alibaba") &&
      (maker.logo || maker.svg)
        ? maker
        : undefined
    vendors.set(`${vendor?.id ?? "unknown"}:${badge?.id ?? ""}`, {
      vendor,
      badge,
    })
  }
  return (
    <div className="flex flex-col gap-0.5">
      {[...vendors].map(([key, { vendor, badge }]) => {
        const name = vendor?.name ?? t("upstreams.filter.otherVendor")
        return (
          <div key={key} className="flex items-center gap-2">
            <span className="relative shrink-0">
              <VendorIcon name={name} vendor={vendor} />
              {badge && (
                <span
                  className="absolute -right-0.5 -bottom-0.5"
                  title={badge.name}
                >
                  <VendorIcon
                    name={badge.name}
                    vendor={badge}
                    size="xs"
                    className="border-card shadow-sm ring-1 shadow-black/20 ring-black/10 dark:shadow-black/60 dark:ring-white/25"
                  />
                  <span className="sr-only">{badge.name}</span>
                </span>
              )}
            </span>
            <span className="text-sm">{name}</span>
          </div>
        )
      })}
    </div>
  )
}
