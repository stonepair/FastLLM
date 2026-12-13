//! TypeScript declarations of the admin API types, for
//! `cargo xtask gen-ts`.

use super::error::{ErrorBody, ErrorDetail};
use super::info::Info;
use super::login::{LoginRequest, SetupRequest, SetupState, SignupRequest};
use super::{
    access, account_members, api_keys, groups, invites, logs, me, members, orgs, portal, prices,
    projects, reports, sessions, settings, subscriptions, suppliers, sync_keys, upstreams, users,
    wallet,
};

/// TypeScript declarations for every type the admin API sends or accepts,
/// in the order they are written to `web/src/api/types.ts`.
#[cfg(feature = "ts")]
pub(crate) fn typescript_decls() -> Vec<String> {
    use ts_rs::{Config, TS};

    fn decl<T: TS>(cfg: &Config) -> String {
        let docs = T::docs().unwrap_or_default();
        format!("{docs}export {}", T::decl(cfg))
    }

    // JSON.parse yields `number` for every integer, never `bigint`. Values
    // that can exceed 2^53 must be sent as strings instead.
    let cfg = Config::new().with_large_int("number");
    vec![
        decl::<Info>(&cfg),
        decl::<LoginRequest>(&cfg),
        decl::<SetupState>(&cfg),
        decl::<access::AccessToken>(&cfg),
        decl::<access::CreateAccessTokenRequest>(&cfg),
        decl::<access::CreatedAccessTokenResponse>(&cfg),
        decl::<sessions::LoginSession>(&cfg),
        decl::<SetupRequest>(&cfg),
        decl::<members::Member>(&cfg),
        decl::<members::CreateMemberRequest>(&cfg),
        decl::<members::MemberCandidate>(&cfg),
        decl::<sync_keys::SyncKey>(&cfg),
        decl::<sync_keys::CreatedSyncKey>(&cfg),
        decl::<sync_keys::CreateSyncKeyRequest>(&cfg),
        decl::<sync_keys::UpdateSyncKeyRequest>(&cfg),
        decl::<suppliers::Supplier>(&cfg),
        decl::<suppliers::CreateSupplierRequest>(&cfg),
        decl::<suppliers::UpdateSupplierRequest>(&cfg),
        decl::<suppliers::SupplierUpstreams>(&cfg),
        decl::<suppliers::SupplierGroup>(&cfg),
        decl::<suppliers::SupplierUpstream>(&cfg),
        decl::<suppliers::SyncRequest>(&cfg),
        decl::<subscriptions::Subscription>(&cfg),
        decl::<subscriptions::CreateSubscriptionRequest>(&cfg),
        decl::<subscriptions::UpdateSubscriptionRequest>(&cfg),
        decl::<subscriptions::RunResult>(&cfg),
        decl::<suppliers::SyncResult>(&cfg),
        decl::<suppliers::SyncFailure>(&cfg),
        decl::<crate::sync::feed::FeedGroups>(&cfg),
        decl::<crate::sync::feed::FeedGroup>(&cfg),
        decl::<crate::sync::feed::FeedChanges>(&cfg),
        decl::<crate::sync::feed::FeedUpstream>(&cfg),
        decl::<crate::sync::feed::FeedModel>(&cfg),
        decl::<crate::sync::feed::FeedBrowse>(&cfg),
        decl::<crate::sync::feed::FeedListed>(&cfg),
        decl::<members::UpdateMemberRequest>(&cfg),
        decl::<me::Me>(&cfg),
        decl::<me::UpdateMeRequest>(&cfg),
        decl::<settings::SettingKind>(&cfg),
        decl::<settings::SettingView>(&cfg),
        decl::<settings::Settings>(&cfg),
        decl::<account_members::AccountMember>(&cfg),
        decl::<account_members::CreateAccountMemberRequest>(&cfg),
        decl::<account_members::UpdateAccountMemberRequest>(&cfg),
        decl::<reports::TagView>(&cfg),
        decl::<reports::TagKey>(&cfg),
        decl::<reports::SpendReport>(&cfg),
        decl::<reports::SpendLine>(&cfg),
        decl::<SignupRequest>(&cfg),
        decl::<me::MeMembership>(&cfg),
        decl::<me::MyAccount>(&cfg),
        decl::<me::CreateAccountRequest>(&cfg),
        decl::<invites::Invite>(&cfg),
        decl::<invites::CreateInviteRequest>(&cfg),
        decl::<invites::CreatedInviteResponse>(&cfg),
        decl::<invites::InvitePreview>(&cfg),
        decl::<invites::AcceptInviteRequest>(&cfg),
        decl::<portal::PortalAccount>(&cfg),
        decl::<portal::SuggestedMemberLogin>(&cfg),
        decl::<portal::PortalGroup>(&cfg),
        decl::<portal::PortalModelPrice>(&cfg),
        decl::<wallet::WalletEntry>(&cfg),
        decl::<wallet::CreditCode>(&cfg),
        decl::<wallet::IssuedCreditCode>(&cfg),
        decl::<wallet::IssueCodesRequest>(&cfg),
        decl::<crate::payments::PaymentOrderView>(&cfg),
        decl::<super::payment_operations::PaymentOperationsOrder>(&cfg),
        decl::<super::payment_operations::PaymentOperationsPage>(&cfg),
        decl::<super::payment_operations::PaymentOperationsDetail>(&cfg),
        decl::<super::payment_operations::PaymentCashSummary>(&cfg),
        decl::<crate::payments::OrderList>(&cfg),
        decl::<crate::payments::UsagePassView>(&cfg),
        decl::<crate::payments::SubscriptionView>(&cfg),
        decl::<crate::payments::CreatePaymentOrder>(&cfg),
        decl::<crate::payments::PaymentPackageSelection>(&cfg),
        decl::<super::top_up_packages::TopUpPackageView>(&cfg),
        decl::<super::top_up_packages::TopUpPackageRequest>(&cfg),
        decl::<super::top_up_packages::UpdateTopUpPackageRequest>(&cfg),
        decl::<projects::Project>(&cfg),
        decl::<projects::MetadataEntry>(&cfg),
        decl::<projects::ModelLimitView>(&cfg),
        decl::<projects::ProjectTeam>(&cfg),
        decl::<projects::CreateProjectRequest>(&cfg),
        decl::<projects::UpdateProjectRequest>(&cfg),
        decl::<orgs::Org>(&cfg),
        decl::<orgs::OrgAdmin>(&cfg),
        decl::<orgs::OrgTeam>(&cfg),
        decl::<orgs::MyOrg>(&cfg),
        decl::<orgs::CreateOrgRequest>(&cfg),
        decl::<orgs::UpdateOrgRequest>(&cfg),
        decl::<orgs::AddOrgAdminRequest>(&cfg),
        decl::<orgs::CreateOrgTeamRequest>(&cfg),
        decl::<users::AccountOrg>(&cfg),
        decl::<users::AccountTeam>(&cfg),
        decl::<portal::PortalCreateApiKeyRequest>(&cfg),
        decl::<portal::PortalUpdateApiKeyRequest>(&cfg),
        decl::<upstreams::ProtocolName>(&cfg),
        decl::<upstreams::ProviderName>(&cfg),
        decl::<upstreams::UpstreamModel>(&cfg),
        decl::<upstreams::MissingModel>(&cfg),
        decl::<upstreams::UpstreamKey>(&cfg),
        decl::<upstreams::UpstreamRuntime>(&cfg),
        decl::<upstreams::UpstreamUsage>(&cfg),
        decl::<upstreams::ModelHealth>(&cfg),
        decl::<upstreams::Upstream>(&cfg),
        decl::<upstreams::UpstreamInput>(&cfg),
        decl::<upstreams::BatchUpstreamInput>(&cfg),
        decl::<upstreams::Membership>(&cfg),
        decl::<upstreams::MembershipInput>(&cfg),
        decl::<upstreams::ToggleUpstreamRequest>(&cfg),
        decl::<upstreams::TestModelRequest>(&cfg),
        decl::<upstreams::TestDraftModelRequest>(&cfg),
        decl::<upstreams::ModelTest>(&cfg),
        decl::<upstreams::ModelListing>(&cfg),
        decl::<upstreams::ListedModel>(&cfg),
        decl::<upstreams::ApplyListing>(&cfg),
        decl::<upstreams::ListModelsRequest>(&cfg),
        decl::<api_keys::ApiKeyUsage>(&cfg),
        decl::<api_keys::RateNow>(&cfg),
        decl::<api_keys::ApiKey>(&cfg),
        decl::<api_keys::ApiKeyHolder>(&cfg),
        decl::<api_keys::CreateApiKeyRequest>(&cfg),
        decl::<api_keys::CreatedApiKeyResponse>(&cfg),
        decl::<api_keys::ApiKeySecret>(&cfg),
        decl::<api_keys::UpdateApiKeyRequest>(&cfg),
        decl::<groups::GroupUsage>(&cfg),
        decl::<groups::ModelOrderView>(&cfg),
        decl::<groups::AccountRatio>(&cfg),
        decl::<groups::AccountInput>(&cfg),
        decl::<groups::ModelOrderInput>(&cfg),
        decl::<groups::Group>(&cfg),
        decl::<groups::CreateGroupRequest>(&cfg),
        decl::<groups::UpdateGroupRequest>(&cfg),
        decl::<logs::RequestLog>(&cfg),
        decl::<logs::ModelUsageView>(&cfg),
        decl::<logs::DailyUsageView>(&cfg),
        decl::<logs::DailyUsageReport>(&cfg),
        decl::<logs::LatencyView>(&cfg),
        decl::<logs::ModelUsageReport>(&cfg),
        decl::<logs::UsageReportView>(&cfg),
        decl::<logs::AuditMember>(&cfg),
        decl::<logs::AuditChange>(&cfg),
        decl::<logs::AuditEntryView>(&cfg),
        decl::<logs::LogFacet>(&cfg),
        decl::<logs::LogAccountView>(&cfg),
        decl::<logs::AuditFacet>(&cfg),
        decl::<logs::AuditActorView>(&cfg),
        decl::<users::User>(&cfg),
        decl::<users::AccountAdmin>(&cfg),
        decl::<users::CreateUserRequest>(&cfg),
        decl::<users::NewAccountOwner>(&cfg),
        decl::<users::SuggestedLogin>(&cfg),
        decl::<users::LoginCheck>(&cfg),
        decl::<users::UpdateUserRequest>(&cfg),
        decl::<users::PeriodQuota>(&cfg),
        decl::<users::PeriodName>(&cfg),
        decl::<prices::ModelPrice>(&cfg),
        decl::<prices::PriceSource>(&cfg),
        decl::<prices::PriceCatalog>(&cfg),
        decl::<prices::ModelPriceTier>(&cfg),
        decl::<prices::ModelServiceTierPrice>(&cfg),
        decl::<ErrorBody>(&cfg),
        decl::<ErrorDetail>(&cfg),
    ]
}

#[cfg(all(test, feature = "ts"))]
mod tests {
    use super::*;

    #[test]
    fn large_ints_are_numbers() {
        #[derive(ts_rs::TS)]
        #[allow(dead_code)]
        struct Wide {
            priority: i64,
        }
        let cfg = ts_rs::Config::new().with_large_int("number");
        assert!(<Wide as ts_rs::TS>::decl(&cfg).contains("priority: number"));
        assert!(typescript_decls().iter().all(|d| !d.contains("bigint")));
    }
}
