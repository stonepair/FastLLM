//! Checks the official price feed and manages explicit catalog activation.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::rejection::JsonRejection;
use axum::{
    Json,
    extract::{RawQuery, State},
    http::StatusCode,
};
use fastllm_core::{catalog, pricing::Price};
use fastllm_store::{CatalogState, CatalogVersion};
use reqwest::header::{self, HeaderValue};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::prices::{ModelPrice, PriceSource};
use super::{Admin, AdminError, audit, query_params, snapshot, store_error};
use crate::state::AppState;

const PRICE_FEED: &str = "https://fastllm.vip/price-catalog.json";
const SYNC_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_CATALOG_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct CatalogRevision {
    version: String,
    date: String,
}

impl From<&CatalogVersion> for CatalogRevision {
    fn from(version: &CatalogVersion) -> Self {
        Self {
            version: version.version.clone(),
            date: version.source_date.clone(),
        }
    }
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct PriceCatalog {
    enabled: bool,
    models: u32,
    generation: i32,
    active: Option<CatalogRevision>,
    previous: Option<CatalogRevision>,
    /// The date of the active catalog.
    date: Option<String>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct CatalogUpdate {
    generation: i32,
    version: String,
    date: String,
    changes: Vec<CatalogChange>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct CatalogChange {
    model: String,
    before: Option<ModelPrice>,
    after: Option<ModelPrice>,
    rates_changed: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CatalogApply {
    generation: i32,
    version: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CatalogRollback {
    generation: i32,
}

pub(super) async fn current(
    _: Admin,
    State(st): State<Arc<AppState>>,
) -> Result<Json<PriceCatalog>, AdminError> {
    let (state, entries) = st.store().pricing().catalog().await.map_err(store_error)?;
    let active = state.active.as_ref().map(CatalogRevision::from);
    Ok(Json(PriceCatalog {
        enabled: st.builtin_prices(),
        models: u32::try_from(entries.as_ref().map_or(0, Vec::len)).unwrap_or(u32::MAX),
        generation: state.generation,
        date: active.as_ref().map(|revision| revision.date.clone()),
        active,
        previous: state.previous.as_ref().map(CatalogRevision::from),
    }))
}

#[derive(Deserialize, Serialize)]
struct OfficialPublication {
    schema: u32,
    catalog: catalog::Document,
    suppliers: BTreeMap<String, SupplierQuotes>,
}

#[derive(Deserialize, Serialize)]
pub(super) struct SupplierQuotes {
    id: String,
    name: String,
    kind: String,
    status: String,
    quotes: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct SupplierPublication<T> {
    suppliers: BTreeMap<String, T>,
}

#[derive(Deserialize)]
struct SupplierName {
    name: String,
    kind: String,
}

pub(super) async fn suppliers(
    _: Admin,
    State(st): State<Arc<AppState>>,
) -> Result<Json<BTreeMap<String, String>>, AdminError> {
    let publication: Option<SupplierPublication<SupplierName>> = stored_publication(&st).await?;
    Ok(Json(
        publication
            .into_iter()
            .flat_map(|publication| publication.suppliers)
            .filter(|(_, source)| source.kind == "supplier")
            .map(|(id, source)| (id, source.name))
            .collect(),
    ))
}

pub(super) async fn sources(
    _: Admin,
    State(st): State<Arc<AppState>>,
    RawQuery(query): RawQuery,
) -> Result<Json<BTreeMap<String, SupplierQuotes>>, AdminError> {
    let params = query_params(query.as_deref());
    let selected = params.get("suppliers");
    let publication: Option<SupplierPublication<SupplierQuotes>> = stored_publication(&st).await?;
    Ok(Json(
        publication
            .into_iter()
            .flat_map(|publication| publication.suppliers)
            .filter(|(id, source)| {
                source.kind == "supplier"
                    && selected
                        .is_none_or(|suppliers| suppliers.split(',').any(|selected| selected == id))
            })
            .collect(),
    ))
}

pub(super) async fn supplier_quotes(
    st: &AppState,
    supplier: &str,
) -> Result<Vec<serde_json::Value>, AdminError> {
    let publication: Option<SupplierPublication<SupplierQuotes>> = stored_publication(st).await?;
    Ok(publication
        .and_then(|mut publication| publication.suppliers.remove(supplier))
        .filter(|source| source.kind == "supplier")
        .map_or_else(Vec::new, |source| source.quotes))
}

async fn local_publication(st: &AppState) -> Result<Option<OfficialPublication>, AdminError> {
    stored_publication(st).await
}

async fn stored_publication<T: DeserializeOwned>(st: &AppState) -> Result<Option<T>, AdminError> {
    let publication = st
        .store()
        .pricing()
        .official_catalog()
        .await
        .map_err(store_error)?;
    publication
        .as_deref()
        .map(serde_json::from_str)
        .transpose()
        .map_err(AdminError::internal)
}

pub(crate) async fn sync(st: &AppState) -> anyhow::Result<Duration> {
    initialize(st).await?;
    let delay = sync_from(st, PRICE_FEED, SYNC_INTERVAL).await?;
    initialize(st).await?;
    Ok(delay)
}

async fn sync_from(st: &AppState, url: &str, interval: Duration) -> Result<Duration, AdminError> {
    let pricing = st.store().pricing();
    let state = pricing
        .official_catalog_state()
        .await
        .map_err(store_error)?;
    let now = fastllm_core::clock::unix_secs();
    if state.checked_at > 0 {
        let elapsed = u64::try_from(now.saturating_sub(state.checked_at)).unwrap_or_default();
        let remaining = interval.saturating_sub(Duration::from_secs(elapsed));
        if !remaining.is_zero() {
            return Ok(remaining);
        }
    }
    let publication = fetch(url, state.etag.as_deref()).await?;
    let serialized = publication
        .as_ref()
        .map(|(body, _)| serde_json::to_string(body))
        .transpose()
        .map_err(AdminError::internal)?;
    let snapshot = publication
        .as_ref()
        .zip(serialized.as_deref())
        .map(|((_, etag), body)| (body, etag.as_deref()));
    pricing
        .save_official_catalog(state.generation, snapshot, now)
        .await
        .map_err(store_error)?;
    Ok(interval)
}

fn official_publication(body: &[u8]) -> Result<OfficialPublication, AdminError> {
    let report: OfficialPublication = serde_json::from_slice(body).map_err(feed_error)?;
    if report.schema != 1 {
        return Err(feed_error("unsupported price publication schema"));
    }
    report.catalog.validate().map_err(feed_error)?;
    if report.suppliers.is_empty()
        || report.suppliers.iter().any(|(id, source)| {
            id.is_empty()
                || id != &source.id
                || source.name.trim().is_empty()
                || !matches!(source.kind.as_str(), "supplier" | "official" | "evidence")
                || !matches!(source.status.as_str(), "current" | "stale" | "unavailable")
                || (source.status != "unavailable" && source.quotes.is_empty())
                || source.quotes.iter().any(|quote| {
                    quote["model"].as_str().is_none_or(str::is_empty) || !quote["rates"].is_array()
                })
        })
    {
        return Err(feed_error("incomplete supplier price publication"));
    }
    Ok(report)
}

pub(super) async fn check(
    _: Admin,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Option<CatalogUpdate>>, AdminError> {
    Ok(Json(check_from(&st, PRICE_FEED).await?))
}

async fn check_from(st: &AppState, url: &str) -> Result<Option<CatalogUpdate>, AdminError> {
    // The user requested a fresh preview. Use the conditional request even
    // within the background sync interval, without activating the publication.
    sync_from(st, url, Duration::ZERO).await?;
    let (state, entries) = st.store().pricing().catalog().await.map_err(store_error)?;
    let Some(OfficialPublication {
        catalog: document, ..
    }) = local_publication(st).await?
    else {
        return Ok(None);
    };
    if state
        .active
        .is_some_and(|current| current.version == document.version)
    {
        return Ok(None);
    }
    let before: BTreeMap<_, _> = entries
        .iter()
        .flatten()
        .map(|e| (e.price.model.as_str(), (&e.price, Some(&e.info))))
        .collect();
    let after: BTreeMap<_, _> = document
        .models
        .iter()
        .map(|e| (e.price.model.as_str(), (&e.price, Some(&e.info))))
        .collect();
    let changes = before
        .keys()
        .chain(after.keys())
        .copied()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .filter_map(|model| {
            catalog_change(model, before.get(model).copied(), after.get(model).copied())
        })
        .collect();
    Ok(Some(CatalogUpdate {
        generation: state.generation,
        version: document.version,
        date: document.date,
        changes,
    }))
}

fn catalog_change(
    model: &str,
    before: Option<(&Price, Option<&catalog::Info>)>,
    after: Option<(&Price, Option<&catalog::Info>)>,
) -> Option<CatalogChange> {
    if before == after {
        return None;
    }
    let rates_changed = before.map(|(p, _)| p) != after.map(|(p, _)| p);
    Some(CatalogChange {
        model: model.to_owned(),
        before: before
            .map(|(p, info)| ModelPrice::from(p.clone()).with_source(PriceSource::Builtin, info)),
        after: after
            .map(|(p, info)| ModelPrice::from(p.clone()).with_source(PriceSource::Builtin, info)),
        rates_changed,
    })
}

pub(super) async fn apply(
    who: Admin,
    State(st): State<Arc<AppState>>,
    body: Result<Json<CatalogApply>, JsonRejection>,
) -> Result<StatusCode, AdminError> {
    let Json(input) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    let document = local_publication(&st)
        .await?
        .map(|publication| publication.catalog)
        .filter(|document| document.version == input.version)
        .ok_or_else(stale_preview)?;
    change(
        who,
        st,
        input.generation,
        Some((document, None)),
        "price_catalog.apply",
    )
    .await
}

pub(super) async fn rollback(
    who: Admin,
    State(st): State<Arc<AppState>>,
    body: Result<Json<CatalogRollback>, JsonRejection>,
) -> Result<StatusCode, AdminError> {
    let Json(input) = body.map_err(|e| AdminError::BadRequest(e.body_text()))?;
    change(who, st, input.generation, None, "price_catalog.rollback").await
}

fn stale_preview() -> AdminError {
    AdminError::Conflict("price catalog changed; check for updates again".into())
}

async fn change(
    who: Admin,
    st: Arc<AppState>,
    generation: i32,
    publication: Option<(catalog::Document, Option<String>)>,
    action: &'static str,
) -> Result<StatusCode, AdminError> {
    // Finish the committed change even if the admin disconnects.
    tokio::spawn(async move {
        let mut pending = st.catalog_refresh_pending.write().await;
        let was_pending = *pending;
        *pending = true;
        let publication = publication
            .as_ref()
            .map(|(doc, etag)| (doc, etag.as_deref()));
        let change = st
            .store()
            .pricing()
            .change_catalog(generation, publication)
            .await
            .map_err(store_error)?;
        let Some((before, after)) = change else {
            *pending = was_pending;
            return Err(stale_preview());
        };
        let revision = |state: &CatalogState| state.active.as_ref().map(CatalogRevision::from);
        audit(
            &st,
            &who,
            action,
            "price_catalog",
            None,
            snapshot(&revision(&before)),
            snapshot(&revision(&after)),
        )
        .await;
        match st.reload_billing().await {
            Ok(()) => *pending = false,
            Err(error) => {
                tracing::warn!(%error, action, "billing refresh pending after catalog commit")
            }
        }
        Ok(StatusCode::NO_CONTENT)
    })
    .await
    .map_err(AdminError::internal)?
}

pub(crate) async fn initialize(st: &AppState) -> anyhow::Result<()> {
    let pricing = st.store().pricing();
    let state = pricing.catalog_state().await?;
    if state.active.is_some() {
        let mut pending = st.catalog_refresh_pending.write().await;
        if *pending {
            st.reload_billing().await?;
            *pending = false;
        }
        return Ok(());
    }
    let Some(OfficialPublication {
        catalog: document, ..
    }) = local_publication(st).await?
    else {
        return Ok(());
    };

    let mut pending = st.catalog_refresh_pending.write().await;
    // The generation check protects a concurrent first install or manual apply.
    pricing
        .change_catalog(state.generation, Some((&document, None)))
        .await?;
    *pending = true;
    st.reload_billing().await?;
    *pending = false;
    Ok(())
}

async fn fetch(
    url: &str,
    etag: Option<&str>,
) -> Result<Option<(OfficialPublication, Option<String>)>, AdminError> {
    let client = feed_client()?;
    let mut request = client.get(url).header(header::CACHE_CONTROL, "no-cache");
    if let Some(etag) = etag {
        request = request.header(header::IF_NONE_MATCH, etag);
    }
    let response = request.send().await.map_err(feed_error)?;
    if response.status() == StatusCode::NOT_MODIFIED && etag.is_some() {
        return Ok(None);
    }
    if response.status() != StatusCode::OK {
        return Err(feed_error(response.status()));
    }
    let etag = response_etag(&response);
    let body = feed_body(response).await?;
    Ok(Some((official_publication(&body)?, etag)))
}

fn response_etag(response: &reqwest::Response) -> Option<String> {
    response
        .headers()
        .get(header::ETAG)
        .and_then(|tag| HeaderValue::to_str(tag).ok())
        .filter(|tag| tag.len() <= 512)
        .map(str::to_owned)
}

fn feed_client() -> Result<reqwest::Client, AdminError> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(AdminError::internal)
}

async fn feed_body(mut response: reqwest::Response) -> Result<Vec<u8>, AdminError> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(feed_error)? {
        if body.len() + chunk.len() > MAX_CATALOG_BYTES {
            return Err(feed_error("publication exceeds the size limit"));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn feed_error(error: impl std::fmt::Display) -> AdminError {
    tracing::warn!(%error, "official price feed check failed");
    AdminError::BadGateway("could not load the official price catalog".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, http::HeaderMap, response::IntoResponse, routing::get};

    fn envelope(document: &catalog::Document) -> anyhow::Result<String> {
        let suppliers = ["bedrock", "another-supplier"]
            .into_iter()
            .map(|id| {
                (
                    id,
                    serde_json::json!({
                        "id": id,
                        "name": id,
                        "kind": "supplier",
                        "status": "current",
                        "quotes": [{"model": "model", "rates": [{"kind": "input"}]}],
                    }),
                )
            })
            .collect::<BTreeMap<_, _>>();
        Ok(serde_json::to_string(&serde_json::json!({
            "schema": 1, "catalog": document, "suppliers": suppliers,
        }))?)
    }

    #[tokio::test]
    async fn supplier_directory_and_selected_prices_stay_separate() -> anyhow::Result<()> {
        let store =
            fastllm_store::Store::in_memory(fastllm_store::SecretKey::generate()?.0).await?;
        let state =
            Arc::new(AppState::new(store.clone(), crate::Settings::from_lookup(|_| None)?).await?);
        let body = serde_json::json!({"suppliers": {
            "bedrock": {"id":"bedrock", "name":"Amazon Bedrock", "kind":"supplier", "status":"current", "quotes":[{"model":"bedrock-model","rates":[]}]},
            "vertex": {"id":"vertex", "name":"Vertex AI", "kind":"supplier", "status":"current", "quotes":[{"model":"vertex-model","rates":[]}]},
            "evidence": {"id":"evidence", "name":"Evidence", "kind":"evidence", "status":"current", "quotes":[]}
        }}).to_string();
        store
            .pricing()
            .save_official_catalog(0, Some((&body, None)), 1)
            .await?;
        let admin = Admin {
            actor: fastllm_store::Actor::Cli,
            source: fastllm_store::Source::Cli,
            role: fastllm_core::access::PlatformRole::Owner,
            ip: None,
            client: None,
            member: None,
            identity: None,
            login: None,
        };
        let Json(names) = suppliers(admin.clone(), State(state.clone())).await?;
        assert_eq!(
            names,
            BTreeMap::from([
                ("bedrock".into(), "Amazon Bedrock".into()),
                ("vertex".into(), "Vertex AI".into()),
            ])
        );
        let Json(selected) = sources(
            admin,
            State(state),
            RawQuery(Some("suppliers=vertex%2Cevidence".into())),
        )
        .await?;
        assert_eq!(selected.len(), 1);
        assert_eq!(selected["vertex"].quotes[0]["model"], "vertex-model");
        Ok(())
    }

    #[tokio::test]
    async fn supplier_sync_preserves_the_local_snapshot_when_the_website_fails()
    -> anyhow::Result<()> {
        let store =
            fastllm_store::Store::in_memory(fastllm_store::SecretKey::generate()?.0).await?;
        let state = AppState::new(store.clone(), crate::Settings::from_lookup(|_| None)?).await?;
        let pricing = store.pricing();
        assert!(pricing.official_catalog().await?.is_none());

        let catalog = catalog::Document::from_litellm(
            r#"{"model":{"mode":"chat","input_cost_per_token":0.000001,"output_cost_per_token":0}}"#,
            "2026-12-21".into(),
        ).map_err(anyhow::Error::msg)?;
        let document = envelope(&catalog)?;
        let app = Router::new()
            .route(
                "/prices",
                get(move || async move { ([(header::ETAG, "\"supplier-test\"")], document) }),
            )
            .route(
                "/bad-data",
                get(|| async { r#"{"schema":1,"sources":{}}"# }),
            )
            .route(
                "/unavailable",
                get(|| async { StatusCode::SERVICE_UNAVAILABLE }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move { axum::serve(listener, app).await });

        assert_eq!(
            sync_from(&state, &format!("{base}/prices"), SYNC_INTERVAL).await?,
            SYNC_INTERVAL
        );
        let installed = pricing.official_catalog().await?;
        assert!(
            installed
                .as_ref()
                .is_some_and(|body| body.contains("bedrock"))
        );
        let metadata = pricing.official_catalog_state().await?;
        assert_eq!(metadata.etag.as_deref(), Some("\"supplier-test\""));
        // A recently synchronized database should not fetch again on startup.
        pricing
            .save_official_catalog(metadata.generation, None, metadata.checked_at - 60 * 60)
            .await?;
        let before_restart_check = pricing.official_catalog_state().await?;
        let delay = sync_from(&state, &format!("{base}/unavailable"), SYNC_INTERVAL).await?;
        assert!(delay <= Duration::from_secs(23 * 60 * 60));
        assert!(delay > Duration::from_secs(22 * 60 * 60));
        assert_eq!(
            pricing.official_catalog_state().await?.generation,
            before_restart_check.generation
        );

        // Manual checks fetch immediately, surface outages, and only preview the result.
        assert!(matches!(
            check_from(&state, &format!("{base}/unavailable")).await,
            Err(AdminError::BadGateway(_))
        ));
        assert_eq!(pricing.official_catalog().await?, installed);
        let preview = check_from(&state, &format!("{base}/prices"))
            .await?
            .ok_or_else(|| anyhow::anyhow!("manual check did not produce a preview"))?;
        assert_eq!(preview.version, catalog.version);
        assert!(pricing.catalog_state().await?.active.is_none());
        let after_manual_check = pricing.official_catalog_state().await?;
        assert!(after_manual_check.generation > before_restart_check.generation);

        // Make the daily check due while preserving the saved data.
        pricing
            .save_official_catalog(
                after_manual_check.generation,
                None,
                after_manual_check.checked_at - 24 * 60 * 60,
            )
            .await?;

        assert!(
            sync_from(&state, &format!("{base}/bad-data"), SYNC_INTERVAL)
                .await
                .is_err()
        );
        assert!(
            sync_from(&state, &format!("{base}/unavailable"), SYNC_INTERVAL)
                .await
                .is_err()
        );
        server.abort();
        assert_eq!(pricing.official_catalog().await?, installed);
        Ok(())
    }

    #[test]
    fn batch_reference_appears_in_preview_as_metadata() -> anyhow::Result<()> {
        let source = r#"{"m":{"mode":"chat","input_cost_per_token":0.000001,"output_cost_per_token":0.000002}}"#;
        let document = catalog::Document::from_litellm(source, "2026-12-21".into())
            .map_err(anyhow::Error::msg)?;
        let entry = &document.models[0];
        let mut after = entry.info.clone();
        after.batch_rates = catalog::batch_rates(&serde_json::json!({
            "input_cost_per_token_batches": 0.0000005,
            "output_cost_per_token_batches": 0.000001
        }));

        let change = catalog_change(
            "m",
            Some((&entry.price, Some(&entry.info))),
            Some((&entry.price, Some(&after))),
        )
        .ok_or_else(|| anyhow::anyhow!("missing catalog metadata diff"))?;
        let view = serde_json::to_value(change)?;
        assert_eq!(view["rates_changed"], false);
        assert_eq!(view["before"].get("batch_rates"), None);
        assert_eq!(view["after"]["batch_rates"][0]["rates"]["input"], 500_000);
        Ok(())
    }

    #[tokio::test]
    async fn local_admission_recovers_a_catalog_committed_before_reload() -> anyhow::Result<()> {
        let store =
            fastllm_store::Store::in_memory(fastllm_store::SecretKey::generate()?.0).await?;
        let baseline = catalog::Document::from_litellm(
            r#"{"gpt-4o-mini":{"mode":"chat","input_cost_per_token":0.00000015,"output_cost_per_token":0.0000006}}"#,
            "2026-12-20".into(),
        ).map_err(anyhow::Error::msg)?;
        let (_, initial) = store
            .pricing()
            .change_catalog(0, Some((&baseline, None)))
            .await?
            .ok_or_else(|| anyhow::anyhow!("first catalog was not installed"))?;
        assert!(initial.previous.is_none());
        let state = AppState::new(store.clone(), crate::Settings::from_lookup(|_| None)?).await?;
        let publication = catalog::Document::from_litellm(
            r#"{"gpt-4o-mini":{"mode":"chat","input_cost_per_token":0.000001,"output_cost_per_token":0}}"#,
            "2026-12-21".into(),
        ).map_err(anyhow::Error::msg)?;
        let baseline_price = state
            .ledger
            .model_price("gpt-4o-mini")
            .ok_or_else(|| anyhow::anyhow!("initial catalog price is missing"))?;

        let mut pending = state.catalog_refresh_pending.write().await;
        *pending = true;
        let (_, installed) = store
            .pricing()
            .change_catalog(initial.generation, Some((&publication, None)))
            .await?
            .ok_or_else(|| anyhow::anyhow!("catalog was not installed"))?;
        assert_eq!(
            installed.previous.as_ref().map(|v| v.version.as_str()),
            Some(baseline.version.as_str())
        );
        // Simulate a committed switch without a completed in-memory reload.
        drop(pending);
        assert_eq!(
            state.ledger.model_price("gpt-4o-mini"),
            Some(baseline_price.clone())
        );
        {
            let _ready = state.ready_local_catalog().await?;
            assert_eq!(
                state.ledger.model_price("gpt-4o-mini").map(|p| p.input),
                Some(1_000_000)
            );
        }

        let (_, rolled_back) = store
            .pricing()
            .change_catalog(installed.generation, None)
            .await?
            .ok_or_else(|| anyhow::anyhow!("catalog was not rolled back"))?;
        assert_eq!(
            rolled_back.active.as_ref().map(|v| v.version.as_str()),
            Some(baseline.version.as_str())
        );
        let (_, prices) = store.pricing().catalog().await?;
        let restored = prices
            .into_iter()
            .flatten()
            .find(|entry| entry.price.model == baseline_price.model);
        assert_eq!(restored.map(|entry| entry.price), Some(baseline_price));
        Ok(())
    }

    #[tokio::test]
    async fn initial_download_can_retry_and_restarts_use_the_saved_catalog() -> anyhow::Result<()> {
        let store =
            fastllm_store::Store::in_memory(fastllm_store::SecretKey::generate()?.0).await?;
        let settings = crate::Settings::from_lookup(|_| None)?;
        let state = AppState::new(store.clone(), settings.clone()).await?;
        let document = catalog::Document::from_litellm(
            r#"{"sample-model":{"mode":"chat","input_cost_per_token":0.000001,"output_cost_per_token":0}}"#,
            "2026-12-21".into(),
        ).map_err(anyhow::Error::msg)?;
        let version = document.version.clone();
        let body = envelope(&document)?;
        let app = Router::new()
            .route(
                "/unavailable",
                get(|| async { StatusCode::SERVICE_UNAVAILABLE }),
            )
            .route(
                "/prices-v2.json",
                get(move || async move { ([(header::ETAG, "\"initial\"")], body) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let unavailable = format!("{base}/unavailable");
        assert!(
            sync_from(&state, &unavailable, SYNC_INTERVAL)
                .await
                .is_err()
        );
        assert!(state.ledger.model_price("sample-model").is_none());
        assert!(store.pricing().catalog().await?.0.active.is_none());

        sync_from(&state, &format!("{base}/prices-v2.json"), SYNC_INTERVAL).await?;
        initialize(&state).await?;
        let (installed, _) = store.pricing().catalog().await?;
        assert_eq!(installed.active.map(|v| v.version), Some(version));
        assert!(installed.previous.is_none());
        assert_eq!(
            state.ledger.model_price("sample-model").map(|p| p.input),
            Some(1_000_000)
        );

        let restarted = AppState::new(store, settings).await?;
        initialize(&restarted).await?;
        assert_eq!(
            restarted
                .ledger
                .model_price("sample-model")
                .map(|p| p.input),
            Some(1_000_000)
        );
        server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn checks_etag_and_rejects_catalog_content_with_wrong_version() -> anyhow::Result<()> {
        let document = catalog::Document::from_litellm(
            r#"{"m":{"mode":"chat","input_cost_per_token":0.000001,"output_cost_per_token":0}}"#,
            "2026-12-21".into(),
        )
        .map_err(anyhow::Error::msg)?;
        let good = envelope(&document)?;
        let mut invalid = document;
        invalid.models[0].price.input = 0;
        let invalid = envelope(&invalid)?;

        let app = Router::new()
            .route(
                "/prices.json",
                get(move |headers: HeaderMap| {
                    let good = good.clone();
                    async move {
                        if headers
                            .get(header::IF_NONE_MATCH)
                            .is_some_and(|tag| tag == "\"first\"")
                        {
                            StatusCode::NOT_MODIFIED.into_response()
                        } else {
                            ([(header::ETAG, "\"first\"")], good).into_response()
                        }
                    }
                }),
            )
            .route("/changed.json", get(move || async move { invalid }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let task = tokio::spawn(async move { axum::serve(listener, app).await });
        let url = format!("{base}/prices.json");
        let (document, etag) = fetch(&url, None)
            .await?
            .ok_or_else(|| anyhow::anyhow!("missing catalog"))?;
        assert_eq!(document.catalog.models[0].price.input, 1_000_000);
        assert_eq!(etag.as_deref(), Some("\"first\""));
        assert!(fetch(&url, etag.as_deref()).await?.is_none());
        assert!(matches!(
            fetch(&format!("{base}/changed.json"), None).await,
            Err(AdminError::BadGateway(_))
        ));
        task.abort();
        Ok(())
    }
}
