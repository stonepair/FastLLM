use super::{NetworkStore, execute_fixture};
use crate::{
    ApiKeyScope, GatewayStore, GroupRef, Place, SecretKey, SettingsScope, StoreError, UpstreamRef,
    groups::{Assignment, OrgAssignment, Visibility},
};
use serde_json::json;

pub(super) async fn check_routing_groups(
    writer: &GatewayStore,
    reader: &GatewayStore,
    upstream: i64,
) {
    let groups = writer.routing_groups();
    let remote = reader.routing_groups();
    let name = "native-routing-work";
    let id = groups.create(name, Some(" notes ")).await.unwrap();
    assert_eq!(
        remote
            .resolve(&GroupRef::Name(name.to_owned()))
            .await
            .unwrap(),
        id
    );
    assert!(matches!(
        remote.create(name, None).await,
        Err(StoreError::Invalid(_))
    ));
    let group = GroupRef::Id(id);
    let row = remote
        .list()
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.id == id)
        .unwrap();
    assert_eq!(row.description.as_deref(), Some("notes"));
    assert!(row.sid.starts_with("grp_"));
    assert_eq!(remote.resolve(&GroupRef::Uid(row.uid)).await.unwrap(), id);
    groups
        .rename(&group, "native-routing-renamed")
        .await
        .unwrap();
    groups.describe(&group, " ").await.unwrap();

    let start = reader.runtime_versions(true).await.unwrap().1;
    let primary = Place {
        priority: 8,
        weight: 2,
    };
    let secondary = Place {
        priority: 3,
        weight: 6,
    };
    let (a, b) = tokio::join!(
        groups.join(id, upstream, primary),
        remote.join(id, upstream, primary)
    );
    assert_ne!(a.unwrap(), b.unwrap());
    let upstream_ref = UpstreamRef::Id(upstream);
    groups
        .set_place(&group, &upstream_ref, secondary)
        .await
        .unwrap();
    assert!(remote.memberships().await.unwrap()[&upstream].contains(&(id, secondary)));
    groups
        .add_upstream(&group, &upstream_ref, primary)
        .await
        .unwrap();
    assert!(remote.memberships().await.unwrap()[&upstream].contains(&(id, primary)));

    groups
        .set_model_order(&group, "native-model", &[(upstream, secondary)])
        .await
        .unwrap();
    assert!(matches!(
        groups
            .set_model_order(
                &group,
                "native-model",
                &[(upstream, primary), (-9999, primary)]
            )
            .await,
        Err(StoreError::Invalid(_)),
    ));
    let orders = remote.model_orders().await.unwrap();
    let order = orders.iter().find(|order| order.group == id).unwrap();
    assert_eq!(order.upstreams[0].place, secondary);

    assert!(
        groups
            .set_model_enabled(&group, "native-model", false)
            .await
            .unwrap()
    );
    assert!(
        !remote
            .set_model_enabled(&group, "native-model", false)
            .await
            .unwrap()
    );
    let snapshot = reader.routing_snapshot().await.unwrap();
    assert!(
        snapshot
            .disabled_models
            .contains(&(id, "native-model".to_owned()))
    );
    assert!(reader.runtime_versions(true).await.unwrap().1 > start);
    assert!(
        groups
            .set_model_enabled(&group, "native-model", true)
            .await
            .unwrap()
    );
    assert!(
        groups
            .clear_model_order(&group, "native-model")
            .await
            .unwrap()
    );
    assert!(
        !groups
            .clear_model_order(&group, "native-model")
            .await
            .unwrap()
    );
    groups
        .set_model_order(&group, "native-model", &[(upstream, primary)])
        .await
        .unwrap();
    groups.remove_upstream(&group, &upstream_ref).await.unwrap();
    assert!(
        !remote
            .model_orders()
            .await
            .unwrap()
            .iter()
            .any(|order| order.group == id)
    );
    let row = remote
        .list()
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.id == id)
        .unwrap();
    assert_eq!(row.name, "native-routing-renamed");
    assert!(row.description.is_none() && row.upstreams.is_empty());
}

#[tokio::test]
async fn sqlite_routing_groups() {
    let store = crate::Store::in_memory(SecretKey::generate().unwrap().0)
        .await
        .unwrap();
    let gateway: GatewayStore = store.into();
    let upstream = gateway
        .upstreams()
        .create(&super::upstream_fixture())
        .await
        .unwrap();
    check_routing_groups(&gateway, &gateway, upstream).await;
}

pub(super) async fn check_group_grants(
    writer: &NetworkStore,
    reader: &NetworkStore,
    master: &SecretKey,
) {
    let groups = writer.routing_groups();
    let remote = reader.routing_groups();
    let id = groups.create("native-grants", None).await.unwrap();
    let group = GroupRef::Id(id);
    let public = groups.create("native-grants-public", None).await.unwrap();
    groups
        .set_visibility(&GroupRef::Id(public), Visibility::Public)
        .await
        .unwrap();
    let direct = Assignment {
        account: -9104,
        price_ratio: Some(1_500_000),
    };
    let org = OrgAssignment {
        org: -9100,
        price_ratio: Some(1_200_000),
    };
    let settings = SettingsScope::Account(direct.account);
    let keys = writer.api_keys(master);
    let scope = ApiKeyScope::Groups(vec![id]);
    execute_fixture(
        writer,
        "INSERT INTO users (id, name, kind) VALUES (-9104, 'native-grants-team', 'team');
         UPDATE users SET org_id = -9100 WHERE id = -9104;",
    )
    .await;

    let before = reader.runtime_versions(true).await.unwrap().0;
    groups
        .set_grants(
            &group,
            Some(&[Assignment::of(direct.account), direct]),
            None,
        )
        .await
        .unwrap();
    assert_eq!(remote.accounts(&group).await.unwrap(), [direct]);
    assert_eq!(remote.all_accounts().await.unwrap()[&id], [direct]);
    assert!(reader.runtime_versions(true).await.unwrap().0 > before);

    let accounts = writer.accounts();
    let peer = reader.accounts();
    assert_eq!(peer.account_groups(direct.account).await.unwrap(), [id]);
    assert!(
        peer.usable_groups(direct.account)
            .await
            .unwrap()
            .contains(&public)
    );
    assert_eq!(
        peer.group_ratios_for(direct.account).await.unwrap()[&id],
        1_500_000
    );
    assert!(
        accounts
            .set_account_groups(direct.account, &[public, id, id])
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        peer.all_account_groups().await.unwrap()[&direct.account],
        [id, public]
    );
    assert_eq!(
        peer.group_ratios_for(direct.account).await.unwrap()[&id],
        1_500_000
    );
    assert!(matches!(
        accounts.set_account_groups(direct.account, &[-9999]).await,
        Err(StoreError::NotFound(_))
    ));
    assert_eq!(
        peer.account_groups(direct.account).await.unwrap(),
        [id, public]
    );

    let key = keys
        .create_scoped("native-grants-key", None, &scope, direct.account)
        .await
        .unwrap()
        .record
        .id;
    writer
        .settings()
        .set(
            settings,
            &[("default_api_key_groups".into(), Some(json!([id, public])))],
        )
        .await
        .unwrap();

    let missing = OrgAssignment { org: -9999, ..org };
    assert!(matches!(
        groups.set_grants(&group, Some(&[]), Some(&[missing])).await,
        Err(StoreError::NotFound(_)),
    ));
    assert_eq!(remote.accounts(&group).await.unwrap(), [direct]);
    let invalid = Assignment {
        price_ratio: Some(-1),
        ..direct
    };
    assert!(matches!(
        groups
            .set_grants(&group, Some(&[invalid]), Some(&[org]))
            .await,
        Err(StoreError::Invalid(_)),
    ));
    assert!(!remote.all_orgs().await.unwrap().contains_key(&id));

    assert!(
        groups
            .set_grants(&group, Some(&[]), Some(&[org]))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(remote.accounts(&group).await.unwrap().is_empty());
    assert_eq!(remote.all_orgs().await.unwrap()[&id], [org]);
    assert_eq!(peer.account_groups(direct.account).await.unwrap(), [public]);
    assert!(
        peer.usable_groups(direct.account)
            .await
            .unwrap()
            .contains(&id)
    );
    assert_eq!(
        peer.group_ratios_for(direct.account).await.unwrap()[&id],
        1_200_000
    );
    assert_eq!(
        reader
            .api_keys(master)
            .list()
            .await
            .unwrap()
            .into_iter()
            .find(|row| row.id == key)
            .unwrap()
            .scope,
        scope,
    );

    assert!(
        groups
            .set_visibility(&group, Visibility::Public)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        groups
            .set_grants(&group, None, Some(&[]))
            .await
            .unwrap()
            .is_empty()
    );
    let pending = reader.api_keys(master);
    let (revoked, racing) = tokio::join!(
        groups.set_visibility(&group, Visibility::Private),
        pending.create_scoped("native-grants-race", None, &scope, direct.account),
    );
    let revoked = revoked.unwrap();
    assert!(revoked.contains(&key));
    match racing {
        Ok(created) => assert!(revoked.contains(&created.record.id)),
        Err(StoreError::Invalid(_)) => {}
        Err(error) => panic!("unexpected key creation error: {error}"),
    }
    assert!(matches!(
        keys.create_scoped("native-grants-denied", None, &scope, direct.account)
            .await,
        Err(StoreError::Invalid(_)),
    ));
    let auth = reader.auth_snapshot().await.unwrap();
    for key in auth.api_keys {
        let ApiKeyScope::Groups(groups) = key.scope;
        assert!(!groups.contains(&id));
    }
    assert_eq!(
        reader
            .settings()
            .values(settings)
            .await
            .unwrap()
            .ids("default_api_key_groups"),
        [public]
    );

    accounts
        .set_account_groups(direct.account, &[public, id])
        .await
        .unwrap();
    let recreated = keys
        .create_scoped("native-grants-denied", None, &scope, direct.account)
        .await
        .unwrap()
        .record
        .id;
    writer
        .settings()
        .set(
            settings,
            &[("default_api_key_groups".into(), Some(json!([id, public])))],
        )
        .await
        .unwrap();
    let before = reader.runtime_versions(false).await.unwrap().0;
    assert_eq!(
        accounts
            .set_account_groups(direct.account, &[])
            .await
            .unwrap(),
        [recreated]
    );
    assert!(reader.runtime_versions(false).await.unwrap().0 > before);
    assert!(
        peer.account_groups(direct.account)
            .await
            .unwrap()
            .is_empty()
    );
    let available = peer.usable_groups(direct.account).await.unwrap();
    assert!(!available.contains(&id));
    assert!(available.contains(&public));
    let auth = reader.auth_snapshot().await.unwrap();
    let binding = &auth
        .api_keys
        .iter()
        .find(|key| key.id == recreated)
        .unwrap()
        .scope;
    assert_eq!(binding, &ApiKeyScope::Groups(Vec::new()));
    assert_eq!(
        reader
            .settings()
            .values(settings)
            .await
            .unwrap()
            .ids("default_api_key_groups"),
        [public]
    );
    assert!(matches!(
        peer.usable_groups(-9999).await,
        Err(StoreError::NotFound(_))
    ));

    let private_only = [id];
    let public_only = [public];
    let (left, right) = tokio::join!(
        Box::pin(accounts.set_account_groups(direct.account, &private_only)),
        Box::pin(peer.set_account_groups(direct.account, &public_only)),
    );
    left.unwrap();
    right.unwrap();
    let final_grants = peer.account_groups(direct.account).await.unwrap();
    assert!(final_grants == private_only || final_grants == public_only);
}

pub(super) async fn check_group_delete(
    writer: &NetworkStore,
    reader: &NetworkStore,
    master: &SecretKey,
    upstream: i64,
) {
    let groups = writer.routing_groups();
    let remote = reader.routing_groups();
    let id = groups.create("native-delete-group", None).await.unwrap();
    let group = GroupRef::Id(id);
    groups
        .set_visibility(&group, Visibility::Public)
        .await
        .unwrap();
    groups
        .join(id, upstream, crate::DEFAULT_PLACE)
        .await
        .unwrap();
    groups
        .set_model_enabled(&group, "native-model", false)
        .await
        .unwrap();

    let account = -9100;
    let key = writer
        .api_keys(master)
        .create_scoped(
            "native-delete-key",
            None,
            &ApiKeyScope::Groups(vec![id, -9100]),
            account,
        )
        .await
        .unwrap()
        .record
        .id;
    let scope = SettingsScope::Account(account);
    let defaults = [("default_api_key_groups".into(), Some(json!([id])))];
    writer.settings().set(scope, &defaults).await.unwrap();
    let before = reader.runtime_versions(true).await.unwrap();
    let blocked = remote.delete(&group, false).await.unwrap().unwrap();
    assert_eq!(blocked.api_keys, [key]);
    assert_eq!(reader.runtime_versions(true).await.unwrap(), before);

    assert_eq!(groups.delete(&group, true).await.unwrap(), None);
    assert!(matches!(
        remote.resolve(&group).await,
        Err(StoreError::NotFound(_))
    ));
    let after = reader.runtime_versions(true).await.unwrap();
    assert!(after.0 > before.0 && after.1 > before.1);
    let auth = reader.auth_snapshot().await.unwrap();
    assert_eq!(
        auth.api_keys
            .into_iter()
            .find(|row| row.id == key)
            .unwrap()
            .scope,
        ApiKeyScope::Groups(vec![-9100])
    );
    let routing = reader.routing_snapshot(master).await.unwrap();
    assert!(
        routing.memberships[&upstream]
            .iter()
            .all(|(group, _)| *group != id)
    );
    assert!(
        routing
            .disabled_models
            .iter()
            .all(|(group, _)| *group != id)
    );
    assert!(
        !reader
            .settings()
            .values(scope)
            .await
            .unwrap()
            .is_set("default_api_key_groups")
    );
    assert!(matches!(
        reader.settings().set(scope, &defaults).await,
        Err(StoreError::Invalid(_)),
    ));

    let id = groups
        .create("native-delete-settings-race", None)
        .await
        .unwrap();
    let group = GroupRef::Id(id);
    groups
        .set_visibility(&group, Visibility::Public)
        .await
        .unwrap();
    let defaults = [("default_api_key_groups".into(), Some(json!([id])))];
    let settings = reader.settings();
    let (deleted, written) =
        tokio::join!(groups.delete(&group, false), settings.set(scope, &defaults));
    assert_eq!(deleted.unwrap(), None);
    assert!(written.is_ok() || matches!(written, Err(StoreError::Invalid(_))));
    assert!(
        !settings
            .values(scope)
            .await
            .unwrap()
            .is_set("default_api_key_groups")
    );
}
