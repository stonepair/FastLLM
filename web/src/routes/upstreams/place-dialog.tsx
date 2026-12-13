import { Link } from "@tanstack/react-router"
import { ArrowRight } from "lucide-react"
import { useTranslation } from "react-i18next"

import type { Group } from "@/api/types"
import { GroupTile } from "@/components/group-tag"
import { Button } from "@/components/ui/button"
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog"

/**
 * After saving an upstream into groups it was not in: it starts at each
 * one's first level, and its place there is the group's to set. Leads to
 * each group's order, or on to where saving goes ("later").
 */
export function PlaceDialog({
  groups,
  onDone,
}: {
  /** The groups just joined. */
  groups: Group[]
  /** Closed without going to a group. */
  onDone: () => void
}) {
  const { t } = useTranslation()
  return (
    <Dialog open onOpenChange={(o) => !o && onDone()}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{t("upstreams.place.title")}</DialogTitle>
          <DialogDescription>
            {t("upstreams.place.description")}
          </DialogDescription>
        </DialogHeader>
        <ul className="flex max-h-72 flex-col divide-y overflow-y-auto rounded-md border">
          {groups.map((g) => (
            <li key={g.id}>
              <Link
                to="/groups/$id"
                params={{ id: g.sid }}
                className="flex items-center gap-3 px-3 py-2.5 text-sm hover:bg-muted/50"
              >
                <GroupTile id={g.id} name={g.name} size="sm" />
                <span className="min-w-0 flex-1 truncate font-medium">
                  {g.name}
                </span>
                <span className="text-xs text-primary">
                  {t("upstreams.place.go")}
                </span>
                <ArrowRight className="size-4 text-muted-foreground" />
              </Link>
            </li>
          ))}
        </ul>
        <DialogFooter>
          <Button variant="outline" onClick={onDone}>
            {t("upstreams.place.later")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
