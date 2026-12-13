import { useState } from "react"
import { useMutation, useQuery } from "@tanstack/react-query"
import { Link, useNavigate } from "@tanstack/react-router"
import { KeyRound, Plus, X } from "lucide-react"
import { useTranslation } from "react-i18next"
import { toast } from "sonner"

import { usersQuery } from "@/api/accounts"
import { upstreamsQuery } from "@/api/upstreams"
import { groupsQuery } from "@/api/groups"
import {
  regenerateApiKey,
  apiKeySecret,
  apiKeysQuery,
  apiKeyUsageQuery,
  updateApiKey,
} from "@/api/api-keys"
import type { ApiKey, Upstream, Group, UsageReportView } from "@/api/types"
import { useCanWrite } from "@/app/can"
import { useCrumbs } from "@/app/crumbs"
import { ConnectSheet } from "@/components/connect"
import {
  DeletePageButton,
  DetailHeader,
  DetailSkeleton,
  EditPageButton,
  HistoryPageButton,
  HistorySheet,
  type Period,
  reportTotals,
  StatStrip,
  UsageSection,
  useNewestRequest,
} from "@/components/detail-page"
import { QueryError } from "@/components/query-error"
import { Pager, usePages } from "@/components/pager"
import { TitleHelp } from "@/components/title-help"
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog"
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card"
import { errorText } from "@/i18n/errors"
import { GroupCardView } from "@/routes/groups/group-card"
import { GroupPickerDialog } from "@/routes/groups/group-picker-dialog"
import { Button } from "@/components/ui/button"
import {
  Empty,
  EmptyContent,
  EmptyDescription,
  EmptyHeader,
  EmptyTitle,
} from "@/components/ui/empty"
import { percent, relativeTime, usd } from "@/lib/format"
import { CopySecret } from "./copy-secret"
import { ApiKeyHistory } from "./api-key-fields"
import { statusOf } from "./api-key-status"
import { DeleteApiKeyDialog } from "./delete-api-key-dialog"
import { EditApiKeyDialog } from "./edit-api-key-dialog"
import { StatusBadge } from "./status-badge"

/**
 * `/api-keys/$id`: one API key. How it has been used and the groups it
 * reaches. What it may spend and use is in the edit dialog (`?edit=1`),
 * its changes in a drawer (`?history=1`), both from the header.
 */
export function ApiKeyDetailPage({
  id,
  editing = false,
  onEditing = () => {},
  history = false,
  onHistory = () => {},
}: {
  id: string
  /** The edit dialog is open (`?edit=1`). */
  editing?: boolean
  onEditing?: (open: boolean) => void
  /** The history drawer is open (`?history=1`). */
  history?: boolean
  onHistory?: (open: boolean) => void
}) {
  const { t } = useTranslation()
  const apiKeys = useQuery(apiKeysQuery)
  if (apiKeys.error)
    return <QueryError error={apiKeys.error} retry={apiKeys.refetch} />
  if (!apiKeys.data) return <DetailSkeleton />
  const apiKey = apiKeys.data.find((tk) => tk.sid === id)
  if (!apiKey)
    return (
      <Empty>
        <EmptyHeader>
          <EmptyTitle>{t("notFound.title")}</EmptyTitle>
          <EmptyDescription>{t("apiKeys.noMatch")}</EmptyDescription>
        </EmptyHeader>
        <EmptyContent>
          <Button asChild variant="outline">
            <Link to="/api-keys">{t("apiKeys.form.back")}</Link>
          </Button>
        </EmptyContent>
      </Empty>
    )
  return (
    <Detail
      apiKey={apiKey}
      now={apiKeys.dataUpdatedAt}
      editing={editing}
      onEditing={onEditing}
      history={history}
      onHistory={onHistory}
    />
  )
}

function Detail({
  apiKey: tk,
  now,
  editing,
  onEditing,
  history,
  onHistory,
}: {
  apiKey: ApiKey
  now: number
  editing: boolean
  onEditing: (open: boolean) => void
  history: boolean
  onHistory: (open: boolean) => void
}) {
  useCrumbs({ label: tk.name })
  const canWrite = useCanWrite("api_keys")
  const navigate = useNavigate()
  const [hours, setHours] = useState<Period>(7 * 24)
  const [deleting, setDeleting] = useState(false)
  const usage = useQuery(apiKeyUsageQuery(tk.id, hours))
  // The model this API key uses most, else one its upstreams serve.
  const upstreams = useQuery(upstreamsQuery)
  const groups = useQuery(groupsQuery)
  const reachable = new Set(
    (groups.data ?? [])
      .filter((g) => tk.groups.includes(g.id))
      .flatMap((g) => g.upstreams.map((m) => m.id))
  )
  const model =
    usage.data?.models.find((m) => m.model !== "")?.model ??
    upstreams.data
      ?.filter((c) => c.enabled && reachable.has(c.id))
      .flatMap((c) => c.models.map((m) => m.model))[0]
  // One way to edit: the button at the top right, opening the form in a
  // dialog (`?edit=1`, so a link can open it).

  return (
    <div className="mx-auto flex w-full max-w-6xl flex-col gap-6">
      <DetailHeader
        icon={<KeyRound className="size-5 text-muted-foreground" aria-hidden />}
        title={tk.name}
        badges={<StatusBadge status={statusOf(tk, now)} />}
        subtitle={
          <>
            <span className="font-mono">{tk.hint}</span>
            {canWrite && (
              <CopySecret
                name={tk.name}
                copyable={tk.copyable}
                fetch={() => apiKeySecret(tk.id)}
                regenerate={() => regenerateApiKey(tk.id)}
              />
            )}
          </>
        }
        actions={
          <>
            <ConnectSheet
              model={model}
              secret={
                canWrite && tk.copyable
                  ? () => apiKeySecret(tk.id).then((s) => s.secret)
                  : undefined
              }
            />
            <HistoryPageButton onOpen={() => onHistory(true)} />
            {canWrite && (
              <>
                <EditPageButton onEdit={() => onEditing(true)} />
                <DeletePageButton onDelete={() => setDeleting(true)} />
              </>
            )}
          </>
        }
      />

      <Stats apiKey={tk} report={usage.data} now={now} />
      <Groups apiKey={tk} upstreams={upstreams.data ?? []} now={now} />
      <UsageSection
        report={usage}
        hours={hours}
        onHours={setHours}
        periodInCard
      />

      <HistorySheet open={history} onOpenChange={onHistory}>
        <History apiKey={tk} />
      </HistorySheet>

      {editing && canWrite && (
        <EditApiKeyDialog apiKey={tk} onOpenChange={onEditing} />
      )}
      <DeleteApiKeyDialog
        apiKey={deleting ? tk : null}
        onClose={() => setDeleting(false)}
        onDeleted={() => void navigate({ to: "/api-keys", replace: true })}
      />
    </div>
  )
}

/** Requests, spend and success over the period, and when last used. */
function Stats({
  apiKey: tk,
  report,
  now,
}: {
  apiKey: ApiKey
  report: UsageReportView | undefined
  now: number
}) {
  const { t, i18n } = useTranslation()
  const lang = i18n.language
  // The API key's own time is written back once a minute; the request log
  // knows sooner.
  const newest = useNewestRequest({ api_key: tk.id })
  const lastUsed = Math.max(
    tk.last_used_at === null ? 0 : tk.last_used_at * 1000,
    newest
  )
  const { requests, failed, cost } = reportTotals(report)
  return (
    <StatStrip
      stats={[
        {
          label: t("detail.requests"),
          value: report ? requests.toLocaleString(lang) : null,
        },
        {
          label: t("apiKeyDetail.spend"),
          value: report ? usd(cost, lang) : null,
        },
        {
          label: t("detail.successRate"),
          value: report
            ? requests === 0
              ? "—"
              : percent(requests - failed, requests)
            : null,
        },
        {
          label: t("apiKeyDetail.lastUsed"),
          value:
            lastUsed === 0
              ? t("apiKeyDetail.never")
              : relativeTime(lastUsed, lang, Math.max(now, lastUsed)),
        },
      ]}
    />
  )
}

/**
 * The groups the API key may use, as the groups page's cards, with a ×
 * to take one away (not the last: an API key needs a group) and a card
 * to add more of those its account may use. Saved at once, like the edit
 * dialog's group field.
 */
function Groups({
  apiKey: tk,
  upstreams,
  now,
}: {
  apiKey: ApiKey
  upstreams: Upstream[]
  now: number
}) {
  const { t } = useTranslation()
  const canWrite = useCanWrite("api_keys")
  const groups = useQuery(groupsQuery)
  const users = useQuery(usersQuery)
  const [adding, setAdding] = useState(false)
  const [removing, setRemoving] = useState<Group | null>(null)
  const all = groups.data ?? []
  const mine = all
    .filter((g) => tk.groups.includes(g.id))
    .sort((a, b) => b.created_at - a.created_at || b.id - a.id)
  // The account bounds the choice; an admin's own may use every group.
  const account = (users.data ?? []).find((u) => u.id === tk.user_id)
  const others = all.filter(
    (g) =>
      !tk.groups.includes(g.id) &&
      (account === undefined ||
        account.admin !== null ||
        account.groups.includes(g.id))
  )
  const byId = new Map(upstreams.map((c) => [c.id, c]))
  const page = usePages(mine, "api-key-groups")
  const save = (next: number[]) => updateApiKey(tk.id, { groups: next })
  const remove = useMutation({
    mutationFn: (g: Group) => save(tk.groups.filter((id) => id !== g.id)),
    onSuccess: (_, g) => {
      toast.success(
        t("apiKeyDetail.removedGroup", { group: g.name, name: tk.name })
      )
      setRemoving(null)
    },
    onError: (e) => toast.error(errorText(t, e)),
  })
  const last = tk.groups.length <= 1
  return (
    <Card>
      <CardHeader>
        <CardTitle className="flex items-center gap-1.5">
          {t("apiKeyDetail.groups")}
          <TitleHelp label={t("apiKeyDetail.groups")}>
            <ul className="flex list-disc flex-col gap-1 pl-4">
              <li>{t("apiKeys.form.groupsHint")}</li>
              {canWrite && <li>{t("apiKeyDetail.groupsEdit")}</li>}
            </ul>
          </TitleHelp>
        </CardTitle>
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        <div
          className="grid gap-3 @2xl/main:grid-cols-2 @5xl/main:grid-cols-3"
          {...page.frame}
        >
          {canWrite && (
            <button
              type="button"
              onClick={() => setAdding(true)}
              disabled={others.length === 0}
              title={
                others.length === 0 ? t("apiKeyDetail.noMoreGroups") : undefined
              }
              className="flex min-h-36 flex-col items-center justify-center gap-2 rounded-lg border border-dashed text-sm text-muted-foreground transition-colors hover:border-foreground/30 hover:bg-muted/30 hover:text-foreground disabled:pointer-events-none disabled:opacity-50"
            >
              <Plus className="size-5" />
              {t("groupPicker.add")}
            </button>
          )}
          {page.rows.map((g) => (
            <GroupCardView
              key={g.id}
              group={g}
              upstreams={g.upstreams
                .map((m) => byId.get(m.id))
                .filter((c): c is Upstream => c !== undefined)}
              now={now}
              action={
                canWrite && (
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    className="text-muted-foreground hover:text-destructive"
                    disabled={last}
                    aria-label={t("apiKeyDetail.removeGroup", {
                      group: g.name,
                    })}
                    title={
                      last
                        ? t("apiKeyDetail.lastGroup")
                        : t("apiKeyDetail.removeGroup", { group: g.name })
                    }
                    onClick={() => setRemoving(g)}
                  >
                    <X />
                  </Button>
                )
              }
            />
          ))}
        </div>
        <Pager pages={page} />
      </CardContent>
      {adding && (
        <GroupPickerDialog
          title={t("apiKeyDetail.addGroupsTitle", { name: tk.name })}
          hint={t("apiKeyDetail.addGroupsHint")}
          groups={others}
          done={(count) =>
            t("apiKeyDetail.addedGroups", { count, name: tk.name })
          }
          onAdd={(picked) => save([...tk.groups, ...picked.map((g) => g.id)])}
          onOpenChange={setAdding}
        />
      )}
      <AlertDialog
        open={removing !== null}
        onOpenChange={(o) => !o && setRemoving(null)}
      >
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>
              {t("apiKeyDetail.removeGroupTitle", {
                group: removing?.name ?? "",
                name: tk.name,
              })}
            </AlertDialogTitle>
            <AlertDialogDescription>
              {t("apiKeyDetail.removeGroupDescription")}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
            <AlertDialogAction
              variant="destructive"
              disabled={remove.isPending}
              onClick={(e) => {
                e.preventDefault()
                if (removing) remove.mutate(removing)
              }}
            >
              {t("groupDetail.remove")}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </Card>
  )
}

function History({ apiKey: tk }: { apiKey: ApiKey }) {
  const groups = useQuery(groupsQuery)
  const users = useQuery(usersQuery)
  return (
    <ApiKeyHistory
      apiKey={tk}
      groups={groups.data ?? []}
      users={new Map((users.data ?? []).map((u) => [u.id, u.name]))}
    />
  )
}
