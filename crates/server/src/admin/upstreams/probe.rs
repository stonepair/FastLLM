//! Testing an upstream's models against its upstream, and listing the
//! models an upstream serves.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use fastllm_protocol::relay::Protocol;
use fastllm_providers::Provider;

use super::types::{
    ApplyListing, ListModelsRequest, ListedModel, ModelTest, TestDraftModelRequest,
    TestModelRequest,
};
use super::{blank_to_none, record};
use crate::admin::error::store_error;
use crate::admin::{Admin, AdminError};
use crate::state::AppState;

/// Admin checks against an upstream give up after this long.
const CHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

fn provider_label(p: Provider) -> &'static str {
    match p {
        Provider::Azure => "Azure",
        Provider::Bedrock => "Bedrock",
        Provider::Vertex => "Vertex AI",
        _ => "this upstream",
    }
}

/// A short reason from an upstream error body: its `error.message` or
/// `message` when it is JSON, else the start of the text.
fn reason(body: &str) -> String {
    let parsed: Option<serde_json::Value> = serde_json::from_str(body).ok();
    let msg = parsed.as_ref().and_then(|v| {
        v.pointer("/error/message")
            .or_else(|| v.get("message"))
            .or_else(|| v.get("error"))
            .and_then(serde_json::Value::as_str)
    });
    let text = msg.unwrap_or(body).trim();
    text.chars().take(200).collect()
}

/// Lists the upstream's models with `key` (see
/// [`crate::relay::upstream_auth::check_key`]).
async fn check(
    client: &reqwest::Client,
    provider: Provider,
    protocol: Protocol,
    base_url: &str,
    key: &str,
    shared_tokens: Option<&crate::relay::oauth_cache::SharedOAuthTokens>,
) -> Result<crate::relay::upstream_auth::Checked, crate::error::UpstreamError> {
    let cred = provider
        .credential(key)
        .map_err(|e| crate::error::UpstreamError::new(crate::error::UpstreamFailure::Config, e))?;
    let tokens = crate::relay::upstream_auth::TokenCache::default();
    let target = crate::relay::upstream_auth::Target {
        client,
        provider,
        base_url,
        protocol,
        cred: &cred,
        tokens: &tokens,
        shared_tokens,
    };
    crate::relay::upstream_auth::check_key(target, CHECK_TIMEOUT).await
}

/// Tests a model on the upstream with a real request (see
/// [`crate::relay::model_test`]): it is logged in the request log as a
/// test, and its outcome feeds the key's health like a client request's
/// would. Disabled upstreams can be tested too. Billed to the account of
/// the admin who runs it (see [`crate::relay::model_test`]).
pub(in crate::admin) async fn test(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    body: Result<Option<Json<TestModelRequest>>, JsonRejection>,
) -> Result<Json<ModelTest>, AdminError> {
    let body = body
        .map_err(|e| AdminError::BadRequest(e.body_text()))?
        .map(|Json(b)| b)
        .unwrap_or_default();
    let payer = test_payer(&st, &who).await?;
    let rec = record(&st, id).await?;
    if rec.key.is_none() {
        return Err(AdminError::BadRequest(format!("upstream {id} has no key")));
    }
    let upstream = st
        .sendable(rec)
        .map_err(|e| AdminError::BadRequest(format!("{e:#}")))?;
    // Any name may be tested, not only the upstream's models: an admin
    // tries an upstream's model before adding it. One the upstream does
    // not map is sent upstream as it is.
    let model = match blank_to_none(body.model) {
        Some(m) => m,
        None => upstream
            .models
            .first()
            .cloned()
            .ok_or_else(|| AdminError::BadRequest(format!("upstream {id} has no models")))?,
    };
    Ok(Json(
        run_test(st, upstream, &model, body.stream, payer).await,
    ))
}

/// Tests a model with the settings typed into the new-upstream form.
pub(in crate::admin) async fn test_draft(
    who: Admin,
    State(st): State<Arc<AppState>>,
    body: Result<Json<TestDraftModelRequest>, JsonRejection>,
) -> Result<Json<ModelTest>, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let payer = test_payer(&st, &who).await?;
    let base_url = model_base_url(&body.base_url)?;
    let model = body.model.trim();
    if model.is_empty() || body.key.trim().is_empty() {
        return Err(AdminError::BadRequest(
            "give a model and an upstream key".into(),
        ));
    }
    let proxy = blank_to_none(body.proxy);
    let upstream = st
        .draft_upstream(
            body.protocol.into(),
            body.provider.into(),
            base_url,
            body.key.trim(),
            proxy.as_deref(),
        )
        .map_err(|e| AdminError::BadRequest(format!("{e:#}")))?;
    Ok(Json(
        run_test(st, upstream, model, body.stream, payer).await,
    ))
}

/// Tests are billed to the caller's own account.
async fn test_payer(st: &AppState, who: &Admin) -> Result<crate::billing::Payer, AdminError> {
    let Some(identity) = who.identity else {
        return Err(AdminError::BadRequest(
            "sign in to test a model: the request is billed to your own account".into(),
        ));
    };
    let account = st
        .members()
        .admin_account(identity)
        .await
        .map_err(store_error)?;
    Ok(crate::billing::Payer {
        user: account,
        org: None,
        member: None,
        api_key: None,
        project: None,
    })
}

async fn run_test(
    st: Arc<AppState>,
    upstream: Arc<crate::state::Upstream>,
    model: &str,
    stream: bool,
    payer: crate::billing::Payer,
) -> ModelTest {
    let t = crate::relay::model_test::run(
        &st,
        upstream,
        model,
        stream,
        fastllm_store::Origin::Test,
        Some((payer, st.clone())),
    )
    .await;
    ModelTest {
        model: t.model,
        stream: t.stream,
        ok: t.ok,
        status: t.status,
        latency_ms: t.latency_ms,
        first_byte_ms: t.first_byte_ms,
        error: t.error,
        reply: t.reply,
        input_tokens: t.usage.total_input(),
        output_tokens: t.usage.total_output(),
        request_id: t.request_id,
    }
}

/// Model ids in an upstream's model listing: OpenAI and Anthropic answer
/// `{"data": [{"id"}]}`, Gemini `{"models": [{"name": "models/…"}]}`.
fn model_ids(body: &str) -> Option<Vec<String>> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let mut ids: Vec<String> = if let Some(data) = v.get("data").and_then(|d| d.as_array()) {
        data.iter()
            .filter_map(|m| m.get("id")?.as_str())
            .map(str::to_owned)
            .collect()
    } else {
        v.get("models")?
            .as_array()?
            .iter()
            .filter_map(|m| m.get("name")?.as_str())
            .map(|n| n.strip_prefix("models/").unwrap_or(n).to_owned())
            .collect()
    };
    ids.sort();
    ids.dedup();
    Some(ids)
}

/// Fetches the model list from an upstream, for filling in an upstream's
/// models. Works before the upstream exists (with a typed key) or for an
/// existing one (with its stored key).
pub(in crate::admin) async fn list_models(
    _: Admin,
    State(st): State<Arc<AppState>>,
    body: Result<Json<ListModelsRequest>, JsonRejection>,
) -> Result<Json<Vec<ListedModel>>, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let base_url = model_base_url(&body.base_url)?;
    let mut proxy = blank_to_none(body.proxy);
    let mut provider: Provider = body.provider.unwrap_or_default().into();
    let key = match (blank_to_none(body.key), body.upstream_id) {
        (Some(k), _) => k,
        (None, Some(id)) => {
            let rec = record(&st, id).await?;
            proxy = proxy.or(rec.proxy);
            if body.provider.is_none() {
                provider = rec.provider;
            }
            rec.key
                .map(|k| k.secret)
                .ok_or_else(|| AdminError::BadRequest(format!("upstream {id} has no key")))?
        }
        (None, None) => {
            return Err(AdminError::BadRequest(
                "give a key, or the upstream whose key to use".into(),
            ));
        }
    };
    list(
        &st,
        provider,
        body.protocol.into(),
        &base_url,
        &key,
        proxy.as_deref(),
    )
    .await
    .map(|ids| Json(newest_first(ids, |id| st.model_release_date(id))))
}

fn model_base_url(value: &str) -> Result<String, AdminError> {
    let base_url = value.trim().trim_end_matches('/');
    if !(base_url.starts_with("http://") || base_url.starts_with("https://")) {
        return Err(AdminError::BadRequest(
            "base_url must start with http:// or https://".into(),
        ));
    }
    Ok(base_url.to_owned())
}

/// `ids` with their release dates, the newest first; models the catalog
/// does not date after every dated one, by name.
fn newest_first(
    ids: Vec<String>,
    release_date: impl Fn(&str) -> Option<String>,
) -> Vec<ListedModel> {
    let mut out: Vec<ListedModel> = ids
        .into_iter()
        .map(|id| ListedModel {
            released: release_date(&id),
            id,
        })
        .collect();
    out.sort_by(|a, b| b.released.cmp(&a.released).then_with(|| a.id.cmp(&b.id)));
    out
}

/// The model ids `key` lists at the upstream, or why there are none.
async fn list(
    st: &AppState,
    provider: Provider,
    protocol: Protocol,
    base_url: &str,
    key: &str,
    proxy: Option<&str>,
) -> Result<Vec<String>, AdminError> {
    let client = st
        .admin_client(proxy)
        .map_err(|e| AdminError::BadRequest(format!("{e:#}")))?;
    let checked = check(
        &client,
        provider,
        protocol,
        base_url,
        key,
        st.oauth_tokens(),
    )
    .await
    .map_err(|e| {
        AdminError::BadRequest(format!(
            "could not reach the upstream: {}",
            crate::error::Chain(&e)
        ))
    })?;
    let crate::relay::upstream_auth::Checked::Listed { status, body: text } = checked else {
        return Err(AdminError::BadRequest(format!(
            "{} does not list models here; enter them by hand",
            provider_label(provider)
        )));
    };
    if !(200..300).contains(&status) {
        return Err(AdminError::BadRequest(format!(
            "the upstream answered {status}: {}",
            reason(&text)
        )));
    }
    model_ids(&text).ok_or_else(|| {
        AdminError::BadRequest("the upstream's model list was not understood".into())
    })
}

/// Lists the upstream's models with its key and records the
/// listing (see [`fastllm_core::listing`]): models it no longer lists are
/// no longer routed to the upstream, new ones are offered. Answers to the
/// previous check (kept, ignored) are dropped: each check is decided
/// afresh. Changes no
/// model by itself; a failed listing changes nothing.
pub(in crate::admin) async fn check_listing(
    _: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<super::Upstream>, AdminError> {
    let rec = record(&st, id).await?;
    let key = rec
        .key
        .as_ref()
        .map(|k| k.secret.clone())
        .ok_or_else(|| AdminError::BadRequest(format!("upstream {id} has no key")))?;
    let listed = list(
        &st,
        rec.provider,
        rec.protocol,
        &rec.base_url,
        &key,
        rec.proxy.as_deref(),
    )
    .await?;
    if listed.is_empty() {
        // An empty answer is more likely a broken listing than an upstream
        // that serves nothing; acting on it would take every model away.
        return Err(AdminError::BadRequest(
            "the upstream listed no models; nothing was recorded".into(),
        ));
    }
    let mut l = fastllm_core::listing::Listing::of(&rec.settings);
    l.checked_at = Some(fastllm_core::clock::unix_millis());
    l.listed = listed.into_iter().collect();
    // An answer lasts one check: a model still missing from the new
    // listing, or still new in it, is reported again for the admin to
    // decide again.
    l.kept.clear();
    l.ignored.clear();
    save_listing(&st, id, &l).await
}

/// Acts on the last check: adds or ignores new models, removes or keeps
/// delisted ones. Names not in the matching list of the last check are
/// refused, so a stale page cannot remove a model listed again since.
pub(in crate::admin) async fn apply_listing(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path(id): Path<i64>,
    body: Result<Json<ApplyListing>, JsonRejection>,
) -> Result<Json<super::Upstream>, AdminError> {
    let Json(body) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let rec = record(&st, id).await?;
    let mut l = fastllm_core::listing::Listing::of(&rec.settings);
    if l.checked_at.is_none() {
        return Err(AdminError::BadRequest(
            "check the upstream's models first".into(),
        ));
    }
    let pairs = || super::model_pairs(&rec);
    let new = l.new_models(pairs());
    let delisted = l.delisted(pairs());
    let not_in = |names: &[String], from: &[String], what: &str| {
        names
            .iter()
            .find(|n| !from.contains(n))
            .map(|n| AdminError::BadRequest(format!("`{n}` is not {what}")))
    };
    if let Some(e) = not_in(&body.add, &new, "a new upstream model")
        .or_else(|| not_in(&body.ignore, &new, "a new upstream model"))
        .or_else(|| not_in(&body.remove, &delisted, "delisted upstream"))
        .or_else(|| not_in(&body.keep, &delisted, "delisted upstream"))
    {
        return Err(e);
    }
    l.ignored.extend(body.ignore.iter().cloned());
    l.kept.extend(body.keep.iter().cloned());
    // Answers about models no longer on the upstream or the listing are
    // dropped, so the lists do not grow forever.
    let removed: std::collections::HashSet<&String> = body.remove.iter().collect();
    let remaining: std::collections::HashSet<&str> = rec
        .models
        .iter()
        .map(|m| m.model.as_str())
        .filter(|m| !removed.iter().any(|r| r.as_str() == *m))
        .chain(body.add.iter().map(String::as_str))
        .collect();
    l.kept.retain(|m| remaining.contains(m.as_str()));
    let listed = l.listed.clone();
    l.ignored.retain(|m| listed.contains(m));
    if body.add.is_empty() && body.remove.is_empty() {
        return save_listing(&st, id, &l).await;
    }
    let mut models: Vec<(String, Option<String>)> = rec
        .models
        .iter()
        .filter(|m| !removed.contains(&m.model))
        .map(|m| (m.model.clone(), m.upstream_model.clone()))
        .collect();
    models.extend(body.add.iter().map(|m| (m.clone(), None)));
    save_models(&st, &who, rec, models, Some(&l)).await
}

/// `DELETE /api/admin/upstreams/{id}/models/{model}`: removes one model
/// (client name) from the upstream. Its last model cannot go: an upstream
/// serves at least one.
pub(in crate::admin) async fn delete_model(
    who: Admin,
    State(st): State<Arc<AppState>>,
    Path((id, model)): Path<(i64, String)>,
) -> Result<Json<super::Upstream>, AdminError> {
    let rec = record(&st, id).await?;
    if !rec.models.iter().any(|m| m.model == model) {
        return Err(AdminError::NotFound(format!(
            "upstream {id} does not serve `{model}`"
        )));
    }
    if rec.models.len() == 1 {
        return Err(AdminError::BadRequest(
            "an upstream needs at least one model; delete the upstream instead".into(),
        ));
    }
    let models = rec
        .models
        .iter()
        .filter(|m| m.model != model)
        .map(|m| (m.model.clone(), m.upstream_model.clone()))
        .collect();
    let mut l = fastllm_core::listing::Listing::of(&rec.settings);
    let listing = (l.checked_at.is_some()).then(|| {
        l.kept.remove(&model);
        l
    });
    save_models(&st, &who, rec, models, listing.as_ref()).await
}

/// Replaces the upstream's models with `models`, through the store's
/// update like an edit (its other settings, groups and key are kept),
/// with `listing` when given. A test model no longer served falls back
/// to the first. Audited as an upstream update.
async fn save_models(
    st: &Arc<AppState>,
    who: &Admin,
    rec: fastllm_store::UpstreamRecord,
    models: Vec<(String, Option<String>)>,
    listing: Option<&fastllm_core::listing::Listing>,
) -> Result<Json<super::Upstream>, AdminError> {
    let id = rec.id;
    let before = super::get(st, id).await?;
    let mut settings = rec.settings;
    if let Some(l) = listing {
        settings.insert(fastllm_core::listing::SETTING.into(), l.to_value());
    }
    if settings
        .get("test_model")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|t| !models.iter().any(|(m, _)| m == t))
    {
        settings.remove("test_model");
    }
    let ch = fastllm_store::NewUpstream {
        name: rec.name,
        protocol: rec.protocol,
        provider: rec.provider,
        base_url: rec.base_url,
        proxy: rec.proxy,
        enabled: rec.enabled,
        settings,
        remark: rec.remark,
        models,
        key: None,
    };
    st.upstreams()
        .update(id, &ch)
        .await
        .map_err(crate::admin::error::store_error)?;
    crate::admin::reload_routes(st).await?;
    let view = super::get(st, id).await?;
    crate::admin::audit(
        st,
        who,
        "upstream.update",
        "upstream",
        Some(id),
        super::audit_snapshot(&before),
        super::audit_snapshot(&view),
    )
    .await;
    Ok(Json(view))
}

/// Stores `l` as upstream `id`'s listing and reloads routing. Not audited
/// on its own: what it changes for routing shows on the upstream, and the
/// models themselves change only through an audited update.
async fn save_listing(
    st: &AppState,
    id: i64,
    l: &fastllm_core::listing::Listing,
) -> Result<Json<super::Upstream>, AdminError> {
    st.upstreams()
        .set_setting(id, fastllm_core::listing::SETTING, Some(&l.to_value()))
        .await
        .map_err(crate::admin::error::store_error)?;
    crate::admin::reload_routes(st).await?;
    tracing::info!(
        upstream = id,
        listed = l.listed.len(),
        "recorded the upstream's model listing"
    );
    Ok(Json(super::get(st, id).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upstream_models_are_listed_newest_first() {
        let ids = ["zz-unknown", "gpt-4o", "aa-unknown", "openai/gpt-4o-mini"]
            .map(str::to_owned)
            .to_vec();
        let dates = std::collections::HashMap::from([
            ("gpt-4o".into(), "2024-05-13".into()),
            ("gpt-4o-mini".into(), "2024-07-18".into()),
        ]);
        let order: Vec<String> = newest_first(ids, |id| {
            fastllm_core::catalog::release_date_of(&dates, id).map(str::to_owned)
        })
        .into_iter()
        .map(|m| m.id)
        .collect();
        assert_eq!(
            order,
            ["openai/gpt-4o-mini", "gpt-4o", "aa-unknown", "zz-unknown"]
        );
    }

    #[test]
    fn model_ids_of_each_protocol() {
        let openai = r#"{"object":"list","data":[{"id":"gpt-4o"},{"id":"gpt-4o-mini"}]}"#;
        assert_eq!(model_ids(openai).unwrap(), ["gpt-4o", "gpt-4o-mini"]);
        let gemini =
            r#"{"models":[{"name":"models/gemini-2.5-pro"},{"name":"models/gemini-2.5-flash"}]}"#;
        assert_eq!(
            model_ids(gemini).unwrap(),
            ["gemini-2.5-flash", "gemini-2.5-pro"]
        );
        assert!(model_ids("not json").is_none());
    }

    #[test]
    fn reasons_come_from_error_bodies() {
        assert_eq!(
            reason(r#"{"error":{"message":"Incorrect API key"}}"#),
            "Incorrect API key"
        );
        assert_eq!(reason(r#"{"message":"nope"}"#), "nope");
        assert_eq!(reason("  Bad Gateway "), "Bad Gateway");
    }
}
