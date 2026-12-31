/**
 * A group as a card, shared by the groups page and an upstream's page: its
 * tile, its name and short id (each copied with the icon that shows on
 * its hover), its description, and at the foot the makers of its models
 * (opening them) on the left, its price ratio and how many of its
 * upstreams serve on the right. The top right holds what the page puts
 * there: the groups page's menu, an upstream page's ×.
 */

import { Globe, Lock } from "lucide-react"
import { useTranslation } from "react-i18next"

import type { Group, PortalGroup, Upstream } from "@/api/types"
import { CopyText } from "@/components/copy-text"
import { ModelStack } from "@/components/model-stack"
import { RatioBadge } from "@/components/ratio-badge"
import { Badge } from "@/components/ui/badge"
import { cn } from "@/lib/utils"
import { unorderedIn } from "@/routes/upstreams/order"
import { GroupModelsIcon, GroupModelsList } from "./group-models"

const cardClass =
  "group/card flex min-h-36 flex-col gap-3 rounded-panel border bg-card p-4 transition-colors outline-none"

function GroupCardContent({
  row: Row = "div",
  icon,
  heading,
  action,
  description,
  note,
  models,
  badges,
}: {
  row?: "div" | "span"
  icon: React.ReactNode
  heading: React.ReactNode
  action?: React.ReactNode
  description: string | null
  note?: React.ReactNode
  models: React.ReactNode
  badges: React.ReactNode
}) {
  const { t } = useTranslation()
  return (
    <>
      <Row className="flex items-center gap-3">
        {icon}
        <span className="flex min-w-0 flex-1 flex-col">{heading}</span>
        {action}
      </Row>
      <Row className="flex flex-col gap-2">
        <span className="line-clamp-2 text-xs text-muted-foreground">
          {description ?? t("groups.noDescription")}
        </span>
        {note}
      </Row>
      <Row className="mt-auto flex items-center justify-between gap-2">
        {models}
        <span className="flex shrink-0 items-center gap-1.5">{badges}</span>
      </Row>
    </>
  )
}

export function PortalGroupCard({
  group,
  selected,
  controls,
  onSelect,
}: {
  group: PortalGroup
  selected: boolean
  controls: string
  onSelect: () => void
}) {
  const { t } = useTranslation()
  return (
    <button
      type="button"
      aria-pressed={selected}
      aria-controls={controls}
      onClick={onSelect}
      className={cn(
        cardClass,
        "w-64 max-w-[85%] shrink-0 cursor-pointer snap-start text-left hover:bg-muted/30 focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset aria-pressed:border-primary aria-pressed:bg-primary/5"
      )}
    >
      <GroupCardContent
        row="span"
        icon={<ModelStack models={group.models} size="md" />}
        heading={<span className="truncate font-medium">{group.name}</span>}
        description={group.description}
        models={
          <span className="text-xs text-muted-foreground tabular-nums">
            {t("groups.modelsCount", { count: group.models.length })}
          </span>
        }
        badges={<RatioBadge ppm={group.price_ratio} />}
      />
    </button>
  )
}

export function GroupCardView({
  group: g,
  upstreams,
  now,
  onOpen,
  action,
  note,
}: {
  group: Group
  /** The group's upstreams. */
  upstreams: Upstream[]
  now: number
  /** Opens the group; without it the card is not clickable. */
  onOpen?: () => void
  /** At the top right. */
  action?: React.ReactNode
  /** A line under the description, e.g. an upstream's place in the group. */
  note?: React.ReactNode
}) {
  const { t } = useTranslation()
  const serving = upstreams.filter((c) => c.runtime.serving).length
  const unordered = unorderedIn(upstreams, g)
  return (
    <div
      {...(onOpen && {
        role: "link",
        tabIndex: 0,
        // A dialog opened from the card is portalled out of it, but React
        // still bubbles its clicks here (closing it on the backdrop): only
        // a click on the card itself opens the group.
        onClick: (e: React.MouseEvent) => {
          if (e.currentTarget.contains(e.target as Node)) onOpen()
        },
        onKeyDown: (e: React.KeyboardEvent) => {
          if (e.target !== e.currentTarget) return
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault()
            onOpen()
          }
        },
      })}
      className={cn(
        cardClass,
        onOpen &&
          "cursor-pointer hover:border-foreground/20 hover:bg-muted/30 focus-visible:ring-2 focus-visible:ring-ring/50 has-aria-expanded:border-foreground/20"
      )}
    >
      <GroupCardContent
        icon={<GroupModelsIcon group={g} upstreams={upstreams} />}
        heading={
          <>
            <span className="group flex min-w-0 items-center gap-1">
              <span className="truncate font-medium">{g.name}</span>
              <CopyText
                text={g.name}
                label={t("groups.copyName")}
                className="size-4 [&_svg]:size-3"
              />
            </span>
            <span className="group flex min-w-0 items-center gap-1">
              <span className="truncate font-mono text-xs text-muted-foreground">
                {g.sid}
              </span>
              <CopyText
                text={g.sid}
                label={t("groups.copyId")}
                className="size-4 [&_svg]:size-3"
              />
            </span>
          </>
        }
        action={
          action && (
            // A flex box, not a block: a block's line box would sit the
            // inline button on its text baseline, below the name's middle.
            <div
              className="-mr-1.5 flex opacity-60 transition-opacity group-hover/card:opacity-100 has-focus-visible:opacity-100 has-aria-expanded:opacity-100"
              onClick={(e) => e.stopPropagation()}
            >
              {action}
            </div>
          )
        }
        description={g.description}
        note={
          <>
            {note}
            {unordered.length > 0 && (
              <Badge
                variant="outline"
                className="self-start font-normal text-warning"
                title={unordered.map((x) => x.model).join(", ")}
              >
                {t("groups.unorderedBadge", { count: unordered.length })}
              </Badge>
            )}
          </>
        }
        models={<GroupModelsList group={g} upstreams={upstreams} now={now} />}
        badges={
          <>
            <Badge
              variant="outline"
              className="font-normal text-muted-foreground"
              title={
                g.visibility === "public"
                  ? t("groups.allAccounts")
                  : t("groups.accountCount", { count: g.accounts.length })
              }
            >
              {g.visibility === "public" ? <Globe /> : <Lock />}
              {t(
                `groups.visibility.${g.visibility === "public" ? "public" : "private"}`
              )}
            </Badge>
            <RatioBadge ppm={g.price_ratio} />
            <Badge
              variant="outline"
              className={cn(
                "font-normal tabular-nums",
                upstreams.length === 0 || serving < upstreams.length
                  ? "text-warning"
                  : "text-muted-foreground"
              )}
            >
              {upstreams.length === 0
                ? t("groups.noUpstreams")
                : t("groups.servingOf", { serving, total: upstreams.length })}
            </Badge>
          </>
        }
      />
    </div>
  )
}
