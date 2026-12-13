import { Link } from "@tanstack/react-router"
import { Construction, FileQuestion } from "lucide-react"
import { useTranslation } from "react-i18next"

import type { NavItem } from "@/app/nav"
import { Button } from "@/components/ui/button"
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyMedia,
  EmptyTitle,
} from "@/components/ui/empty"

/** Stands in for a console page that is not built yet. */
export function ComingSoonPage({ navKey }: { navKey: NavItem["key"] }) {
  const { t } = useTranslation()
  const title = t(`nav.${navKey}`)
  return (
    <Empty>
      <EmptyHeader>
        <EmptyMedia variant="icon">
          <Construction />
        </EmptyMedia>
        <EmptyTitle>{title}</EmptyTitle>
        <EmptyDescription>{t("common.comingSoon")}</EmptyDescription>
      </EmptyHeader>
    </Empty>
  )
}

export function NotFoundPage() {
  const { t } = useTranslation()
  return (
    <Empty>
      <EmptyHeader>
        <EmptyMedia variant="icon">
          <FileQuestion />
        </EmptyMedia>
        <EmptyTitle>{t("notFound.title")}</EmptyTitle>
        <EmptyDescription>{t("notFound.description")}</EmptyDescription>
      </EmptyHeader>
      <EmptyContent>
        <Button asChild variant="outline">
          <Link to="/">{t("notFound.back")}</Link>
        </Button>
      </EmptyContent>
    </Empty>
  )
}
