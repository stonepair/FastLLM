import { useTranslation } from "react-i18next"

import type { UpstreamModel } from "@/api/types"
import { PROTOCOLS, type Preset } from "@/lib/presets"
import { UpstreamProtocolIcon } from "./upstream-protocol"
import { upstreamEndpointDetails, upstreamEndpoints } from "./upstream-endpoint"

export function UpstreamEndpointPreview({
  models,
  preset,
  ...config
}: Omit<Parameters<typeof upstreamEndpoints>[0], "model"> & {
  models: readonly UpstreamModel[]
  preset?: Preset
}) {
  const { t } = useTranslation()
  const onlyModel = models.length === 1 ? models[0] : undefined
  const endpoints = upstreamEndpointDetails(
    {
      ...config,
      model:
        onlyModel?.upstream_model?.trim() ||
        onlyModel?.model.trim() ||
        undefined,
    },
    preset
  )

  if (!endpoints.length) return null
  return (
    <div className="min-w-0 space-y-1">
      <p className="text-xs text-muted-foreground">
        {t(
          endpoints.some((endpoint) => endpoint.url.includes("{"))
            ? "upstreams.form.endpointExample"
            : "upstreams.form.endpoint"
        )}
      </p>
      {endpoints.map((endpoint) => (
        <div key={endpoint.protocol} className="space-y-1">
          <p className="flex items-center gap-1.5 text-xs text-muted-foreground">
            <UpstreamProtocolIcon protocol={endpoint.protocol} />
            {endpoint.protocol === "anthropic"
              ? "Anthropic Messages"
              : PROTOCOLS[endpoint.protocol]}
          </p>
          <code className="block rounded-md bg-muted/60 px-2.5 py-1.5 font-mono text-xs leading-relaxed wrap-anywhere text-foreground">
            {endpoint.url}
          </code>
        </div>
      ))}
    </div>
  )
}
