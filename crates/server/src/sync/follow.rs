//! Running group subscriptions: a
//! local group following a supplier's group reads the supplier's changes
//! since its cursor, a page at a time, and brings them here.

use fastllm_store::{SubscriptionRecord, SupplierRecord};

use crate::admin::error::{AdminError, store_error};
use crate::admin::suppliers::{Remote, call, encode, incoming};
use crate::state::AppState;
use crate::sync::feed::FeedChanges;

/// Changes read per page.
const PAGE: i64 = 200;
/// Pages one run reads at most; the rest waits for the next run, so one
/// large group does not hold up the others.
const PAGES_PER_RUN: usize = 20;

/// What a run did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RunReport {
    pub(crate) created: usize,
    pub(crate) updated: usize,
    /// No longer given out there; kept here.
    pub(crate) gone: usize,
    /// Could not be brought, each with why.
    pub(crate) failed: Vec<(String, String)>,
    /// Why the run itself stopped early.
    pub(crate) error: Option<String>,
    /// The supplier no longer shares the group.
    pub(crate) stopped: bool,
}

/// Claims a subscription and checks its current state before fetching from the supplier.
pub(crate) async fn run(
    st: &AppState,
    id: i64,
    scheduled: bool,
) -> Result<Option<RunReport>, AdminError> {
    st.subscription_claims
        .run(id, async {
            let store = st.store();
            let subs = store.subscriptions();
            let mut sub = subs.get(id).await.map_err(store_error)?;
            let supplier = store
                .suppliers()
                .get(sub.supplier_id)
                .await
                .map_err(store_error)?;
            if scheduled
                && (!sub.enabled
                    || sub.stopped
                    || !supplier.enabled
                    || sub.next_run_at > fastllm_core::clock::unix_secs())
            {
                return Ok(None);
            }
            if !supplier.enabled {
                return Err(AdminError::BadRequest(format!(
                    "supplier `{}` is disabled",
                    supplier.name
                )));
            }
            if !subs
                .begin_run(id, sub.run_version)
                .await
                .map_err(store_error)?
            {
                return Ok(None);
            }
            sub.run_version += 1;
            Box::pin(run_claimed(st, &sub, &supplier)).await.map(Some)
        })
        .await
        .map_err(AdminError::internal)?
        .transpose()
        .map(Option::flatten)
}

/// Runs the claimed subscription once and records its outcome.
async fn run_claimed(
    st: &AppState,
    sub: &SubscriptionRecord,
    supplier: &SupplierRecord,
) -> Result<RunReport, AdminError> {
    let mut report = RunReport::default();
    let mut more = false;
    match read(st, sub, supplier, &mut report).await {
        Ok(m) => more = m,
        Err(Remote::Gone) => {
            report.stopped = true;
            report.error = Some("the supplier no longer shares this group".to_owned());
        }
        Err(Remote::Failed(m)) => report.error = Some(m),
        Err(Remote::Here(e)) => {
            tracing::error!(error = ?e, subscription = sub.id, "a subscription run failed");
            report.error = Some(e.to_string());
        }
    }
    if let Err(e) = st.refresh_subscription_routes().await {
        tracing::error!(error = %format!("{e:#}"), "reloading upstreams after a sync failed");
    }
    let error = report.error.clone().or_else(|| {
        (!report.failed.is_empty()).then(|| {
            let (uid, why) = &report.failed[0];
            format!(
                "{} upstream(s) not synced, e.g. {uid}: {why}",
                report.failed.len()
            )
        })
    });
    let saved = st
        .store()
        .subscriptions()
        .finish(
            sub.id,
            sub.run_version,
            error.as_deref(),
            report.stopped,
            more,
        )
        .await
        .map_err(store_error)?;
    if !saved {
        return Err(superseded());
    }
    Ok(report)
}

fn superseded() -> AdminError {
    AdminError::Conflict("subscription has a newer run or was deleted".to_owned())
}

/// Reads and brings pages from the cursor on; whether more are waiting.
async fn read(
    st: &AppState,
    sub: &SubscriptionRecord,
    supplier: &SupplierRecord,
    report: &mut RunReport,
) -> Result<bool, Remote> {
    let here = |e: fastllm_store::StoreError| Remote::Here(crate::admin::error::store_error(e));
    let store = st.store();
    let mut cursor = sub.cursor;
    for _ in 0..PAGES_PER_RUN {
        let path = format!(
            "/groups/{}/changes?since={cursor}&limit={PAGE}",
            encode(&sub.remote_group_uid)
        );
        let page: FeedChanges = call(st, supplier, reqwest::Method::GET, &path, None).await?;
        let mut upstreams = Vec::with_capacity(page.upstreams.len());
        for u in &page.upstreams {
            match incoming(u) {
                Ok(upstream) => upstreams.push((u.uid.clone(), upstream)),
                Err(why) => report.failed.push((u.uid.clone(), why)),
            }
        }
        let applied = store
            .apply_subscription_page(sub, page.next, &upstreams, &page.removed)
            .await
            .map_err(here)?
            .ok_or_else(|| Remote::Here(superseded()))?;
        report.created += applied.created;
        report.updated += applied.updated;
        report.gone += applied.gone;
        report.failed.extend(applied.failed);
        cursor = page.next;
        if !page.more {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Runs the subscriptions due now, one after another.
pub(crate) async fn run_due(st: &AppState) -> usize {
    if let Err(error) = st.refresh_subscription_routes().await {
        tracing::warn!(error = %format!("{error:#}"), "refreshing subscription routes failed");
    }
    let due = match st.store().subscriptions().due().await {
        Ok(d) => d,
        Err(e) => {
            tracing::warn!(error = %e, "listing due subscriptions failed");
            return 0;
        }
    };
    let mut ran = 0;
    for sub in &due {
        let r = match run(st, sub.id, true).await {
            Ok(Some(report)) => report,
            Ok(None) => continue,
            Err(error) => {
                tracing::warn!(error = %crate::error::Chain(&error), subscription = sub.id, "running subscription failed");
                continue;
            }
        };
        ran += 1;
        if r.created + r.updated + r.gone > 0 || r.error.is_some() {
            tracing::info!(
                subscription = sub.id,
                created = r.created,
                updated = r.updated,
                gone = r.gone,
                failed = r.failed.len(),
                error = r.error.as_deref().unwrap_or(""),
                "synced a group subscription"
            );
        }
    }
    ran
}
