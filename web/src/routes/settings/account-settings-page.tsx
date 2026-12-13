import { useQuery } from "@tanstack/react-query"
import { useTranslation } from "react-i18next"

import { portalAccountQuery } from "@/api/portal"
import { settingsQuery } from "@/api/settings"
import { PageHeader } from "@/components/page-header"
import {
  type FieldInputProps,
  type SettingSection,
  SettingsForm,
} from "@/components/settings-form"
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group"
import { PortalGroupTag } from "@/routes/groups/group-models"

/**
 * `/portal/settings`: the account's own settings, for its owners and
 * admins to change and every member to read. Defaults for what members
 * create here; the account's billing and groups stay the platform's.
 */
export function AccountSettingsPage() {
  const { t } = useTranslation()
  const query = useQuery(settingsQuery("account"))
  const account = useQuery(portalAccountQuery)
  const team = account.data?.kind === "team"
  const sections: SettingSection[] = [
    {
      title: t("settings.account.defaults"),
      description: t("settings.account.defaultsHint"),
      fields: [
        {
          key: "default_api_key_groups",
          label: t("settings.account.apiKeyGroups"),
          hint: t("settings.account.apiKeyGroupsHint"),
          render: (p) => (
            <GroupPicker {...p} groups={account.data?.groups ?? []} />
          ),
        },
        // Only a team invites anyone.
        ...(team
          ? [
              {
                key: "default_invite_role",
                label: t("settings.account.inviteRole"),
                hint: t("settings.account.inviteRoleHint"),
                options: {
                  admin: t("accountMembers.role.admin"),
                  member: t("accountMembers.role.member"),
                  viewer: t("accountMembers.role.viewer"),
                },
              },
            ]
          : []),
      ],
    },
  ]
  return (
    <div className="mx-auto flex w-full max-w-5xl flex-col gap-6">
      <PageHeader
        title={t("nav.portalSettings")}
        description={t("settings.account.description")}
      />
      <SettingsForm
        level="account"
        query={query}
        sections={sections}
        readOnlyHint={t("settings.account.readOnly")}
      />
    </div>
  )
}

/** The account's groups as toggles; the value is their ids. */
function GroupPicker({
  value,
  onChange,
  disabled,
  groups,
}: FieldInputProps & {
  groups: { id: number; name: string; models: string[] }[]
}) {
  const { t } = useTranslation()
  if (groups.length === 0)
    return (
      <p className="text-sm text-muted-foreground">
        {t("portal.overview.noGroups")}
      </p>
    )
  const ids = Array.isArray(value) ? (value as number[]) : []
  return (
    <ToggleGroup
      type="multiple"
      variant="outline"
      size="sm"
      spacing={2}
      className="flex-wrap justify-start"
      value={ids.map(String)}
      onValueChange={(v) => onChange(v.map(Number))}
      disabled={disabled}
    >
      {groups.map((g) => (
        <ToggleGroupItem
          key={g.id}
          value={String(g.id)}
          className="h-auto border-dashed p-0.5 opacity-60 data-[state=on]:border-solid data-[state=on]:border-transparent data-[state=on]:bg-transparent data-[state=on]:opacity-100"
        >
          <PortalGroupTag group={g} />
        </ToggleGroupItem>
      ))}
    </ToggleGroup>
  )
}
