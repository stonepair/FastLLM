import { useQuery } from "@tanstack/react-query"
import { useTranslation } from "react-i18next"

import { settingsQuery } from "@/api/settings"
import { PageHeader } from "@/components/page-header"
import { type SettingSection, SettingsForm } from "@/components/settings-form"

/**
 * `/settings`: the gateway's own settings. Owners change them; operators
 * and viewers read them. They take effect at once, without a restart.
 */
export function PlatformSettingsPage() {
  const { t } = useTranslation()
  const query = useQuery(settingsQuery("platform"))
  const days = t("settings.unit.days")
  const tokens = t("settings.unit.tokens")
  const sections: SettingSection[] = [
    {
      title: t("settings.platform.access"),
      description: t("settings.platform.accessHint"),
      fields: [
        {
          key: "signup",
          label: t("settings.platform.signup"),
          hint: t("settings.platform.signupHint"),
        },
        {
          key: "customers_create_teams",
          label: t("settings.platform.customersCreateTeams"),
          hint: t("settings.platform.customersCreateTeamsHint"),
        },
      ],
    },
    {
      title: t("settings.platform.billing"),
      description: t("settings.platform.billingHint"),
      fields: [
        {
          key: "builtin_prices",
          label: t("settings.platform.builtinPrices"),
          hint: t("settings.platform.builtinPricesHint"),
        },
        {
          key: "time_zone",
          label: t("settings.platform.timeZone"),
          hint: t("settings.platform.timeZoneHint"),
          warnOnChange: t("settings.platform.timeZoneWarn"),
        },
        {
          key: "billing_reserve",
          label: t("settings.platform.reserve"),
          hint: t("settings.platform.reserveHint"),
        },
        {
          key: "billing_default_max_tokens",
          label: t("settings.platform.defaultMaxTokens"),
          hint: t("settings.platform.defaultMaxTokensHint"),
          unit: tokens,
        },
        {
          key: "billing_max_output_tokens",
          label: t("settings.platform.maxOutputTokens"),
          hint: t("settings.platform.maxOutputTokensHint"),
          unit: tokens,
        },
        {
          key: "billing_max_input_tokens",
          label: t("settings.platform.maxInputTokens"),
          hint: t("settings.platform.maxInputTokensHint"),
          unit: tokens,
        },
      ],
    },
    {
      title: t("settings.platform.retention"),
      description: t("settings.platform.retentionHint"),
      fields: [
        {
          key: "log_retention_days",
          label: t("settings.platform.logRetention"),
          hint: t("settings.platform.retentionZero"),
          unit: days,
        },
        {
          key: "audit_retention_days",
          label: t("settings.platform.auditRetention"),
          hint: t("settings.platform.retentionZero"),
          unit: days,
        },
      ],
    },
  ]
  return (
    <div className="mx-auto flex w-full max-w-5xl flex-col gap-6">
      <PageHeader
        title={t("nav.settings")}
        description={t("settings.platform.description")}
      />
      <SettingsForm
        level="platform"
        query={query}
        sections={sections}
        readOnlyHint={t("settings.platform.readOnly")}
      />
    </div>
  )
}
