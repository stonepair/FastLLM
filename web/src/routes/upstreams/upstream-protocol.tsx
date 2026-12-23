import { ArrowDownWideNarrow } from "lucide-react"

import type { ProtocolName } from "@/api/types"
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select"
import { VendorIcon } from "@/components/vendor-icon"
import { PROTOCOLS, supports, type Preset } from "@/lib/presets"
import { vendorById } from "@/lib/vendors"

const PROTOCOL_VENDOR: Record<Exclude<ProtocolName, "rerank">, string> = {
  openai_chat: "openai",
  openai_responses: "openai",
  openai_embeddings: "openai",
  anthropic: "anthropic",
  gemini: "gemini",
}

export function UpstreamProtocolIcon({ protocol }: { protocol: ProtocolName }) {
  if (protocol === "rerank") {
    return (
      <ArrowDownWideNarrow
        aria-hidden="true"
        className="size-4 shrink-0 p-0.5"
      />
    )
  }

  const vendor = vendorById.get(PROTOCOL_VENDOR[protocol])
  return (
    <VendorIcon
      vendor={vendor}
      name={PROTOCOLS[protocol]}
      size="xs"
      className="border-0 bg-transparent"
    />
  )
}

export function UpstreamProtocolSelect({
  id,
  value,
  onValueChange,
  preset,
}: {
  id: string
  value: ProtocolName
  onValueChange: (value: ProtocolName) => void
  preset?: Preset
}) {
  return (
    <Select
      value={value}
      onValueChange={(next) => onValueChange(next as ProtocolName)}
    >
      <SelectTrigger
        id={id}
        className="w-full *:data-[slot=select-value]:min-w-0"
      >
        <SelectValue>
          <UpstreamProtocolIcon protocol={value} />
          <span className="truncate">{PROTOCOLS[value]}</span>
        </SelectValue>
      </SelectTrigger>
      <SelectContent
        position="popper"
        align="start"
        sideOffset={6}
        collisionPadding={8}
        className="w-(--radix-select-trigger-width) max-w-(--radix-select-content-available-width) min-w-0 shadow-none ring-border"
      >
        <SelectGroup>
          {(Object.keys(PROTOCOLS) as ProtocolName[]).map((protocol) => (
            <SelectItem
              key={protocol}
              value={protocol}
              disabled={preset !== undefined && !supports(preset, protocol)}
              className="min-h-8 pl-2 text-[13px] data-[state=checked]:font-medium"
            >
              <UpstreamProtocolIcon protocol={protocol} />
              {PROTOCOLS[protocol]}
            </SelectItem>
          ))}
        </SelectGroup>
      </SelectContent>
    </Select>
  )
}
