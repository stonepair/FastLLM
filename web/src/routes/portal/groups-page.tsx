import { useId, useState } from "react"
import { useQuery } from "@tanstack/react-query"
import { useTranslation } from "react-i18next"

import { portalAccountQuery, portalReachQuery } from "@/api/portal"
import type { PortalAccount } from "@/api/types"
import { PageHeader } from "@/components/page-header"
import { QueryError } from "@/components/query-error"
import { LoadingBlock } from "@/components/ui/empty"
import { PortalGroupCard } from "@/routes/groups/group-card"
import { ReachTable } from "./reach-table"

export function PortalGroupsPage() {
  const { t } = useTranslation()
  const account = useQuery(portalAccountQuery)

  return (
    <div className="mx-auto flex w-full max-w-6xl min-w-0 flex-col gap-6">
      <PageHeader title={t("portal.overview.groups")} />
      {account.error ? (
        <QueryError error={account.error} retry={account.refetch} />
      ) : !account.data ? (
        <LoadingBlock className="h-36 w-64 max-w-full" />
      ) : (
        <AccountGroups key={account.data.id} account={account.data} />
      )}
    </div>
  )
}

function AccountGroups({ account }: { account: PortalAccount }) {
  const { t } = useTranslation()
  const [selectedId, setSelectedId] = useState<number>()
  const panelId = useId()
  const selected =
    account.groups.find((g) => g.id === selectedId) ?? account.groups[0]
  const prices = useQuery(
    portalReachQuery(selected ? [selected.id] : [], account.id)
  )

  if (!selected)
    return (
      <p className="text-sm text-muted-foreground">
        {t("portal.groups.noGroups")}
      </p>
    )

  return (
    <>
      <div
        role="group"
        aria-label={t("portal.overview.groups")}
        className="flex min-w-0 snap-x gap-3 overflow-x-auto overscroll-x-contain pb-2"
      >
        {account.groups.map((group) => (
          <PortalGroupCard
            key={group.id}
            group={group}
            selected={group.id === selected.id}
            controls={panelId}
            onSelect={() => setSelectedId(group.id)}
          />
        ))}
      </div>
      <section
        id={panelId}
        aria-labelledby={`${panelId}-title`}
        className="flex min-w-0 flex-col gap-3"
      >
        <h2
          id={`${panelId}-title`}
          className="text-base font-medium break-words"
        >
          {t("portal.groups.prices", { name: selected.name })}
        </h2>
        {prices.error ? (
          <QueryError error={prices.error} retry={prices.refetch} />
        ) : prices.data ? (
          <ReachTable
            key={selected.id}
            rows={prices.data}
            empty={t("portal.groups.noModels")}
            hint={t("portal.groups.priceHint")}
            compact={false}
          />
        ) : (
          <LoadingBlock className="h-40 w-full" />
        )}
      </section>
    </>
  )
}
