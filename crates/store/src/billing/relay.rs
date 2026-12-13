//! Billing operations needed by the relay and its maintenance worker.

use fastllm_core::ledger::{Ask, BillingStore, Refusal};
use fastllm_core::reservation::Payer;

use crate::request_logs::outbox::LogDelivery;
use crate::{
    Billing, BillingSnapshot, NetworkStore, RequestLogRecord, Settlement, Store, StoreError,
};

#[derive(Debug, Clone)]
enum Backend {
    Sqlite(Billing),
    Network(NetworkStore),
}

/// Request-time billing backed by SQLite, PostgreSQL or MySQL.
#[derive(Debug, Clone)]
pub struct RelayBilling(Backend, LogDelivery);

impl Store {
    /// Billing and durable request settlement for the relay.
    #[must_use]
    pub fn relay_billing(&self) -> RelayBilling {
        RelayBilling(Backend::Sqlite(self.billing()), LogDelivery::Local)
    }
}

impl NetworkStore {
    /// Billing and durable request settlement for the relay.
    #[must_use]
    pub fn relay_billing(&self) -> RelayBilling {
        RelayBilling(Backend::Network(self.clone()), LogDelivery::Local)
    }
}

impl BillingStore for RelayBilling {
    type Error = StoreError;

    async fn snapshot(&self) -> Result<BillingSnapshot, StoreError> {
        match &self.0 {
            Backend::Sqlite(store) => store.snapshot().await,
            Backend::Network(store) => Box::pin(store.billing_snapshot()).await,
        }
    }

    async fn settle(&self, batch: &Settlement) -> Result<(), StoreError> {
        match &self.0 {
            Backend::Sqlite(store) => store.settle(batch, batch.tz).await,
            Backend::Network(store) => Box::pin(store.settle_charges(batch)).await,
        }
    }
}

impl RelayBilling {
    /// Stages log events in the business database as part of settlement and recovery.
    /// The caller must run a delivery consumer for the resulting outbox.
    #[must_use]
    pub fn with_log_outbox(mut self) -> Self {
        self.1 = LogDelivery::Outbox;
        self
    }

    /// Checks the budget and reserves a request across replicas.
    ///
    /// # Errors
    /// Returns an error if the snapshot or hold cannot be written.
    pub async fn admit_request(
        &self,
        id: &str,
        payer: Payer,
        ask: Ask<'_>,
        check: impl FnOnce(&BillingSnapshot, [(i64, bool); 4]) -> Result<Option<i64>, Refusal> + Send,
    ) -> Result<Result<BillingSnapshot, Refusal>, StoreError> {
        match &self.0 {
            Backend::Sqlite(store) => store.admit_request_for(id, payer, ask, check, self.1).await,
            Backend::Network(store) => {
                Box::pin(store.admit_request_for(id, payer, ask, check, self.1)).await
            }
        }
    }

    /// Renews a live billing hold, returning whether it still exists.
    ///
    /// # Errors
    /// Returns an error if the database operation fails.
    pub async fn renew_request(&self, id: &str) -> Result<bool, StoreError> {
        match &self.0 {
            Backend::Sqlite(store) => store.renew_request(id).await,
            Backend::Network(store) => store.renew_request(id).await,
        }
    }

    /// Releases a billing hold.
    ///
    /// # Errors
    /// Returns an error if the database operation fails.
    pub async fn release_request(&self, id: &str) -> Result<(), StoreError> {
        match &self.0 {
            Backend::Sqlite(store) => store.release_request_for(id, self.1).await,
            Backend::Network(store) => store.release_request_for(id, self.1).await,
        }
    }

    /// Records durable dispatch evidence and claims an optional idempotency key.
    ///
    /// # Errors
    /// Returns an error if the hold has expired or the write fails.
    pub async fn note_upstream_attempt(
        &self,
        id: &str,
        idempotency_key_hash: Option<&str>,
        row: &RequestLogRecord,
    ) -> Result<bool, StoreError> {
        match &self.0 {
            Backend::Sqlite(store) => {
                store
                    .note_upstream_attempt(id, idempotency_key_hash, row)
                    .await
            }
            Backend::Network(store) => {
                Box::pin(store.note_upstream_attempt(id, idempotency_key_hash, row)).await
            }
        }
    }

    /// Checks whether a request's idempotency key was already dispatched.
    ///
    /// # Errors
    /// Returns an error if the database read fails.
    pub async fn was_dispatched(&self, api_key_id: i64, hash: &str) -> Result<bool, StoreError> {
        match &self.0 {
            Backend::Sqlite(store) => store.was_dispatched(api_key_id, hash).await,
            Backend::Network(store) => store.was_dispatched(api_key_id, hash).await,
        }
    }

    /// Settles a charge with its request log and releases its hold.
    ///
    /// # Errors
    /// Rolls back both writes if the transaction fails.
    pub async fn settle_request(
        &self,
        batch: &Settlement,
        row: &RequestLogRecord,
    ) -> Result<(), StoreError> {
        self.settle_requests(&[(batch, row)]).await
    }

    /// Settles charges and their logs in one transaction, skipping committed IDs.
    ///
    /// # Errors
    /// Returns an error if the entire batch cannot be committed.
    pub async fn settle_requests(
        &self,
        requests: &[(&Settlement, &RequestLogRecord)],
    ) -> Result<(), StoreError> {
        match &self.0 {
            Backend::Sqlite(store) => store.settle_requests_for(requests, self.1).await,
            Backend::Network(store) => Box::pin(store.settle_requests_for(requests, self.1)).await,
        }
    }

    /// Turns expired holds with dispatch evidence into reconciliation logs.
    /// Stores unreadable records for manual review. Returns the number of logs.
    ///
    /// # Errors
    /// Returns an error if a recovery transaction fails.
    pub async fn recover_request_holds(&self) -> Result<u64, StoreError> {
        match &self.0 {
            Backend::Sqlite(store) => store.recover_request_holds_for(self.1).await,
            Backend::Network(store) => Box::pin(store.recover_request_holds_for(self.1)).await,
        }
    }

    /// Prunes expired receipts used to deduplicate settlements.
    ///
    /// # Errors
    /// Returns an error if a cleanup batch fails.
    pub async fn prune_settlements(&self) -> Result<(), StoreError> {
        match &self.0 {
            Backend::Sqlite(store) => store.prune_settlements().await,
            Backend::Network(store) => store.prune_settlements().await,
        }
    }

    /// Prunes expired idempotency keys and recovery records.
    ///
    /// # Errors
    /// Returns an error if cleanup fails.
    pub async fn prune_idempotency(&self) -> Result<(), StoreError> {
        match &self.0 {
            Backend::Sqlite(store) => store.prune_idempotency_for(self.1).await,
            Backend::Network(store) => store.prune_idempotency_for(self.1).await,
        }
    }
}
