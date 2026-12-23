import { useTranslation } from "react-i18next"

import type { Upstream } from "@/api/types"
import { VendorIcon } from "@/components/vendor-icon"
import { vendorById } from "@/lib/vendors"
import { channelVendorId } from "./channel-prices"

export function ChannelVendors({
  upstreams = [],
}: {
  upstreams?: readonly Pick<Upstream, "base_url">[]
}) {
  const { t } = useTranslation()
  const ids = new Set(upstreams.map(channelVendorId))
  return (
    <div className="flex flex-col gap-0.5">
      {[...ids].map((id) => {
        const vendor = id ? vendorById.get(id) : undefined
        const name = vendor?.name ?? t("upstreams.filter.otherVendor")
        return (
          <div key={id ?? "unknown"} className="flex items-center gap-2">
            <VendorIcon name={name} vendor={vendor} />
            <span className="text-sm">{name}</span>
          </div>
        )
      })}
    </div>
  )
}
