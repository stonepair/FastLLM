import type { ModelPrice, Upstream } from "@/api/types"
import { vendorOf } from "@/lib/vendors"
import { setterOf, sourceOf } from "./filters"

type Channel = Pick<Upstream, "base_url">

export function channelVendorId(upstream: Channel) {
  const vendor = vendorOf(null, upstream.base_url)?.id
  // The Qwen domain entries are the regional DashScope endpoints.
  return vendor === "qwen" ? "dashscope" : vendor
}

export function matchesChannelPrice(
  price: ModelPrice,
  upstreams: readonly Pick<Upstream, "base_url" | "models">[] = []
) {
  // Administrator prices are set explicitly for the model across channels.
  if (sourceOf(price) === "custom") return true
  const setter =
    price.price_setter === "dashscope" ? "dashscope" : setterOf(price)
  return (
    !!setter &&
    upstreams.length > 0 &&
    upstreams.every((upstream) => {
      const model = upstream.models.find((entry) => entry.model === price.model)
      return (
        channelVendorId(upstream) === setter &&
        !!model &&
        (model.upstream_model ?? model.model) === price.model
      )
    })
  )
}
