#![allow(clippy::unwrap_used)]

mod billing;
mod routing;

use std::time::Duration;

use super::{NetworkPool, NetworkStore};
use crate::query::Dialect;
use crate::{
    AccountKind, Device, GatewayStore, GroupRef, MemberRole, NewOwner, Period, Role, Rotation,
    StoreError, UpstreamRef,
};
use crate::{Actor, ApiKeyScope, AuditEntry, AuditQuery, NewUpstream, SettingsScope, Source};
use crate::{
    Imported, ModelLimit, NewInvite, Place, ProjectUpdate, SecretKey, SupplierUpdate,
    SyncKeyUpdate, Tagged,
    groups::{Assignment, OrgAssignment, Visibility},
};
use fastllm_protocol::relay::Protocol;
use fastllm_providers::Provider;
use serde_json::json;

async fn execute_fixture(store: &NetworkStore, sql: &str) {
    match &store.pool {
        NetworkPool::Postgres(pool) => {
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
                .execute(pool)
                .await
                .unwrap();
        }
        NetworkPool::Mysql(pool) => {
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
                .execute(pool)
                .await
                .unwrap();
        }
    }
}

fn upstream_fixture() -> NewUpstream {
    NewUpstream {
        name: "native-snapshot".to_owned(),
        protocol: Protocol::OpenAiChat,
        provider: Provider::Generic,
        base_url: "https://api.example.com".to_owned(),
        proxy: None,
        enabled: true,
        settings: serde_json::Map::new(),
        remark: None,
        models: vec![("native-model".to_owned(), Some("actual-model".to_owned()))],
        key: Some("key-fixture-one".to_owned()),
    }
}

struct Fixture {
    writer: NetworkStore,
    reader: NetworkStore,
    master: SecretKey,
    upstream: NewUpstream,
    upstream_id: i64,
    cleanup: String,
}

impl Fixture {
    async fn open(direct: &str, url: &str) -> Self {
        NetworkStore::migrate(direct).await.unwrap();
        let (writer, reader) = tokio::join!(NetworkStore::open(url), NetworkStore::open(url));
        let writer = writer.unwrap();
        let reader = reader.unwrap();
        let (master, _) = SecretKey::generate().unwrap();
        let dialect = match writer.pool {
            NetworkPool::Postgres(_) => Dialect::Postgres,
            NetworkPool::Mysql(_) => Dialect::Mysql,
        };
        let group_table = dialect.groups_table();
        let setting_key = dialect.setting_key();

        let cleanup = format!(
            "DELETE FROM billing_holds WHERE id IN
                 ('native-settlement', 'native-admit-a', 'native-admit-b', 'native-recover', 'native-duplicate');
             DELETE FROM relay_idempotency WHERE api_key_id = -9101;
             DELETE FROM relay_reconciliation WHERE operation_id IN ('native-recover', 'native-runtime-stale');
             DELETE FROM settlements WHERE id IN ('native-settlement', 'native-conflict', 'native-recover', 'native-runtime-settle', 'native-runtime-stale');
             DELETE FROM request_logs WHERE model IN ('native-snapshot-logged-model', 'native-recovery-model', 'native-retention-model', 'native-log-report');
             DELETE FROM audit_log WHERE object_type IN ('native-retention-fixture', 'native-settings-audit');
             DELETE FROM hourly_usage WHERE model IN ('native-snapshot-logged-model', 'native-recovery-model', 'native-retention-model', 'native-log-report');
             DELETE FROM model_prices WHERE model = 'native-model';
             DELETE FROM platform_settings WHERE {setting_key} IN ('signup', 'time_zone', 'log_retention_days', 'audit_retention_days');
             DELETE FROM api_keys WHERE id BETWEEN -9103 AND -9101 OR name IN
                 ('native-api-key', 'native-api-key-renamed', 'native-project-api-key',
                  'native-grants-key', 'native-grants-race', 'native-grants-denied', 'native-delete-key', 'native-org-key', 'native-project-managed-key');
             DELETE FROM sync_keys WHERE name IN ('native-sync-key', 'native-sync-renamed');
             DELETE FROM {group_table} WHERE id BETWEEN -9102 AND -9100
                 OR name IN ('native-routing-work', 'native-routing-renamed', 'native-grants', 'native-grants-public',
                             'native-delete-group', 'native-delete-settings-race', 'native-org-group', 'native-org-direct', 'native-sync-feed', 'native-sync-key-scope', 'native-subscription');
             DELETE FROM projects WHERE id = -9100 OR name IN
                 ('native-project-managed', 'native-project-race', 'Native-Project-Race', 'native-project-self');
             DELETE FROM members WHERE account_id = -9100;
             DELETE FROM identities WHERE id = -9100 OR username = 'native-identity-peer';
             DELETE FROM users WHERE id IN (-9104, -9100) OR name = 'native-key-port-owner';
             UPDATE users SET org_id = NULL WHERE name IN ('native-org-team', 'native-project-team', 'native-project-founder');
             DELETE FROM organizations WHERE id = -9100 OR lower(name) IN
                 ('native-org-a', 'native-org-b', 'native-org-race', 'native-org-renamed', 'native-org-rollback', 'native-project-org');
             DELETE FROM users WHERE name IN ('native-org-team', 'native-org-owner', 'native-org-team-owner', 'native-project-team', 'native-project-founder', 'native-invite-team', 'native-invite-alice', 'native-invite-bob', 'native-runtime-account', 'native-report%_account');
             DELETE FROM identities WHERE username IN ('native-org-owner', 'native-org-team-owner', 'native-invite-alice', 'native-invite-bob', 'native-invite-rejected');
             DELETE FROM upstreams WHERE name IN ('native-snapshot', 'native-sync-%_literal', 'native-snapshot-native-supplier', 'native-subscription-upstream');
             DELETE FROM suppliers WHERE name IN ('native-supplier', 'native-supplier-peer', 'native-supplier-renamed', 'native-subscription');",
        );
        execute_fixture(&writer, &cleanup).await;
        let upstream = upstream_fixture();
        let upstream_id = writer.upsert_upstream(&upstream, &master).await.unwrap();
        let hash = |bytes: &str| {
            let value = bytes.repeat(32);
            if matches!(dialect, Dialect::Postgres) {
                format!("decode('{value}', 'hex')")
            } else {
                format!("UNHEX('{value}')")
            }
        };
        let active = hash("11");
        let expired = hash("22");
        let disabled = hash("33");
        let sql = format!(
            "INSERT INTO organizations (id, name) VALUES (-9100, 'native-snapshot-org');
             INSERT INTO users (id, name, rpm_limit) VALUES (-9100, 'native-snapshot-user', 9);
             INSERT INTO identities (id, username, password_hash)
                 VALUES (-9100, 'native-snapshot-member', 'fixture');
             INSERT INTO members (id, identity_id, account_id, role)
                 VALUES (-9100, -9100, -9100, 'owner');
             INSERT INTO projects (id, org_id, name, tpm_limit)
                 VALUES (-9100, -9100, 'native-snapshot-project', 50);
             INSERT INTO project_models (project_id, model) VALUES (-9100, 'native-model');
             INSERT INTO project_model_limits (project_id, model, tpm_limit)
                 VALUES (-9100, 'native-model', 25);
             INSERT INTO {group_table} (id, uid, name)
                 VALUES (-9100, 'b0469744-e7d3-4313-bdfa-33d74389e773', 'native-snapshot-group'),
                        (-9101, 'b0469744-e7d3-4313-bdfa-33d74389e774', 'native-api-public'),
                        (-9102, 'b0469744-e7d3-4313-bdfa-33d74389e775', 'native-api-private');
             UPDATE {group_table} SET visibility = 'public' WHERE id = -9101;
             INSERT INTO account_groups (account_id, group_id) VALUES (-9100, -9100);
             INSERT INTO project_teams (project_id, account_id) VALUES (-9100, -9100);
             INSERT INTO group_members (group_id, upstream_id, priority, weight)
                 VALUES (-9100, {upstream_id}, 4, 6);
             INSERT INTO group_model_order (group_id, model, upstream_id, priority, weight)
                 VALUES (-9100, 'native-model', {upstream_id}, 7, 3);
             INSERT INTO group_disabled_models (group_id, model) VALUES (-9100, 'other-model');
             INSERT INTO api_keys (id, name, token_hash, hint, scope, user_id, project_id,
                                   rpm_limit, expires_at, enabled) VALUES
                 (-9101, 'native-active', {active}, 'active', 'groups', -9100, -9100, 4, NULL, TRUE),
                 (-9102, 'native-expired', {expired}, 'expired', 'groups', -9100, NULL, NULL, 1, TRUE),
                 (-9103, 'native-disabled', {disabled}, 'disabled', 'groups', -9100, NULL, NULL, NULL, FALSE);
             INSERT INTO api_key_groups (api_key_id, group_id) VALUES (-9101, -9100);
             INSERT INTO model_prices (model, input, output) VALUES ('native-model', 200, 300);
             INSERT INTO model_service_tiers (model, tier, input, output)
                 VALUES ('native-model', 'flex', 100, 150);
             INSERT INTO model_price_tiers (model, service_tier, above_tokens, input, output)
                 VALUES ('native-model', 'flex', 8192, 150, 200);",
        );
        execute_fixture(&writer, &sql).await;
        Self {
            writer,
            reader,
            master,
            upstream,
            upstream_id,
            cleanup,
        }
    }

    async fn cleanup(&self) {
        execute_fixture(&self.writer, &self.cleanup).await;
    }
}

async fn exercise_routing_and_access(direct: &str, url: &str) {
    let fixture = Fixture::open(direct, url).await;
    let Fixture {
        writer,
        reader,
        master,
        upstream_id,
        ..
    } = &fixture;
    let upstream_id = *upstream_id;
    let mut upstream = fixture.upstream.clone();
    let versions = reader.runtime_versions(true).await.unwrap();
    routing::check_routing_groups(
        &GatewayStore::Network(writer.clone(), master.clone()),
        &GatewayStore::Network(reader.clone(), master.clone()),
        upstream_id,
    )
    .await;
    routing::check_group_grants(writer, reader, master).await;
    routing::check_group_delete(writer, reader, master, upstream_id).await;
    check_organizations(writer, reader, master).await;
    check_project_management(writer, reader, master).await;
    let team = check_invites(writer, reader).await;
    check_tags(writer, reader, team, upstream_id).await;
    let feed_group = Box::pin(check_sync_keys(writer, reader)).await;
    Box::pin(check_sync_feed(
        writer,
        reader,
        master,
        feed_group,
        upstream_id,
    ))
    .await;
    Box::pin(check_suppliers(writer, reader, master, upstream_id)).await;
    Box::pin(check_subscriptions(writer, reader, master, upstream_id)).await;
    check_api_key_management(writer, reader, master).await;
    check_settings(writer, reader).await;
    check_audit(writer, reader).await;
    check_admin_credentials(writer, reader).await;
    check_identities(writer, reader).await;
    check_accounts_and_members(writer, reader).await;
    Box::pin(check_account_edit(writer, reader, master)).await;
    let changed = reader.runtime_versions(true).await.unwrap();
    assert!(changed.0 > versions.0 && changed.1 > versions.1);

    let auth = reader.auth_snapshot().await.unwrap();
    let api_key = auth.api_keys.iter().find(|key| key.id == -9101).unwrap();
    assert_eq!(api_key.hash, [0x11; 32]);
    assert_eq!(api_key.rpm_limit, Some(4));
    assert_eq!(api_key.account.unwrap().rpm_limit, Some(9));
    assert_eq!(api_key.scope, ApiKeyScope::Groups(vec![-9100]));
    assert_eq!(api_key.project, Some(-9100));
    assert!(
        !auth
            .api_keys
            .iter()
            .any(|key| matches!(key.id, -9103 | -9102))
    );
    let project = auth.projects.iter().find(|p| p.id == -9100).unwrap();
    assert_eq!(project.tpm_limit, Some(50));
    assert_eq!(project.models, ["native-model"]);
    assert_eq!(project.model_limits[0].tpm_limit, Some(25));
    assert!(auth.platform.bool("signup"));

    let routing = reader.routing_snapshot(master).await.unwrap();
    let loaded = routing
        .upstreams
        .iter()
        .find(|u| u.id == upstream_id)
        .unwrap();
    assert_eq!(
        loaded.models[0].upstream_model.as_deref(),
        Some("actual-model")
    );
    assert_eq!(
        routing.memberships[&upstream_id],
        [(
            -9100,
            Place {
                priority: 4,
                weight: 6
            }
        )]
    );
    assert!(routing.model_orders.iter().any(|order| order.group == -9100
        && order.model == "native-model"
        && order.upstreams[0].upstream == upstream_id
        && order.upstreams[0].place
            == (Place {
                priority: 7,
                weight: 3
            })));
    assert!(
        routing
            .disabled_models
            .contains(&(-9100, "other-model".to_owned()))
    );
    let credential = loaded.key.as_ref().unwrap();
    assert_eq!(credential.secret, "key-fixture-one");

    assert_eq!(
        writer.upsert_upstream(&upstream, master).await.unwrap(),
        upstream_id
    );
    let unchanged = reader.routing_snapshot(master).await.unwrap();
    assert_eq!(
        unchanged
            .upstreams
            .iter()
            .find(|u| u.id == upstream_id)
            .unwrap()
            .key
            .as_ref()
            .unwrap()
            .id,
        credential.id
    );
    upstream.key = Some("key-fixture-two".to_owned());
    assert_eq!(
        writer.upsert_upstream(&upstream, master).await.unwrap(),
        upstream_id
    );
    let rotated = reader.routing_snapshot(master).await.unwrap();
    let rotated = rotated
        .upstreams
        .iter()
        .find(|u| u.id == upstream_id)
        .unwrap();
    assert_eq!(rotated.sid, loaded.sid);
    assert_eq!(rotated.key.as_ref().unwrap().secret, "key-fixture-two");
    assert_ne!(rotated.key.as_ref().unwrap().id, credential.id);

    Box::pin(check_upstream_management(writer, reader, master)).await;
    Box::pin(check_upstream_management(writer, reader, master)).await;
    fixture.cleanup().await;
}

async fn check_organizations(writer: &NetworkStore, reader: &NetworkStore, master: &SecretKey) {
    let orgs = writer.orgs();
    let remote = reader.orgs();
    let owner = orgs
        .create(
            "native-org-a",
            Some(" note "),
            NewOwner::New {
                username: "native-org-owner",
                display_name: Some("Admin"),
                password_hash: "fixture",
            },
        )
        .await
        .unwrap();
    let identity = remote.admins(owner.id).await.unwrap()[0].identity_id;
    assert_eq!(
        remote.get(owner.id).await.unwrap().remark.as_deref(),
        Some("note")
    );
    assert!(owner.sid.starts_with("org_"));
    assert_eq!(owner.admins, 1);
    assert!(remote.is_admin(identity, owner.id).await.unwrap());
    assert_eq!(
        remote.run_by(identity).await.unwrap().as_slice(),
        std::slice::from_ref(&owner)
    );
    assert_eq!(
        reader
            .memberships()
            .of_identity(identity)
            .await
            .unwrap()
            .len(),
        1
    );

    let existing = NewOwner::Existing(identity);
    let (first, second) = tokio::join!(
        orgs.create("native-org-race", None, existing),
        remote.create("Native-Org-Race", None, existing),
    );
    let race = match (first, second) {
        (Ok(org), Err(StoreError::Invalid(_))) | (Err(StoreError::Invalid(_)), Ok(org)) => org,
        other => panic!("unexpected duplicate organization result: {other:?}"),
    };
    remote.delete(race.id).await.unwrap();
    assert!(matches!(
        orgs.create("native-org-rollback", None, NewOwner::Existing(-9999))
            .await,
        Err(StoreError::NotFound(_)),
    ));
    assert!(
        !remote
            .list()
            .await
            .unwrap()
            .iter()
            .any(|row| row.name == "native-org-rollback")
    );

    let target = remote
        .create("native-org-b", None, existing)
        .await
        .unwrap()
        .id;
    let renamed = orgs
        .update(target, Some("native-org-renamed"), Some(Some(" note ")))
        .await
        .unwrap();
    assert_eq!(renamed.remark.as_deref(), Some("note"));
    assert!(
        orgs.update(target, None, Some(None))
            .await
            .unwrap()
            .remark
            .is_none()
    );
    assert!(matches!(
        remote.add_admin(target, existing).await,
        Err(StoreError::Invalid(_))
    ));

    let team = orgs
        .create_team(
            owner.id,
            "native-org-team",
            NewOwner::New {
                username: "native-org-team-owner",
                display_name: None,
                password_hash: "fixture",
            },
        )
        .await
        .unwrap();
    let team_owner = reader.memberships().list(Some(team)).await.unwrap()[0].identity_id;
    assert_eq!(
        reader
            .memberships()
            .of_identity(team_owner)
            .await
            .unwrap()
            .len(),
        2
    );
    assert_eq!(remote.of_account(team).await.unwrap(), Some(owner.id));
    assert_eq!(remote.teams(owner.id).await.unwrap(), [team]);
    assert_eq!(
        remote.of_identity(team_owner).await.unwrap()[0].id,
        owner.id
    );
    execute_fixture(
        writer,
        &format!(
            "UPDATE organizations SET founding_team_id = {team} WHERE id = {}",
            owner.id
        ),
    )
    .await;
    assert!(remote.get(owner.id).await.unwrap().self_service);
    assert!(
        remote
            .admins(owner.id)
            .await
            .unwrap()
            .iter()
            .any(|admin| admin.identity_id == team_owner && admin.inherited)
    );

    let groups = writer.routing_groups();
    let shared = groups.create("native-org-group", None).await.unwrap();
    let direct = groups.create("native-org-direct", None).await.unwrap();
    let shared_group = GroupRef::Id(shared);
    groups
        .set_visibility(&shared_group, Visibility::Public)
        .await
        .unwrap();
    groups
        .set_grants(
            &GroupRef::Id(shared),
            None,
            Some(&[OrgAssignment {
                org: owner.id,
                price_ratio: None,
            }]),
        )
        .await
        .unwrap();
    groups
        .set_grants(&GroupRef::Id(direct), Some(&[Assignment::of(team)]), None)
        .await
        .unwrap();
    let keys = writer.api_keys(master);
    let key = keys
        .create_scoped(
            "native-org-key",
            None,
            &ApiKeyScope::Groups(vec![shared, direct]),
            team,
        )
        .await
        .unwrap()
        .record
        .id;
    let scope = SettingsScope::Account(team);
    writer
        .settings()
        .set(
            scope,
            &[(
                "default_api_key_groups".into(),
                Some(json!([shared, direct])),
            )],
        )
        .await
        .unwrap();
    let before = reader.runtime_versions(true).await.unwrap().0;

    let remote_groups = reader.routing_groups();
    let (moved, privatized) = tokio::join!(
        orgs.set_team_org(team, Some(target)),
        remote_groups.set_visibility(&shared_group, Visibility::Private),
    );
    moved.unwrap();
    privatized.unwrap();
    assert!(reader.runtime_versions(true).await.unwrap().0 > before);
    assert!(matches!(
        remote.remove_team(owner.id, team).await,
        Err(StoreError::NotFound(_))
    ));
    assert!(!remote.is_admin(team_owner, owner.id).await.unwrap());
    let remote_keys = reader.api_keys(master);
    let record = remote_keys
        .list()
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.id == key)
        .unwrap();
    assert_eq!(record.scope, ApiKeyScope::Groups(vec![direct]));
    assert_eq!(
        reader
            .settings()
            .values(scope)
            .await
            .unwrap()
            .ids("default_api_key_groups"),
        [direct]
    );

    orgs.remove_admin(target, identity).await.unwrap();
    groups
        .set_grants(
            &GroupRef::Id(shared),
            None,
            Some(&[OrgAssignment {
                org: target,
                price_ratio: None,
            }]),
        )
        .await
        .unwrap();
    keys.set_scope(key, &ApiKeyScope::Groups(vec![shared, direct]))
        .await
        .unwrap();
    remote.delete(target).await.unwrap();
    assert_eq!(orgs.of_account(team).await.unwrap(), None);
    assert!(matches!(
        orgs.get(target).await,
        Err(StoreError::NotFound(_))
    ));
    assert_eq!(
        reader.memberships().list(Some(team)).await.unwrap()[0].identity_id,
        team_owner
    );
    assert_eq!(
        remote_keys
            .list()
            .await
            .unwrap()
            .into_iter()
            .find(|row| row.id == key)
            .unwrap()
            .scope,
        ApiKeyScope::Groups(vec![direct])
    );
    orgs.delete(owner.id).await.unwrap();
}

async fn check_project_management(
    writer: &NetworkStore,
    reader: &NetworkStore,
    master: &SecretKey,
) {
    let projects = writer.projects();
    let remote = reader.projects();
    let owner = NewOwner::Existing(-9100);
    let team = writer
        .orgs()
        .create_team(-9100, "native-project-team", owner)
        .await
        .unwrap();
    let founder = writer
        .memberships()
        .create_account_with_owner(
            "native-project-founder",
            Role::User,
            AccountKind::Team,
            owner,
        )
        .await
        .unwrap()
        .account_id;
    let (self_service, created) = projects
        .create_for_team(
            founder,
            -9100,
            Some("native-project-org"),
            "native-project-self",
            &ProjectUpdate::default(),
        )
        .await
        .unwrap();
    assert!(created);
    assert!(
        reader
            .orgs()
            .get(self_service.org_id)
            .await
            .unwrap()
            .self_service
    );
    assert_eq!(
        remote.of_team(founder).await.unwrap()[0].id,
        self_service.id
    );
    assert!(matches!(
        projects
            .create_for_team(team, -9100, None, "not-an-admin", &ProjectUpdate::default())
            .await,
        Err(StoreError::NotFound(_)),
    ));
    let empty = ProjectUpdate::default();
    let (first, second) = tokio::join!(
        projects.create(-9100, "native-project-race", &empty),
        remote.create(-9100, "Native-Project-Race", &empty),
    );
    let winner = match (first, second) {
        (Ok(project), Err(StoreError::Invalid(_))) | (Err(StoreError::Invalid(_)), Ok(project)) => {
            project
        }
        other => panic!("unexpected duplicate project result: {other:?}"),
    };
    remote.delete(winner.id).await.unwrap();

    let model_limit = ModelLimit {
        model: "native-model".into(),
        rpm_limit: Some(12),
        tpm_limit: None,
    };
    let settings = ProjectUpdate {
        description: Some(Some(" note ".into())),
        metadata: Some(vec![("owner".into(), "platform".into())]),
        quota: Some(Some(1_000)),
        period: Some(Some((Period::Month, 800))),
        rpm_limit: Some(Some(24)),
        tpm_limit: Some(Some(600)),
        models: Some(vec![" native-model ".into(), "native-model".into()]),
        model_limits: Some(vec![model_limit.clone()]),
        ..ProjectUpdate::default()
    };
    let revision = reader.runtime_versions(true).await.unwrap().0;
    let project = projects
        .create(-9100, "native-project-managed", &settings)
        .await
        .unwrap();
    let id = project.id;
    assert!(project.sid.starts_with("prj_"));
    assert_eq!(project.description.as_deref(), Some("note"));
    assert_eq!(project.quota.total, Some(1_000));
    assert_eq!(project.models, ["native-model"]);
    assert_eq!(
        project.model_limits.as_slice(),
        std::slice::from_ref(&model_limit)
    );
    assert_eq!(remote.get(id).await.unwrap(), project);
    assert!(reader.runtime_versions(true).await.unwrap().0 > revision);
    let relay = reader.auth_snapshot().await.unwrap();
    let limits = relay
        .projects
        .iter()
        .find(|project| project.id == id)
        .unwrap();
    assert_eq!(limits.rpm_limit, Some(24));
    assert_eq!(limits.tpm_limit, Some(600));
    assert_eq!(limits.models, ["native-model"]);

    assert!(matches!(
        remote
            .update(
                id,
                &ProjectUpdate {
                    enabled: Some(false),
                    model_limits: Some(vec![model_limit.clone(), model_limit]),
                    ..ProjectUpdate::default()
                }
            )
            .await,
        Err(StoreError::Invalid(_))
    ));
    assert_eq!(remote.get(id).await.unwrap(), project);
    execute_fixture(
        writer,
        &format!("UPDATE projects SET period_spent = 35, period_start = 70 WHERE id = {id}"),
    )
    .await;
    let same_period = projects
        .update(
            id,
            &ProjectUpdate {
                period: Some(Some((Period::Month, 700))),
                ..ProjectUpdate::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (
            same_period.quota.period_spent,
            same_period.quota.period_start
        ),
        (35, 70)
    );
    let changed_period = projects
        .update(
            id,
            &ProjectUpdate {
                period: Some(Some((Period::Day, 100))),
                ..ProjectUpdate::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (
            changed_period.quota.period_spent,
            changed_period.quota.period_start
        ),
        (0, 0)
    );

    assert!(matches!(
        remote.add_team(id, founder).await,
        Err(StoreError::Invalid(_))
    ));
    let (a, b) = tokio::join!(projects.add_team(id, team), remote.add_team(id, team));
    a.unwrap();
    b.unwrap();
    assert_eq!(remote.of_team(team).await.unwrap()[0].teams, [team]);
    let keys = writer.api_keys(master);
    let key = keys
        .create_scoped(
            "native-project-managed-key",
            None,
            &ApiKeyScope::Groups(vec![-9101]),
            team,
        )
        .await
        .unwrap()
        .record
        .id;
    keys.set_project(key, id).await.unwrap();
    assert!(matches!(
        remote.delete(id).await,
        Err(StoreError::Invalid(_))
    ));
    remote.remove_team(id, team).await.unwrap();
    assert!(remote.of_team(team).await.unwrap().is_empty());
    assert!(matches!(
        projects.delete(id).await,
        Err(StoreError::Invalid(_))
    ));
    keys.delete(key).await.unwrap();
    projects.delete(id).await.unwrap();
    assert!(matches!(remote.get(id).await, Err(StoreError::NotFound(_))));

    remote.delete(self_service.id).await.unwrap();
    writer.orgs().delete(self_service.org_id).await.unwrap();
}

async fn check_invites(writer: &NetworkStore, reader: &NetworkStore) -> i64 {
    let team = writer
        .orgs()
        .create_team(-9100, "native-invite-team", NewOwner::Existing(-9100))
        .await
        .unwrap();
    let owner = reader.memberships().list(Some(team)).await.unwrap()[0].id;
    let invites = writer.invites();
    let remote = reader.invites();
    let offer = NewInvite {
        account: team,
        invited_by: Some(owner),
        role: MemberRole::Viewer,
        quota: Some(900),
        period_quota: Some((Period::Day, 100)),
        ttl_secs: 3600,
    };
    let invite = invites.create(&offer).await.unwrap();
    assert_eq!(
        remote.peek(&invite.code).await.unwrap(),
        (
            invite.record.clone(),
            "native-invite-team".into(),
            AccountKind::Team
        )
    );

    // A failed membership write rolls back the claim.
    assert!(matches!(
        remote.accept(&invite.code, -9100).await,
        Err(StoreError::Invalid(_))
    ));
    assert!(invites.peek(&invite.code).await.is_ok());

    let (first, second) = tokio::join!(
        Box::pin(invites.accept_new(&invite.code, "native-invite-alice", None, "fixture")),
        Box::pin(remote.accept_new(&invite.code, "native-invite-bob", None, "fixture")),
    );
    let ((identity, member), rejected) = match (first, second) {
        (Ok(joined), Err(StoreError::NotFound(_))) => (joined, "native-invite-bob"),
        (Err(StoreError::NotFound(_)), Ok(joined)) => (joined, "native-invite-alice"),
        other => panic!("unexpected concurrent invite results: {other:?}"),
    };
    assert!(
        reader
            .identities()
            .identity_by_name(rejected)
            .await
            .unwrap()
            .is_none()
    );
    let memberships = reader.memberships().of_identity(identity).await.unwrap();
    assert_eq!(memberships.len(), 2);
    assert!(
        memberships
            .iter()
            .any(|row| row.kind == AccountKind::Personal && row.role == MemberRole::Owner)
    );
    let record = memberships.iter().find(|row| row.id == member).unwrap();
    assert_eq!(record.role, MemberRole::Viewer);
    assert_eq!(record.quota.total, Some(900));
    assert_eq!(record.quota.period, Some((Period::Day, 100)));
    let used = remote.list(team).await.unwrap().pop().unwrap();
    assert_eq!(used.used_by, Some(identity));
    assert!(used.used_at.is_some());
    assert!(remote.revoke(team, used.id).await.is_err());
    assert!(remote.peek(&invite.code).await.is_err());

    let revoked = invites.create(&offer).await.unwrap();
    remote.revoke(team, revoked.record.id).await.unwrap();
    assert!(matches!(
        invites
            .accept_new(&revoked.code, "native-invite-rejected", None, "fixture")
            .await,
        Err(StoreError::NotFound(_))
    ));
    assert!(
        reader
            .identities()
            .identity_by_name("native-invite-rejected")
            .await
            .unwrap()
            .is_none()
    );
    let expired = invites
        .create(&NewInvite {
            ttl_secs: -1,
            ..offer
        })
        .await
        .unwrap();
    assert!(matches!(
        remote.peek(&expired.code).await,
        Err(StoreError::NotFound(_))
    ));

    team
}

async fn check_tags(writer: &NetworkStore, reader: &NetworkStore, team: i64, upstream: i64) {
    let left = writer.tags();
    let right = reader.tags();
    let (a, b) = tokio::join!(
        left.set(
            Tagged::Account,
            team,
            [("dept".into(), "engineering".into())]
        ),
        right.set(Tagged::Account, team, [("region".into(), "global".into())]),
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    let visible = right
        .all(Tagged::Account)
        .await
        .unwrap()
        .remove(&team)
        .unwrap();
    assert!(visible == a || visible == b);
    let tags = left
        .set(
            Tagged::Upstream,
            upstream,
            [
                ("Region".into(), "global".into()),
                ("class".into(), "shared".into()),
            ],
        )
        .await
        .unwrap();
    assert_eq!(right.all(Tagged::Upstream).await.unwrap()[&upstream], tags);
    assert!(matches!(
        right
            .set(
                Tagged::Upstream,
                upstream,
                [("a".into(), "1".into()), ("A".into(), "2".into())]
            )
            .await,
        Err(StoreError::Invalid(_)),
    ));
    left.set(Tagged::Upstream, upstream, []).await.unwrap();
    assert!(
        !right
            .all(Tagged::Upstream)
            .await
            .unwrap()
            .contains_key(&upstream)
    );
}

async fn check_sync_keys(writer: &NetworkStore, reader: &NetworkStore) -> i64 {
    let groups = writer.routing_groups();
    let group = groups.create("native-sync-feed", None).await.unwrap();
    let keys = writer.sync_keys();
    let remote = reader.sync_keys();
    assert!(matches!(
        keys.create("native-sync-key", &[group, -9999], None).await,
        Err(StoreError::NotFound(_)),
    ));
    assert!(
        !remote
            .list()
            .await
            .unwrap()
            .iter()
            .any(|row| row.name == "native-sync-key")
    );
    let expiry = fastllm_core::clock::unix_secs() + 900;
    let created = keys
        .create("native-sync-key", &[group, -9100, group], Some(expiry))
        .await
        .unwrap();
    let id = created.record.id;
    assert!(created.record.sid.starts_with("syn_"));
    assert_eq!(created.record.groups, [-9100, group]);
    assert_eq!(created.record.expires_at, Some(expiry));
    assert_eq!(remote.get(id).await.unwrap(), created.record);
    for _ in 0..2 {
        let auth = remote.authenticate(&created.key).await.unwrap().unwrap();
        assert_eq!(auth.groups, [-9100, group]);
        assert!(auth.last_used_at.is_some());
    }
    assert!(
        remote
            .authenticate("fl-sync-unknown")
            .await
            .unwrap()
            .is_none()
    );
    let invalid = SyncKeyUpdate {
        name: Some("native-sync-renamed".into()),
        groups: Some(vec![-9999]),
        ..SyncKeyUpdate::default()
    };
    assert!(matches!(
        keys.update(id, &invalid).await,
        Err(StoreError::NotFound(_))
    ));
    let row = remote.get(id).await.unwrap();
    assert_eq!(row.name, "native-sync-key");
    assert_eq!(row.groups, [-9100, group]);
    assert!(matches!(
        keys.update(
            id,
            &SyncKeyUpdate {
                expires_at: Some(Some(1)),
                ..SyncKeyUpdate::default()
            }
        )
        .await,
        Err(StoreError::Invalid(_)),
    ));
    keys.update(
        id,
        &SyncKeyUpdate {
            enabled: Some(false),
            ..SyncKeyUpdate::default()
        },
    )
    .await
    .unwrap();
    assert!(remote.authenticate(&created.key).await.unwrap().is_none());
    keys.update(
        id,
        &SyncKeyUpdate {
            enabled: Some(true),
            groups: Some(vec![group]),
            expires_at: Some(None),
            ..SyncKeyUpdate::default()
        },
    )
    .await
    .unwrap();
    let auth = remote.authenticate(&created.key).await.unwrap().unwrap();
    assert_eq!(auth.groups, [group]);
    assert_eq!(auth.expires_at, None);
    let allowed = reader.sync_feed().groups(&auth.groups).await.unwrap();
    assert_eq!(
        allowed.iter().map(|group| group.id).collect::<Vec<_>>(),
        [group]
    );

    let temporary = groups.create("native-sync-key-scope", None).await.unwrap();
    let key = keys
        .create("native-sync-key", &[temporary], None)
        .await
        .unwrap();
    groups
        .delete(&GroupRef::Id(temporary), false)
        .await
        .unwrap();
    assert!(
        remote
            .authenticate(&key.key)
            .await
            .unwrap()
            .unwrap()
            .groups
            .is_empty()
    );
    remote.delete(key.record.id).await.unwrap();

    keys.delete(id).await.unwrap();
    assert!(remote.authenticate(&created.key).await.unwrap().is_none());
    group
}

async fn check_sync_feed(
    writer: &NetworkStore,
    reader: &NetworkStore,
    master: &SecretKey,
    group: i64,
    upstream: i64,
) {
    let groups = writer.routing_groups();
    let remote = reader.sync_feed();
    let mut other = NewUpstream {
        name: "native-sync-%_literal".into(),
        protocol: Protocol::OpenAiChat,
        provider: Provider::Generic,
        base_url: "https://sync.example.com".to_owned(),
        proxy: None,
        enabled: true,
        remark: None,
        settings: serde_json::Map::new(),
        models: vec![("native-model".into(), None)],
        key: Some("fixture".into()),
    };
    let second = writer.upsert_upstream(&other, master).await.unwrap();
    let uid = reader
        .routing_snapshot(master)
        .await
        .unwrap()
        .upstreams
        .into_iter()
        .find(|record| record.id == second)
        .unwrap()
        .uid;
    groups
        .join(group, upstream, crate::DEFAULT_PLACE)
        .await
        .unwrap();
    groups
        .join(group, second, crate::DEFAULT_PLACE)
        .await
        .unwrap();
    let first = remote.changes(group, 0, 1).await.unwrap();
    assert_eq!(first.upstreams, [upstream]);
    assert!(first.more);
    let next = remote.changes(group, first.next, 1).await.unwrap();
    assert_eq!(next.upstreams, [second]);
    assert!(!next.more && next.next > first.next);
    assert_eq!(remote.groups(&[group]).await.unwrap()[0].upstreams, 2);
    let found = remote.browse(group, Some("%_LITERAL"), 0, 1).await.unwrap();
    assert_eq!((found.total, found.upstreams), (1, vec![second]));
    let beyond = remote.browse(group, None, 99, 1).await.unwrap();
    assert_eq!((beyond.total, beyond.upstreams), (2, vec![]));
    assert_eq!(
        remote
            .lookup(&[group], std::slice::from_ref(&uid))
            .await
            .unwrap(),
        [second]
    );
    assert!(
        remote
            .lookup(&[-9100], std::slice::from_ref(&uid))
            .await
            .unwrap()
            .is_empty()
    );

    groups
        .remove_upstream(&GroupRef::Id(group), &UpstreamRef::Id(second))
        .await
        .unwrap();
    let removed = remote.changes(group, next.next, 10).await.unwrap();
    assert_eq!(removed.removed, [(uid.clone(), removed.next)]);
    assert!(
        remote
            .lookup(&[group], std::slice::from_ref(&uid))
            .await
            .unwrap()
            .is_empty()
    );

    execute_fixture(
        writer,
        &format!("UPDATE sync_tombstones SET at = 1 WHERE group_id = {group}"),
    )
    .await;
    assert!(remote.prune().await.unwrap() > 0);
    assert!(
        remote
            .changes(group, next.next, 10)
            .await
            .unwrap()
            .removed
            .is_empty()
    );

    groups
        .join(group, second, crate::DEFAULT_PLACE)
        .await
        .unwrap();
    let restored = remote.changes(group, removed.next, 10).await.unwrap();
    assert_eq!(restored.upstreams, [second]);
    assert!(restored.removed.is_empty());
    other.enabled = false;
    assert_eq!(
        writer.upsert_upstream(&other, master).await.unwrap(),
        second
    );
    let stopped = remote.changes(group, restored.next, 10).await.unwrap();
    assert_eq!(stopped.removed, [(uid, stopped.next)]);
    assert_eq!(remote.groups(&[group]).await.unwrap()[0].upstreams, 1);
    groups.delete(&GroupRef::Id(group), false).await.unwrap();
    execute_fixture(
        writer,
        &format!("DELETE FROM upstreams WHERE id = {second}"),
    )
    .await;
}

async fn check_suppliers(
    writer: &NetworkStore,
    reader: &NetworkStore,
    master: &SecretKey,
    upstream: i64,
) {
    let registry = writer.suppliers(master);
    let remote = reader.suppliers(master);
    let supplier = registry
        .create(
            "native-supplier",
            "https://supplier.example.com/sub/",
            "fl-sync-original",
        )
        .await
        .unwrap();
    let peer = remote
        .create(
            "native-supplier-peer",
            "https://peer.example.com",
            "fl-sync-peer",
        )
        .await
        .unwrap();
    let id = supplier.id;
    assert!(supplier.sid.starts_with("sup_"));
    assert_eq!(supplier.base_url, "https://supplier.example.com/sub");
    assert_eq!(remote.key_of(id).await.unwrap(), "fl-sync-original");
    assert_eq!(remote.get(id).await.unwrap(), supplier);
    assert!(matches!(
        registry
            .create(
                "Native-Supplier",
                "https://duplicate.example.com",
                "fl-sync-other"
            )
            .await,
        Err(StoreError::Invalid(_))
    ));
    let (wrong, _) = SecretKey::generate().unwrap();
    assert!(matches!(
        reader.suppliers(&wrong).key_of(id).await,
        Err(StoreError::Secret { .. })
    ));
    registry
        .note_read(id, Some("temporarily unavailable"))
        .await
        .unwrap();
    assert!(remote.get(id).await.unwrap().last_error.is_some());
    let renamed = remote
        .update(
            id,
            &SupplierUpdate {
                name: Some("native-supplier-renamed".into()),
                key: Some("fl-sync-rotated".into()),
                ..SupplierUpdate::default()
            },
        )
        .await
        .unwrap();
    assert!(renamed.last_error.is_none());
    assert_eq!(registry.key_of(id).await.unwrap(), "fl-sync-rotated");
    remote.note_read(id, None).await.unwrap();
    assert!(registry.get(id).await.unwrap().last_synced_at.is_some());
    assert!(
        registry
            .list()
            .await
            .unwrap()
            .iter()
            .any(|row| row.id == peer.id)
    );

    let uid = uuid::Uuid::now_v7().to_string();
    let local_uid = reader
        .routing_snapshot(master)
        .await
        .unwrap()
        .upstreams
        .into_iter()
        .find(|row| row.id == upstream)
        .unwrap()
        .uid;
    let mut config = NewUpstream {
        name: "native-snapshot".into(),
        protocol: Protocol::OpenAiChat,
        provider: Provider::Generic,
        base_url: "https://supplier-upstream.example.com".into(),
        proxy: None,
        enabled: true,
        remark: None,
        settings: serde_json::Map::new(),
        models: vec![("native-model".into(), Some("actual-remote".into()))],
        key: Some("fixture-key".into()),
    };
    config.settings.insert("max_concurrency".into(), json!(4));
    assert!(matches!(
        writer
            .import_upstream(id, "native-supplier", &local_uid, &config, master)
            .await,
        Err(StoreError::Invalid(_))
    ));
    let (first, second) = tokio::join!(
        Box::pin(writer.import_upstream(id, "native-supplier", &uid, &config, master)),
        Box::pin(reader.import_upstream(id, "native-supplier", &uid, &config, master)),
    );
    let imported = match (first.unwrap(), second.unwrap()) {
        (Imported::Created(id), Imported::Unchanged(other))
        | (Imported::Unchanged(other), Imported::Created(id))
            if id == other =>
        {
            id
        }
        other => panic!("unexpected concurrent import results: {other:?}"),
    };
    assert_eq!(
        remote.local_of(&uid.to_uppercase()).await.unwrap(),
        Some((imported, Some(id)))
    );
    assert_eq!(
        remote
            .local_names(std::slice::from_ref(&uid))
            .await
            .unwrap(),
        [(uid.clone(), "native-snapshot-native-supplier".into())]
    );
    assert_eq!(remote.synced(id).await.unwrap(), [(imported, uid.clone())]);
    assert_eq!(
        remote
            .elsewhere(id, &[local_uid.clone(), uid.clone()])
            .await
            .unwrap(),
        [local_uid]
    );
    assert!(matches!(
        writer
            .import_upstream(peer.id, &peer.name, &uid, &config, master)
            .await,
        Err(StoreError::Invalid(_))
    ));

    execute_fixture(writer, &format!(
        r#"UPDATE upstreams SET enabled = FALSE, remark = 'local remark', cost_ratio_ppm = 1200000,
             settings = '{{"local_option":true,"max_concurrency":4}}', origin_gone_at = 1
         WHERE id = {imported}"#
    )).await;
    config.base_url = "https://new-address.example.com".into();
    config.key = Some("new-fixture-key".into());
    config.settings.clear();
    assert_eq!(
        writer
            .import_upstream(id, "native-supplier", &uid, &config, master)
            .await
            .unwrap(),
        Imported::Updated(imported)
    );
    let record = reader
        .routing_snapshot(master)
        .await
        .unwrap()
        .upstreams
        .into_iter()
        .find(|row| row.id == imported)
        .unwrap();
    assert_eq!(record.origin_gone_at, None);
    assert!(!record.enabled);
    assert_eq!(record.remark.as_deref(), Some("local remark"));
    assert_eq!(record.cost_ratio_ppm, 1_200_000);
    assert_eq!(
        record.settings,
        json!({"local_option": true}).as_object().unwrap().clone()
    );
    assert_eq!(record.key.unwrap().secret, "new-fixture-key");
    assert_eq!(record.base_url, config.base_url);
    let before = reader.runtime_versions(true).await.unwrap();
    assert_eq!(
        writer
            .import_upstream(id, "native-supplier", &uid, &config, master)
            .await
            .unwrap(),
        Imported::Unchanged(imported)
    );
    assert_eq!(reader.runtime_versions(true).await.unwrap(), before);

    remote.delete(id).await.unwrap();
    assert_eq!(
        registry.local_of(&uid).await.unwrap(),
        Some((imported, None))
    );
    remote.delete(peer.id).await.unwrap();
    execute_fixture(
        writer,
        &format!("DELETE FROM upstreams WHERE id = {imported}"),
    )
    .await;
}

async fn check_upstream_management(
    writer: &NetworkStore,
    reader: &NetworkStore,
    master: &SecretKey,
) {
    let local = writer.upstreams(master);
    let peer = reader.upstreams(master);
    let name = format!("native-admin-{}", uuid::Uuid::now_v7());
    let mut config = NewUpstream {
        name: name.clone(),
        protocol: Protocol::OpenAiChat,
        provider: Provider::Generic,
        base_url: "https://upstream.example.com".into(),
        proxy: None,
        enabled: true,
        remark: None,
        settings: serde_json::Map::new(),
        models: vec![("new-model".into(), Some("remote-model".into()))],
        key: Some("fixture-original".into()),
    };

    let (left, right) = tokio::join!(
        Box::pin(local.create(&config)),
        Box::pin(peer.create(&config)),
    );
    let id = match (left, right) {
        (Ok(id), Err(StoreError::Invalid(_))) | (Err(StoreError::Invalid(_)), Ok(id)) => id,
        other => panic!("expected one create and one duplicate, got {other:?}"),
    };
    assert!(peer.load_ids(&[]).await.unwrap().is_empty());
    let loaded = peer.load_ids(&[id, id, -1]).await.unwrap();
    assert_eq!(loaded.len(), 1);
    let original = &loaded[0];
    let original_key = original.key.as_ref().unwrap();

    config.name = format!("{name}-renamed");
    config.key = None;
    config.models = vec![("alias".into(), Some("alias".into()))];
    config.settings.insert("keep".into(), json!(true));
    local.update(id, &config).await.unwrap();
    let renamed = peer.load_ids(&[id]).await.unwrap().remove(0);
    assert_eq!(renamed.name, config.name);
    assert_eq!(renamed.uid, original.uid);
    assert_eq!(renamed.sid, original.sid);
    assert_eq!(renamed.key.as_ref().unwrap().id, original_key.id);
    assert_eq!(renamed.models[0].upstream_model, None);

    let first = json!({"nested": [1, 2]});
    let second = json!(null);
    let (left, right) = tokio::join!(
        local.set_setting(id, "first", Some(&first)),
        peer.set_setting(id, "second", Some(&second)),
    );
    left.unwrap();
    right.unwrap();
    let updated = peer.load_ids(&[id]).await.unwrap().remove(0);
    assert_eq!(updated.updated_at, renamed.updated_at);
    assert_eq!(updated.settings["first"], first);
    assert_eq!(updated.settings.get("second"), Some(&second));
    assert_eq!(updated.settings["keep"], json!(true));
    local.set_setting(id, "second", None).await.unwrap();
    let updated = peer.load_ids(&[id]).await.unwrap().remove(0);
    assert!(!updated.settings.contains_key("second"));

    assert_eq!(peer.upstream_cost_ratio(id).await.unwrap(), 1_000_000);
    assert!(matches!(
        local.set_upstream_cost_ratio(id, -1).await,
        Err(StoreError::Invalid(_))
    ));
    let version = reader.runtime_versions(true).await.unwrap().1;
    local.set_upstream_cost_ratio(id, 830_000).await.unwrap();
    assert_eq!(peer.upstream_cost_ratio(id).await.unwrap(), 830_000);
    assert!(reader.runtime_versions(true).await.unwrap().1 > version);
    peer.set_enabled(&UpstreamRef::Uid(original.uid.clone()), false)
        .await
        .unwrap();
    let disabled = local.load_ids(&[id]).await.unwrap().remove(0);
    assert!(!disabled.enabled);
    assert_eq!(disabled.cost_ratio_ppm, 830_000);

    config.name = format!("{name}-batch");
    config.key = Some("blocker".into());
    let collision = NewUpstream {
        name: format!("{}-2", config.name),
        ..config.clone()
    };
    let blocker = peer.create(&collision).await.unwrap();
    let keys = ["key-a".into(), "key-b".into()];
    assert!(matches!(
        local.create_many(&config, &keys).await,
        Err(StoreError::Invalid(_))
    ));
    let present = peer.load().await.unwrap();
    assert!(!present.iter().any(|upstream| upstream.name == config.name));
    peer.delete(&UpstreamRef::Id(blocker)).await.unwrap();
    let batch = local.create_many(&config, &keys).await.unwrap();
    let loaded = peer.load_ids(&batch).await.unwrap();
    assert_eq!(loaded.iter().map(|row| row.id).collect::<Vec<_>>(), batch);
    assert_eq!(loaded[0].key.as_ref().unwrap().secret, keys[0]);
    assert_eq!(loaded[1].key.as_ref().unwrap().secret, keys[1]);

    assert!(matches!(
        local.update(id, &config).await,
        Err(StoreError::Invalid(_))
    ));
    let preserved = peer.load_ids(&[id]).await.unwrap().remove(0);
    assert_eq!(preserved.name, renamed.name);
    assert_eq!(preserved.key.as_ref().unwrap().id, original_key.id);
    peer.delete(&UpstreamRef::Name(renamed.name)).await.unwrap();
    for id in batch {
        local.delete(&UpstreamRef::Id(id)).await.unwrap();
    }
    assert!(local.load_ids(&[id]).await.unwrap().is_empty());
    assert!(matches!(
        peer.upstream_cost_ratio(id).await,
        Err(StoreError::NotFound(_))
    ));
}

async fn check_subscriptions(
    writer: &NetworkStore,
    reader: &NetworkStore,
    master: &SecretKey,
    existing_upstream: i64,
) {
    let groups = writer.routing_groups();
    let group = groups.create("native-subscription", None).await.unwrap();
    let place = Place {
        priority: 5,
        weight: 1,
    };
    assert!(groups.join(group, existing_upstream, place).await.unwrap());
    let supplier = writer
        .suppliers(master)
        .create(
            "native-subscription",
            "https://supplier.example.com",
            "fl-sync-test",
        )
        .await
        .unwrap();
    let subscriptions = writer.subscriptions();
    let remote = reader.subscriptions();
    let remote_group = uuid::Uuid::now_v7().to_string();
    let initial = subscriptions
        .create(group, supplier.id, &remote_group, "remote", 900)
        .await
        .unwrap();
    let id = initial.id;
    assert_eq!(initial.priority, 4);
    assert_eq!(
        remote.list(Some(group)).await.unwrap(),
        std::slice::from_ref(&initial)
    );
    assert!(matches!(
        remote
            .create(group, supplier.id, &remote_group, "duplicate", 900)
            .await,
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        subscriptions
            .create(group, -1, &remote_group, "missing", 900)
            .await,
        Err(StoreError::NotFound(_))
    ));
    assert!(remote.due().await.unwrap().iter().any(|row| row.id == id));
    let (left, right) = tokio::join!(
        subscriptions.begin_run(id, initial.run_version),
        remote.begin_run(id, initial.run_version),
    );
    assert_ne!(left.unwrap(), right.unwrap());
    let first_run = remote.get(id).await.unwrap();
    assert!(
        subscriptions
            .begin_run(id, first_run.run_version)
            .await
            .unwrap()
    );
    let current = remote.get(id).await.unwrap();

    let uid = uuid::Uuid::now_v7().to_string();
    let config = NewUpstream {
        name: "native-subscription-upstream".into(),
        protocol: Protocol::OpenAiChat,
        provider: Provider::Generic,
        base_url: "https://subscription-upstream.example.com".into(),
        proxy: None,
        enabled: true,
        remark: None,
        settings: serde_json::Map::new(),
        models: vec![("native-subscription-model".into(), None)],
        key: Some("fixture-key".into()),
    };
    let entries = [
        ("invalid-uid".into(), config.clone()),
        (uid.clone(), config),
    ];
    assert!(
        writer
            .apply_subscription_page(&first_run, 1, &entries, &[], master)
            .await
            .unwrap()
            .is_none()
    );
    let before = reader.runtime_versions(false).await.unwrap().1;
    let page = writer
        .apply_subscription_page(&current, 20, &entries, &[], master)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(page.created, 1);
    assert_eq!(page.failed.len(), 1);
    assert_eq!(page.failed[0].0, "invalid-uid");
    assert_eq!(remote.get(id).await.unwrap().cursor, 20);
    assert_eq!(reader.runtime_versions(false).await.unwrap().1, before + 1);
    assert!(
        reader
            .apply_subscription_page(&current, 19, &[], &[], master)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        reader
            .apply_subscription_page(&current, 20, &[], &[], master)
            .await
            .unwrap()
            .is_some()
    );

    let imported = reader
        .suppliers(master)
        .local_of(&uid)
        .await
        .unwrap()
        .unwrap()
        .0;
    let placement = Place {
        priority: current.priority,
        weight: crate::DEFAULT_PLACE.weight,
    };
    let peer_groups = reader.routing_groups();
    assert_eq!(
        peer_groups.memberships().await.unwrap()[&imported],
        [(group, placement)]
    );
    peer_groups
        .remove_upstream(&GroupRef::Id(group), &UpstreamRef::Id(imported))
        .await
        .unwrap();
    let before = reader.runtime_versions(false).await.unwrap().1;
    let page = writer
        .apply_subscription_page(&current, 21, &entries[1..], &[], master)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((page.created, page.updated), (0, 0));
    assert!(
        !peer_groups
            .memberships()
            .await
            .unwrap()
            .contains_key(&imported)
    );
    assert_eq!(reader.runtime_versions(false).await.unwrap().1, before);
    let page = writer
        .apply_subscription_page(&current, 22, &[], std::slice::from_ref(&uid), master)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(page.gone, 1);
    assert_eq!(reader.runtime_versions(false).await.unwrap().1, before + 1);

    reader
        .upstreams(master)
        .delete(&UpstreamRef::Uid(uid.clone()))
        .await
        .unwrap();
    let page = writer
        .apply_subscription_page(&current, 23, &entries[1..], &[], master)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((page.created, page.updated, page.gone), (0, 0, 0));
    assert!(page.failed.is_empty());
    assert!(
        reader
            .suppliers(master)
            .local_of(&uid)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !remote
            .finish(id, first_run.run_version, Some("stale"), true, false)
            .await
            .unwrap()
    );
    assert!(
        subscriptions
            .finish(id, current.run_version, None, true, false)
            .await
            .unwrap()
    );
    let finished = remote.get(id).await.unwrap();
    assert_eq!(finished.cursor, 23);
    assert!(finished.stopped);
    assert!(!remote.due().await.unwrap().iter().any(|row| row.id == id));
    let paused = subscriptions
        .update(id, Some(3600), Some(false))
        .await
        .unwrap();
    assert_eq!(paused.next_run_at, paused.last_run_at.unwrap() + 3600);
    let resumed = remote.update(id, None, Some(true)).await.unwrap();
    assert!(resumed.enabled);
    assert!(!resumed.stopped);
    assert!(resumed.next_run_at < paused.next_run_at);
    assert!(
        subscriptions
            .due()
            .await
            .unwrap()
            .iter()
            .any(|row| row.id == id)
    );
    remote.delete(id).await.unwrap();
    assert!(matches!(
        subscriptions.get(id).await,
        Err(StoreError::NotFound(_))
    ));
    assert!(
        writer
            .apply_subscription_page(&current, 24, &entries, &[], master)
            .await
            .unwrap()
            .is_none()
    );
    writer.suppliers(master).delete(supplier.id).await.unwrap();
    groups.delete(&GroupRef::Id(group), true).await.unwrap();
}

async fn check_api_key_management(
    writer: &NetworkStore,
    reader: &NetworkStore,
    master: &SecretKey,
) {
    let keys = writer.api_keys(master);
    let remote = reader.api_keys(master);
    let private = ApiKeyScope::Groups(vec![-9100, -9100]);
    let public = ApiKeyScope::Groups(vec![-9101]);
    let denied = ApiKeyScope::Groups(vec![-9102]);
    let other = writer
        .accounts()
        .create_account("native-key-port-owner", Role::User, AccountKind::Personal)
        .await
        .unwrap();

    assert!(matches!(
        keys.create_scoped("native-api-key", None, &denied, -9100)
            .await,
        Err(StoreError::Invalid(_)),
    ));
    assert!(matches!(
        keys.create_scoped(
            "native-api-key",
            None,
            &ApiKeyScope::Groups(vec![-9999]),
            -9100
        )
        .await,
        Err(StoreError::NotFound(_)),
    ));
    assert!(
        !remote
            .list()
            .await
            .unwrap()
            .iter()
            .any(|key| key.name == "native-api-key")
    );
    let initial = keys
        .create_scoped("native-api-key", None, &private, -9100)
        .await
        .unwrap();
    let id = initial.record.id;
    assert_eq!(initial.record.scope, ApiKeyScope::Groups(vec![-9100]));
    assert!(remote.exists(id).await.unwrap());
    assert_eq!(
        remote.secret(id).await.unwrap().as_deref(),
        Some(initial.api_key.as_str())
    );
    let (wrong_master, _) = SecretKey::generate().unwrap();
    assert!(matches!(
        reader.api_keys(&wrong_master).secret(id).await,
        Err(StoreError::Secret { .. })
    ));

    let legacy_scope = match &writer.pool {
        NetworkPool::Postgres(pool) => {
            sqlx::query("UPDATE api_keys SET scope = 'all' WHERE id = $1")
                .bind(id)
                .execute(pool)
                .await
                .unwrap_err()
        }
        NetworkPool::Mysql(pool) => sqlx::query("UPDATE api_keys SET scope = 'all' WHERE id = ?")
            .bind(id)
            .execute(pool)
            .await
            .unwrap_err(),
    };
    assert!(matches!(legacy_scope, sqlx::Error::Database(ref db)
        if db.message().contains("an API key must be limited to groups")));
    let before = reader.runtime_versions(true).await.unwrap().0;
    assert!(matches!(
        keys.set_scope_and_owner(id, None, Some((other, Some(60))))
            .await,
        Err(StoreError::Invalid(_)),
    ));
    let row = remote
        .list()
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.id == id)
        .unwrap();
    assert_eq!(row.user_id, Some(-9100));
    assert_eq!(row.scope, ApiKeyScope::Groups(vec![-9100]));
    keys.set_scope_and_owner(id, Some(&public), Some((other, Some(60))))
        .await
        .unwrap();
    keys.set_scope(id, &public).await.unwrap();
    assert!(reader.runtime_versions(true).await.unwrap().0 > before);

    keys.rename(id, "native-api-key-renamed").await.unwrap();
    keys.set_rpm_limit(id, Some(7)).await.unwrap();
    keys.set_tpm_limit(id, Some(350)).await.unwrap();
    keys.record_shared_usage(id, 120).await.unwrap();
    remote.record_shared_usage(id, 130).await.unwrap();
    keys.record_usage(&[(id, 220), (id, 180)]).await.unwrap();
    keys.set_period_quota(id, Some((Period::Day, 100)))
        .await
        .unwrap();
    execute_fixture(
        writer,
        &format!("UPDATE api_keys SET period_spent = 30, period_start = 100 WHERE id = {id}"),
    )
    .await;
    remote
        .set_period_quota(id, Some((Period::Day, 200)))
        .await
        .unwrap();
    let row = keys
        .list()
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.id == id)
        .unwrap();
    assert_eq!(row.period_spent, 30);
    remote
        .set_period_quota(id, Some((Period::Week, 200)))
        .await
        .unwrap();
    let rotated = keys.regenerate(id).await.unwrap();
    assert_eq!(rotated.record.sid, initial.record.sid);
    assert_eq!(rotated.record.name, "native-api-key-renamed");
    assert_eq!(rotated.record.user_id, Some(other));
    assert_eq!(rotated.record.spend_limit, Some(60));
    assert_eq!(rotated.record.period_quota, Some((Period::Week, 200)));
    assert_eq!(
        (rotated.record.period_spent, rotated.record.period_start),
        (0, 0)
    );
    assert_eq!(rotated.record.last_used_at, Some(220));
    assert_eq!(
        remote.secret(id).await.unwrap().as_deref(),
        Some(rotated.api_key.as_str())
    );
    let active = reader.auth_snapshot().await.unwrap().api_keys;
    let current = active.iter().find(|row| row.id == id).unwrap();
    assert_eq!(current.hash, crate::hash_api_key(&rotated.api_key));
    assert_eq!((current.rpm_limit, current.tpm_limit), (Some(7), Some(350)));
    assert_eq!(current.scope, public);
    assert!(
        remote
            .accounts(Some("native-key-port-owner"), 0, 1)
            .await
            .unwrap()
            .iter()
            .any(|row| row.id == other && row.api_keys == 1)
    );
    assert!(
        remote
            .groups(Some("native-api-public"), 0, 1)
            .await
            .unwrap()
            .iter()
            .any(|row| row.id == -9101 && row.api_keys == 1)
    );

    keys.set_enabled(id, false).await.unwrap();
    assert!(
        !remote
            .load_active()
            .await
            .unwrap()
            .iter()
            .any(|row| row.id == id)
    );
    keys.set_enabled(id, true).await.unwrap();
    // Stay inside the write grace period and clear of the expiry boundary.
    keys.set_expiry(id, Some(fastllm_core::clock::unix_secs() - 30))
        .await
        .unwrap();
    assert!(
        !remote
            .load_active()
            .await
            .unwrap()
            .iter()
            .any(|row| row.id == id)
    );
    keys.set_expiry(id, None).await.unwrap();
    keys.delete(id).await.unwrap();
    assert!(!remote.exists(id).await.unwrap());

    let project_key = keys
        .create_scoped("native-project-api-key", None, &private, -9100)
        .await
        .unwrap();
    let id = project_key.record.id;
    keys.set_member(id, -9100).await.unwrap();
    keys.set_project(id, -9100).await.unwrap();
    assert!(matches!(
        remote.set_project(id, -9100).await,
        Err(StoreError::Invalid(_))
    ));
    let row = remote
        .list()
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.id == id)
        .unwrap();
    assert_eq!((row.member_id, row.project_id), (Some(-9100), Some(-9100)));
    keys.delete(id).await.unwrap();
    writer.accounts().delete_user(other).await.unwrap();
}

async fn check_settings(writer: &NetworkStore, reader: &NetworkStore) {
    let writer = writer.settings();
    let reader = reader.settings();
    let platform = SettingsScope::Platform;
    let signup = [("signup".to_owned(), Some(json!(true)))];
    let changes = writer.set(platform, &signup).await.unwrap();
    assert_eq!(changes[0].before, None);
    assert!(reader.values(platform).await.unwrap().bool("signup"));
    assert!(reader.set(platform, &signup).await.unwrap().is_empty());

    let east = [("time_zone".to_owned(), Some(json!("+8")))];
    let west = [("time_zone".to_owned(), Some(json!("-5")))];
    let (a, b) = tokio::join!(writer.set(platform, &east), reader.set(platform, &west));
    let (a, b) = (a.unwrap().remove(0), b.unwrap().remove(0));
    match (&a.before, &b.before) {
        (None, Some(_)) => {
            assert_eq!(b.before, a.after);
            assert_eq!(
                reader.values(platform).await.unwrap().string("time_zone"),
                "-05:00"
            );
        }
        (Some(_), None) => {
            assert_eq!(a.before, b.after);
            assert_eq!(
                reader.values(platform).await.unwrap().string("time_zone"),
                "+08:00"
            );
        }
        _ => panic!("both settings writes should be serialized"),
    }

    let account = SettingsScope::Account(-9100);
    let identity = SettingsScope::Identity(-9100);
    writer
        .set(
            account,
            &[("default_invite_role".to_owned(), Some(json!("viewer")))],
        )
        .await
        .unwrap();
    writer
        .set(identity, &[("theme".to_owned(), Some(json!("dark")))])
        .await
        .unwrap();
    assert_eq!(
        reader
            .values(account)
            .await
            .unwrap()
            .string("default_invite_role"),
        "viewer"
    );
    assert_eq!(
        reader.values(identity).await.unwrap().string("theme"),
        "dark"
    );

    let reset = [("theme".to_owned(), None)];
    assert_eq!(
        reader.set(identity, &reset).await.unwrap()[0].before,
        Some(json!("dark"))
    );
    assert!(!writer.values(identity).await.unwrap().is_set("theme"));
    let invalid = [
        ("signup".to_owned(), None),
        ("theme".to_owned(), Some(json!("dark"))),
    ];
    assert!(writer.set(platform, &invalid).await.is_err());
    assert!(reader.values(platform).await.unwrap().bool("signup"));
}

async fn check_admin_credentials(writer: &NetworkStore, reader: &NetworkStore) {
    let pat = writer.access_tokens();
    let checks = reader.access_tokens();
    assert!(matches!(
        pat.create(-9999, "absent", "logs:read", None).await,
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        pat.create(-9100, "expired", "logs:read", Some(1)).await,
        Err(StoreError::Invalid(_))
    ));
    let issued = pat
        .create(-9100, "read logs", "logs:read", None)
        .await
        .unwrap();
    assert_eq!(
        checks.list(-9100).await.unwrap().as_slice(),
        std::slice::from_ref(&issued.record)
    );
    let used = checks.authenticate(&issued.token).await.unwrap().unwrap();
    assert_eq!(used.id, issued.record.id);
    assert!(used.last_used_at.is_some());
    assert!(matches!(
        checks.delete(-9101, issued.record.id).await,
        Err(StoreError::NotFound(_))
    ));
    pat.delete(-9100, issued.record.id).await.unwrap();
    assert!(checks.authenticate(&issued.token).await.unwrap().is_none());

    let writer = writer.refresh_tokens();
    let reader = reader.refresh_tokens();
    let subject = uuid::Uuid::now_v7().into_bytes();
    let device = Device {
        ip: Some("127.0.0.1".to_owned()),
        user_agent: Some("fixture client".to_owned()),
    };
    let ttl = Duration::from_secs(3600);
    let grace = Duration::from_secs(10);
    let (token, family) = writer.issue(&subject, &device, ttl, ttl).await.unwrap();
    assert_eq!(
        reader
            .rotate(&token, Some(b"other"), &device, ttl, grace)
            .await
            .unwrap(),
        Rotation::Invalid
    );

    let (first, second) = tokio::join!(
        writer.rotate(&token, Some(&subject), &device, ttl, grace),
        reader.rotate(&token, Some(&subject), &device, ttl, grace)
    );
    let next = match (first.unwrap(), second.unwrap()) {
        (Rotation::Rotated { token, .. }, Rotation::Stale)
        | (Rotation::Stale, Rotation::Rotated { token, .. }) => token,
        _ => panic!("one replica should rotate and the other should see the stale token"),
    };
    assert!(reader.is_live(&family).await.unwrap());
    assert_eq!(reader.list(&subject).await.unwrap()[0].device, device);
    assert_eq!(
        writer
            .rotate(&token, None, &device, ttl, Duration::ZERO)
            .await
            .unwrap(),
        Rotation::Reused {
            family: family.clone()
        }
    );
    assert!(!reader.is_live(&family).await.unwrap());
    assert_eq!(
        reader
            .rotate(&next, None, &device, ttl, grace)
            .await
            .unwrap(),
        Rotation::Invalid
    );

    let (_, first) = writer.issue(&subject, &device, ttl, ttl).await.unwrap();
    let (last_token, last) = reader.issue(&subject, &device, ttl, ttl).await.unwrap();
    assert_eq!(
        writer.revoke_subject(&subject, Some(&last)).await.unwrap(),
        [first]
    );
    let list = reader.list(&subject).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].family, last);
    assert_eq!(
        writer.revoke_login(b"other", list[0].id).await.unwrap(),
        None
    );
    assert_eq!(
        writer.revoke_login(&subject, list[0].id).await.unwrap(),
        Some(last.clone())
    );
    assert_eq!(reader.revoke(&last_token).await.unwrap(), Some(last));

    let (_, expired) = writer
        .issue(&subject, &device, Duration::ZERO, Duration::ZERO)
        .await
        .unwrap();
    assert!(!reader.is_live(&expired).await.unwrap());
    assert!(reader.prune().await.unwrap() >= 1);
    assert!(reader.list(&subject).await.unwrap().is_empty());
}

async fn check_identities(writer: &NetworkStore, reader: &NetworkStore) {
    let identities = writer.identities();
    let remote = reader.identities();
    let username = "native-identity-peer";
    assert!(remote.username_free(username).await.unwrap());
    let peer = identities
        .create_identity(username, Some(" Peer "), "hash-old")
        .await
        .unwrap();
    assert!(matches!(
        identities
            .create_identity("NATIVE-IDENTITY-PEER", None, "ignored")
            .await,
        Err(StoreError::Invalid(_))
    ));
    let (identity, stored_hash) = remote
        .for_login(" NATIVE-IDENTITY-PEER ")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(identity.id, peer);
    assert_eq!(identity.display_name.as_deref(), Some("Peer"));
    assert_eq!(stored_hash, "hash-old");
    assert!(
        remote
            .unattached_identities()
            .await
            .unwrap()
            .iter()
            .any(|identity| identity.id == peer)
    );
    assert!(!remote.is_platform_identity(peer).await.unwrap());
    identities.touch_login(peer).await.unwrap();
    assert!(remote.identity(peer).await.unwrap().last_login_at.is_some());

    let subject = crate::identity_subject(peer);
    let sessions = writer.refresh_tokens();
    let ttl = Duration::from_secs(3600);
    let (_, keep) = sessions
        .issue(&subject, &Device::default(), ttl, ttl)
        .await
        .unwrap();
    let (_, revoke) = sessions
        .issue(&subject, &Device::default(), ttl, ttl)
        .await
        .unwrap();
    assert_eq!(
        identities
            .update_identity(peer, Some(None), None, Some("hash-new"), Some(&keep))
            .await
            .unwrap(),
        [revoke],
    );
    let (changed, stored_hash) = remote.for_login(username).await.unwrap().unwrap();
    assert_eq!(changed.display_name, None);
    assert_eq!(stored_hash, "hash-new");
    let sessions = reader.refresh_tokens().list(&subject).await.unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].family, keep);

    execute_fixture(
        writer,
        "INSERT INTO members (identity_id, account_id, role)
         SELECT id, -9100, 'owner' FROM identities WHERE username = 'native-identity-peer'",
    )
    .await;
    let (first, second) = tokio::join!(
        identities.update_identity(-9100, None, Some(false), None, None),
        remote.update_identity(peer, None, Some(false), None, None)
    );
    let disabled_id = match (first, second) {
        (Ok(_), Err(StoreError::Invalid(_))) => -9100,
        (Err(StoreError::Invalid(_)), Ok(_)) => peer,
        _ => panic!("concurrent identity updates must leave an enabled owner"),
    };
    assert_eq!(
        remote.identity(-9100).await.unwrap().enabled,
        disabled_id != -9100
    );
    assert_eq!(
        remote.identity(peer).await.unwrap().enabled,
        disabled_id != peer
    );
    identities
        .update_identity(disabled_id, None, Some(true), None, None)
        .await
        .unwrap();
}

async fn check_account_edit(writer: &NetworkStore, reader: &NetworkStore, master: &SecretKey) {
    use crate::{AccountUpdate, BillingMode};

    let local = writer.accounts();
    let peer = reader.accounts();
    let name = format!("native-edit-{}", uuid::Uuid::now_v7());
    let person = writer
        .memberships()
        .sign_up(&name, None, "fixture-hash")
        .await
        .unwrap();
    let id = person.account_id;
    let original = peer.user(id).await.unwrap();
    assert_eq!(original.kind, AccountKind::Personal);
    let balance = local.adjust_balance(id, 900).await.unwrap();
    local.set_account_groups(id, &[-9100]).await.unwrap();
    let scope = ApiKeyScope::Groups(vec![-9100]);
    let key = writer
        .api_keys(master)
        .create_scoped(&name, None, &scope, id)
        .await
        .unwrap()
        .record
        .id;

    let renamed = format!("{name}-team");
    let patch = AccountUpdate {
        name: Some(format!("  {renamed} ")),
        enabled: Some(false),
        billing: Some(BillingMode::Postpaid),
        quota: Some(Some(500)),
        period_quota: Some(Some((Period::Day, 350))),
        alert_at: Some(91),
        remark: Some(Some("  finance  ".into())),
        rpm_limit: Some(Some(5)),
        tpm_limit: Some(Some(75)),
        member_limit: Some(Some(3)),
    };
    let before = reader.runtime_versions(false).await.unwrap().0;
    local.update_account(id, &patch).await.unwrap();
    assert!(reader.runtime_versions(false).await.unwrap().0 > before);
    let current = peer.user(id).await.unwrap();
    assert_eq!(current.name, renamed);
    assert_eq!(current.sid, original.sid);
    assert_eq!(current.billing, BillingMode::Postpaid);
    assert!(!current.enabled);
    assert_eq!(current.balance, balance);
    assert_eq!(current.quota.total, Some(500));
    assert_eq!(current.quota.period, Some((Period::Day, 350)));
    assert_eq!(current.alert_at, 91);
    assert_eq!(current.remark.as_deref(), Some("finance"));
    assert_eq!(
        (current.rpm_limit, current.tpm_limit, current.member_limit),
        (Some(5), Some(75), Some(3))
    );

    let conflict = AccountUpdate {
        name: Some(peer.user(-9100).await.unwrap().name),
        enabled: Some(true),
        ..AccountUpdate::default()
    };
    assert!(matches!(
        local.update_account(id, &conflict).await,
        Err(StoreError::Invalid(_))
    ));
    assert_eq!(peer.user(id).await.unwrap(), current);
    assert!(matches!(
        local
            .update_account(
                id,
                &AccountUpdate {
                    tpm_limit: Some(Some(u64::MAX)),
                    ..AccountUpdate::default()
                }
            )
            .await,
        Err(StoreError::Invalid(_))
    ));

    execute_fixture(
        writer,
        &format!("UPDATE users SET period_spent = 60, period_start = 17 WHERE id = {id}"),
    )
    .await;
    let period = AccountUpdate {
        period_quota: Some(Some((Period::Day, 125))),
        ..AccountUpdate::default()
    };
    let enable = AccountUpdate {
        enabled: Some(true),
        ..AccountUpdate::default()
    };
    let (a, b) = tokio::join!(
        local.update_account(id, &period),
        peer.update_account(id, &enable)
    );
    a.unwrap();
    b.unwrap();
    let kept = peer.user(id).await.unwrap();
    assert!(kept.enabled);
    assert_eq!(kept.quota.period, Some((Period::Day, 125)));
    assert_eq!((kept.quota.period_spent, kept.quota.period_start), (60, 17));
    local
        .update_account(
            id,
            &AccountUpdate {
                period_quota: Some(Some((Period::Week, 120))),
                ..AccountUpdate::default()
            },
        )
        .await
        .unwrap();
    let reset = peer.user(id).await.unwrap().quota;
    assert_eq!(reset.period, Some((Period::Week, 120)));
    assert_eq!((reset.period_spent, reset.period_start), (0, 0));

    local
        .update_account(
            id,
            &AccountUpdate {
                name: Some(renamed.clone()),
                quota: Some(None),
                period_quota: Some(None),
                remark: Some(Some("   ".into())),
                rpm_limit: Some(None),
                tpm_limit: Some(None),
                member_limit: Some(None),
                ..AccountUpdate::default()
            },
        )
        .await
        .unwrap();
    let cleared = peer.user(id).await.unwrap();
    assert_eq!(
        (cleared.quota.total, cleared.quota.period, cleared.remark),
        (None, None, None)
    );
    assert_eq!(
        (cleared.rpm_limit, cleared.tpm_limit, cleared.member_limit),
        (None, None, None)
    );

    let platform = reader.memberships().platform_account().await.unwrap();
    assert!(matches!(
        local.upgrade_to_team(platform).await,
        Err(StoreError::NotFound(_))
    ));
    assert!(matches!(
        local.update_account(-9999, &AccountUpdate::default()).await,
        Err(StoreError::NotFound(_))
    ));
    local.upgrade_to_team(id).await.unwrap();
    peer.upgrade_to_team(id).await.unwrap();
    let upgraded = peer.user(id).await.unwrap();
    assert_eq!(upgraded.kind, AccountKind::Team);
    assert_eq!(upgraded.sid, original.sid);
    assert_eq!(upgraded.balance, balance);
    let member = reader.memberships().get(person.id).await.unwrap();
    assert_eq!(member.account_id, id);
    assert_eq!(member.role, MemberRole::Owner);
    assert_eq!(member.kind, AccountKind::Team);
    let auth = reader.auth_snapshot().await.unwrap();
    let active = auth
        .api_keys
        .iter()
        .find(|record| record.id == key)
        .unwrap();
    assert_eq!(active.scope, scope);
    assert_eq!(active.account.unwrap().id, id);

    peer.delete_user(id).await.unwrap();
    execute_fixture(
        writer,
        &format!("DELETE FROM identities WHERE id = {}", person.identity_id),
    )
    .await;
}

async fn check_accounts_and_members(writer: &NetworkStore, reader: &NetworkStore) {
    let cleanup = "DELETE FROM users WHERE name IN
                       ('native-members-team', 'native-member-person', 'native-bootstrap-a', 'native-bootstrap-b',
                        'native-owned-team', 'native-members-guest', 'native-members-founder', 'native-new-team');
                   DELETE FROM identities WHERE username IN
                       ('native-member-person', 'native-bootstrap-a', 'native-bootstrap-b',
                        'native-members-guest', 'native-members-founder');";
    execute_fixture(writer, cleanup).await;
    let account_store = writer.accounts();
    let observed_accounts = reader.accounts();
    let members = writer.memberships();
    let remote = reader.memberships();
    let platform = members.platform_account().await.unwrap();
    assert!(!remote.platform_has_members().await.unwrap());
    let (a, b) = tokio::join!(
        members.create_first(platform, "native-bootstrap-a", None, "fixture-hash"),
        remote.create_first(platform, "native-bootstrap-b", None, "fixture-hash")
    );
    let owner = match (a, b) {
        (Ok(owner), Err(StoreError::AlreadySetUp)) | (Err(StoreError::AlreadySetUp), Ok(owner)) => {
            owner
        }
        _ => panic!("one replica must become the first platform owner"),
    };
    assert!(remote.platform_has_members().await.unwrap());
    let owner = remote.get(owner).await.unwrap();
    assert_eq!(owner.role, MemberRole::Owner);
    let billing = remote.admin_account(owner.identity_id).await.unwrap();
    let billing = observed_accounts.user(billing).await.unwrap();
    assert_eq!(billing.admin_id, Some(owner.identity_id));
    assert_eq!(billing.billing, crate::BillingMode::Postpaid);

    let person = members
        .sign_up("native-member-person", None, "fixture-hash")
        .await
        .unwrap();
    let team = account_store
        .create_account("native-members-team", Role::User, AccountKind::Team)
        .await
        .unwrap();
    assert_eq!(
        observed_accounts
            .resolve_user("native-members-team")
            .await
            .unwrap(),
        team
    );
    assert_eq!(
        observed_accounts
            .resolve_user(&team.to_string())
            .await
            .unwrap(),
        team
    );
    assert!(
        !observed_accounts
            .account_name_free("native-members-team")
            .await
            .unwrap()
    );
    assert!(
        remote
            .add(owner.identity_id, team, MemberRole::Owner)
            .await
            .is_err()
    );
    assert!(
        remote
            .sign_up("native-members-team", None, "fixture-hash")
            .await
            .is_err()
    );
    assert!(
        reader
            .identities()
            .username_free("native-members-team")
            .await
            .unwrap()
    );
    let joined = members
        .add(person.identity_id, team, MemberRole::Owner)
        .await
        .unwrap();
    assert!(
        remote
            .add(person.identity_id, team, MemberRole::Owner)
            .await
            .is_err()
    );
    assert_eq!(remote.list(Some(team)).await.unwrap().len(), 1);
    assert_eq!(
        remote.of_identity(person.identity_id).await.unwrap().len(),
        2
    );
    assert_eq!(
        remote.member_counts(person.identity_id).await.unwrap()[&team],
        1
    );
    assert_eq!(
        remote
            .membership(person.identity_id, team)
            .await
            .unwrap()
            .unwrap()
            .id,
        joined
    );

    let (a, b) = tokio::join!(
        account_store.adjust_balance(team, 100),
        observed_accounts.adjust_balance(team, 40)
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_ne!(a, b);
    assert_eq!(a.max(b), 140);
    assert_eq!(observed_accounts.user(team).await.unwrap().balance, 140);
    account_store.set_user_enabled(team, false).await.unwrap();
    assert!(!observed_accounts.user(team).await.unwrap().enabled);
    account_store.set_user_enabled(team, true).await.unwrap();

    assert!(
        remote
            .update(joined, Some(MemberRole::Viewer), None)
            .await
            .is_err()
    );
    assert_eq!(members.get(joined).await.unwrap().role, MemberRole::Owner);
    members
        .set_quota(joined, Some(Some(500)), Some(Some((Period::Day, 100))))
        .await
        .unwrap();
    execute_fixture(
        writer,
        &format!("UPDATE members SET period_spent = 80, period_start = 1 WHERE id = {joined}"),
    )
    .await;
    remote
        .set_quota(joined, None, Some(Some((Period::Day, 200))))
        .await
        .unwrap();
    assert_eq!(members.get(joined).await.unwrap().quota.period_spent, 80);
    remote
        .set_quota(joined, None, Some(Some((Period::Week, 200))))
        .await
        .unwrap();
    let quota = members.get(joined).await.unwrap().quota;
    assert_eq!(quota.total, Some(500));
    assert_eq!(quota.period_spent, 0);
    assert_eq!(quota.period_start, 0);

    let token = writer
        .access_tokens()
        .create(joined, "membership test", "logs:read", None)
        .await
        .unwrap();
    members.delete(joined).await.unwrap();
    assert!(
        remote
            .membership(person.identity_id, team)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        reader
            .access_tokens()
            .authenticate(&token.token)
            .await
            .unwrap()
            .is_none()
    );
    let owned = members
        .create_owned_account(person.identity_id, "native-owned-team", AccountKind::Team)
        .await
        .unwrap();
    let guest = members
        .create(
            owned.account_id,
            "native-members-guest",
            None,
            "fixture-hash",
            MemberRole::Member,
        )
        .await
        .unwrap();
    let guest = remote.get(guest).await.unwrap();
    assert_eq!(guest.account_id, owned.account_id);
    assert_eq!(guest.role, MemberRole::Member);
    assert!(
        remote
            .of_identity(guest.identity_id)
            .await
            .unwrap()
            .iter()
            .any(|member| member.kind == AccountKind::Personal && member.role == MemberRole::Owner)
    );

    let founder = remote
        .create_account_with_owner(
            "native-new-team",
            Role::User,
            AccountKind::Team,
            NewOwner::New {
                username: "native-members-founder",
                display_name: None,
                password_hash: "fixture-hash",
            },
        )
        .await
        .unwrap();
    assert_eq!(founder.role, MemberRole::Owner);
    assert_eq!(
        members
            .of_identity(founder.identity_id)
            .await
            .unwrap()
            .len(),
        2
    );

    account_store.delete_user(team).await.unwrap();
    assert!(matches!(
        observed_accounts.user(team).await,
        Err(StoreError::NotFound(_))
    ));
    execute_fixture(writer, cleanup).await;
}

async fn check_audit(writer: &NetworkStore, reader: &NetworkStore) {
    let writer = writer.audit_log();
    let reader = reader.audit_log();
    let entry = AuditEntry {
        actor: Actor::Session("fixture-session".to_owned()),
        member: Some((-9100, "Audit%Name".to_owned())),
        source: Source::Web,
        client: Some("  fixture client  ".to_owned()),
        ip: Some("127.0.0.1".to_owned()),
        action: "settings.update",
        object_type: "native-settings-audit",
        object_id: Some(-9100),
        before: Some(json!({"time_zone": "+00:00"})),
        after: Some(json!({"time_zone": "+08:00"})),
    };
    writer.record(&entry).await.unwrap();
    let mut query = AuditQuery {
        object_type: vec![entry.object_type.to_owned()],
        action: vec![entry.action.to_owned()],
        source: vec!["web".to_owned()],
        member_id: vec![-9100, -9101],
        search: Some("audit%name".to_owned()),
        limit: 1,
        ..Default::default()
    };
    let rows = reader.list(&query).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].actor, entry.actor);
    assert_eq!(rows[0].client.as_deref(), Some("fixture client"));
    assert_eq!(rows[0].changes[0].to, json!("+08:00"));
    let groups = reader.groups(&query).await.unwrap();
    assert_eq!(groups[0].count, 1);
    assert_eq!(groups[0].source, Source::Web);
    let actors = reader
        .actors(None, None, Some("audit%name"), 0, 5)
        .await
        .unwrap();
    assert_eq!((actors[0].member_id, actors[0].count), (-9100, 1));
    query.before_id = Some(rows[0].id);
    assert!(reader.list(&query).await.unwrap().is_empty());
    query.before_id = None;
    query.search = Some("-9100".to_owned());
    assert_eq!(reader.list(&query).await.unwrap().len(), 1);
    query.search = Some("+08:00".to_owned());
    assert_eq!(reader.list(&query).await.unwrap().len(), 1);
}

macro_rules! storage_tests {
    ($backend:ident, $direct:literal, $url:literal, $reason:literal) => {
        mod $backend {
            use super::*;

            #[tokio::test]
            #[ignore = $reason]
            async fn routing_and_access() {
                let direct = std::env::var($direct).unwrap();
                let url = std::env::var($url).unwrap();
                exercise_routing_and_access(&direct, &url).await;
            }

            #[tokio::test]
            #[ignore = $reason]
            async fn billing() {
                let direct = std::env::var($direct).unwrap();
                let url = std::env::var($url).unwrap();
                super::billing::exercise_billing(&direct, &url).await;
            }

            #[tokio::test]
            #[ignore = $reason]
            async fn logs_and_retention() {
                let direct = std::env::var($direct).unwrap();
                let url = std::env::var($url).unwrap();
                super::billing::exercise_logs(&direct, &url).await;
            }
        }
    };
}

storage_tests!(
    postgres,
    "FASTLLM_TEST_POSTGRES_URL",
    "FASTLLM_TEST_POSTGRES_URL",
    "requires FASTLLM_TEST_POSTGRES_URL for a disposable database"
);
storage_tests!(
    mysql,
    "FASTLLM_TEST_MYSQL_URL",
    "FASTLLM_TEST_MYSQL_URL",
    "requires FASTLLM_TEST_MYSQL_URL for a disposable database"
);
storage_tests!(
    pgbouncer,
    "FASTLLM_TEST_PGBOUNCER_MIGRATION_URL",
    "FASTLLM_TEST_PGBOUNCER_URL",
    "requires a disposable PostgreSQL database and a PgBouncer transaction pool"
);
