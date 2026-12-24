//! Billing as the server uses it: the core ledger over the relay billing store.

pub(crate) use fastllm_core::ledger::{Ask, Refusal};
pub(crate) use fastllm_core::pricing::{Billed, estimate};
pub(crate) use fastllm_core::reservation::Payer;

/// The ledger, settling to the database.
pub(crate) type Ledger = fastllm_core::ledger::Ledger<fastllm_store::RelayBilling>;

use std::{sync::Arc, time::Duration};

use fastllm_core::ledger::{BillingSnapshot, RequestPricing, Settlement};
use fastllm_store::{RelayBilling, RequestLogRecord};
use tokio::sync::{mpsc, oneshot, watch};

use crate::error::RelayError;

const MAX_SETTLEMENT_BATCH: usize = 32;
const SETTLEMENT_QUEUE: usize = 128;

/// Batches only settlements already waiting on this replica. Each request
/// still waits for its own transaction result.
#[derive(Debug, Clone)]
pub(crate) struct SharedSettler {
    store: RelayBilling,
    pending: mpsc::Sender<PendingSettlement>,
}

struct PendingSettlement {
    charge: Settlement,
    log: RequestLogRecord,
    done: oneshot::Sender<Result<(), fastllm_store::StoreError>>,
}

impl SharedSettler {
    pub(crate) fn new(store: RelayBilling) -> Self {
        let (pending, mut queue) = mpsc::channel::<PendingSettlement>(SETTLEMENT_QUEUE);
        let writer = store.clone();
        tokio::spawn(async move {
            let mut batch = Vec::with_capacity(MAX_SETTLEMENT_BATCH);
            while queue.recv_many(&mut batch, MAX_SETTLEMENT_BATCH).await != 0 {
                if batch.len() > 1 {
                    let records: Vec<_> =
                        batch.iter().map(|item| (&item.charge, &item.log)).collect();
                    match writer.settle_requests(&records).await {
                        Ok(()) => {
                            for item in batch.drain(..) {
                                let _ = item.done.send(Ok(()));
                            }
                            continue;
                        }
                        Err(error) => {
                            tracing::warn!(%error, "retrying settlement batch individually")
                        }
                    }
                }
                for item in batch.drain(..) {
                    let result = Self::settle_one(&writer, &item.charge, &item.log).await;
                    let _ = item.done.send(result);
                }
            }
        });
        Self { store, pending }
    }

    async fn settle(&self, charge: Settlement, log: RequestLogRecord) -> Result<(), RelayError> {
        let (done, result) = oneshot::channel();
        match self
            .pending
            .try_send(PendingSettlement { charge, log, done })
        {
            Ok(()) => result.await.map_err(RelayError::internal)?,
            Err(error) => {
                let item = error.into_inner();
                Self::settle_one(&self.store, &item.charge, &item.log).await
            }
        }
        .map_err(RelayError::internal)
    }

    async fn settle_one(
        store: &RelayBilling,
        charge: &Settlement,
        log: &RequestLogRecord,
    ) -> Result<(), fastllm_store::StoreError> {
        if let Err(error) = store.settle_request(charge, log).await {
            tracing::warn!(%error, "retrying durable request settlement");
            return store.settle_request(charge, log).await;
        }
        Ok(())
    }
}

pub(crate) enum Reservation {
    Local(fastllm_core::reservation::Reservation),
    Shared(Box<SharedReservation>),
}

impl Reservation {
    pub(crate) fn lease(&self) -> Option<watch::Receiver<bool>> {
        match self {
            Self::Local(_) => None,
            Self::Shared(reservation) => Some(reservation.lease.clone()),
        }
    }
}

pub(crate) struct SharedReservation {
    settler: SharedSettler,
    id: String,
    payer: Payer,
    pub(crate) pricing: Arc<RequestPricing>,
    renewal: tokio::task::JoinHandle<()>,
    lease: watch::Receiver<bool>,
    tz: chrono::FixedOffset,
    release: bool,
}

pub(crate) struct DispatchRecord {
    store: RelayBilling,
    id: String,
}

impl DispatchRecord {
    pub(crate) async fn note(
        &self,
        idempotency_key_hash: Option<&str>,
        row: &RequestLogRecord,
    ) -> Result<(), RelayError> {
        let fresh = self
            .store
            .note_upstream_attempt(&self.id, idempotency_key_hash, row)
            .await
            .map_err(RelayError::internal)?;
        if fresh {
            Ok(())
        } else {
            Err(RelayError::DuplicateRequest)
        }
    }
}

impl SharedReservation {
    pub(crate) fn dispatch_record(&self) -> DispatchRecord {
        DispatchRecord {
            store: self.settler.store.clone(),
            id: self.id.clone(),
        }
    }

    pub(crate) async fn admit(
        settler: &SharedSettler,
        ledger: &Ledger,
        payer: Payer,
        ask: Ask<'_>,
    ) -> Result<Self, RelayError> {
        Self::start(
            settler,
            ledger,
            payer,
            ask,
            |snapshot, holds, catalog_enabled, admitted_at| {
                ledger.check_shared_with_catalog(
                    snapshot,
                    payer,
                    ask,
                    holds,
                    catalog_enabled,
                    admitted_at,
                )
            },
        )
        .await
    }

    pub(crate) async fn start_model_test(
        settler: &SharedSettler,
        ledger: &Ledger,
        payer: Payer,
        ask: Ask<'_>,
    ) -> Result<Self, RelayError> {
        // A model test can probe a model before it has a configured price.
        // Preserve that behavior while storing the outcome durably.
        Self::start(settler, ledger, payer, ask, |_, _, _, _| Ok(None)).await
    }

    async fn start(
        settler: &SharedSettler,
        ledger: &Ledger,
        payer: Payer,
        ask: Ask<'_>,
        check: impl FnOnce(
            &BillingSnapshot,
            [(i64, bool); 4],
            bool,
            chrono::DateTime<chrono::Utc>,
        ) -> Result<Option<i64>, Refusal>
        + Send,
    ) -> Result<Self, RelayError> {
        let id = format!("request-{}", uuid::Uuid::now_v7());
        let catalog_enabled = ledger.catalog_enabled();
        let admitted_at = chrono::Utc::now();
        let snapshot = settler
            .store
            .admit_request(&id, payer, ask, |snapshot, holds| {
                check(snapshot, holds, catalog_enabled, admitted_at)
            })
            .await
            .map_err(RelayError::internal)?
            // The admission re-checks the API key in the shared database. It
            // reports a key disabled, expired or reassigned since this
            // replica's snapshot loaded as no account: the key itself is
            // refused, as authentication would have refused it.
            .map_err(|refusal| match refusal {
                Refusal::NoAccount => RelayError::Unauthorized,
                other => RelayError::PaymentRequired(other),
            })?;
        let (sender, lease) = watch::channel(false);
        let renew_store = settler.store.clone();
        let renew_id = id.clone();
        let interval = Duration::from_secs(30);
        let renewal = tokio::spawn(async move {
            let mut timer =
                tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
            loop {
                timer.tick().await;
                let renewed = renew_store.renew_request(&renew_id).await;
                if !matches!(renewed, Ok(true)) {
                    tracing::warn!(?renewed, "billing hold lost");
                    let _ = sender.send(true);
                    return;
                }
            }
        });
        Ok(Self {
            settler: settler.clone(),
            id,
            payer,
            pricing: Arc::new(ledger.snapshot_pricing(
                Arc::new(snapshot),
                ask.model,
                catalog_enabled,
                admitted_at,
            )),
            renewal,
            lease,
            tz: ledger.time_zone(),
            release: true,
        })
    }

    pub(crate) async fn settle(mut self, row: RequestLogRecord) -> Result<(), RelayError> {
        // The transaction removes the row on success. Leave it available
        // for reconciliation if settlement fails or is interrupted.
        self.release = false;
        let amount = row.cost.unwrap_or_default();
        let batch = Settlement {
            id: self.id.clone(),
            by_account: [(self.payer.user, amount)]
                .into_iter()
                .filter(|_| amount > 0)
                .collect(),
            by_member: self
                .payer
                .member
                .filter(|_| amount > 0)
                .map(|id| (id, amount))
                .into_iter()
                .collect(),
            by_api_key: self
                .payer
                .api_key
                .filter(|_| amount > 0)
                .map(|id| (id, amount))
                .into_iter()
                .collect(),
            by_project: self
                .payer
                .project
                .filter(|_| amount > 0)
                .map(|id| (id, amount))
                .into_iter()
                .collect(),
            at: fastllm_core::clock::unix_secs(),
            tz: self.tz,
        };
        self.settler.settle(batch, row).await
    }
}

impl Drop for SharedReservation {
    fn drop(&mut self) {
        self.renewal.abort();
        if self.release
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let store = self.settler.store.clone();
            let id = std::mem::take(&mut self.id);
            runtime.spawn(async move {
                if let Err(error) = store.release_request(&id).await {
                    tracing::warn!(%error, "releasing billing hold failed");
                }
            });
        }
    }
}
