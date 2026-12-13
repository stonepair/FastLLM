use crate::{Store, StoreError};

pub(crate) fn lease_ttl(ttl_ms: u64) -> Result<i64, StoreError> {
    i64::try_from(ttl_ms)
        .ok()
        .filter(|&ttl| ttl > 0)
        .ok_or_else(|| {
            StoreError::Invalid("lease duration must be a positive i64 in milliseconds".to_owned())
        })
}

impl Store {
    /// Atomically claims a concurrency slot for a capped upstream.
    ///
    /// # Errors
    /// Returns a store error for an invalid duration or a database failure.
    pub async fn claim_upstream_slot(
        &self,
        upstream: i64,
        owner: &str,
        cap: u32,
        ttl_ms: u64,
    ) -> Result<bool, StoreError> {
        let ttl = lease_ttl(ttl_ms)?;
        let mut connection = self.monitor.acquire(&self.pool).await?;
        // SQLite promotes overflowing integer addition to REAL. Casting the
        // result back to INTEGER clamps it to the same boundary as the network stores.
        let inserted = sqlx::query(
            "INSERT INTO upstream_slot_leases(owner, upstream_id, expires_at)
             SELECT ?1, ?2, CAST(CAST(unixepoch('subsec') * 1000 AS INTEGER) + ?3 AS INTEGER)
             WHERE (SELECT count(*) FROM upstream_slot_leases
                    WHERE upstream_id = ?2
                      AND expires_at > CAST(unixepoch('subsec') * 1000 AS INTEGER)) < ?4",
        )
        .bind(owner)
        .bind(upstream)
        .bind(ttl)
        .bind(i64::from(cap))
        .execute(&mut *connection)
        .await?;
        Ok(inserted.rows_affected() != 0)
    }

    /// Renews an existing slot without reviving an expired lease.
    ///
    /// # Errors
    /// Returns a store error for an invalid duration or a database failure.
    pub async fn renew_upstream_slot(&self, owner: &str, ttl_ms: u64) -> Result<bool, StoreError> {
        let ttl = lease_ttl(ttl_ms)?;
        // Use the time at which SQLite executes the update, after waiting for writers.
        let done = sqlx::query(
            "UPDATE upstream_slot_leases
             SET expires_at = CAST(CAST(unixepoch('subsec') * 1000 AS INTEGER) + ? AS INTEGER)
             WHERE owner = ? AND expires_at > CAST(unixepoch('subsec') * 1000 AS INTEGER)",
        )
        .bind(ttl)
        .bind(owner)
        .execute(&self.pool)
        .await?;
        Ok(done.rows_affected() != 0)
    }

    /// Removes expired concurrency slots.
    ///
    /// # Errors
    /// Returns a store error if cleanup fails.
    pub async fn prune_upstream_slots(&self) -> Result<(), StoreError> {
        sqlx::query(
            "DELETE FROM upstream_slot_leases
             WHERE expires_at <= CAST(unixepoch('subsec') * 1000 AS INTEGER)",
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Releases a slot by its unique owner.
    ///
    /// # Errors
    /// Returns a store error if the lease cannot be deleted.
    pub async fn release_upstream_slot(&self, owner: &str) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM upstream_slot_leases WHERE owner = ?")
            .bind(owner)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::GatewayStore;
    use crate::repository::{RepositoryPool, with_db};
    use std::sync::Arc;
    use tokio::sync::Barrier;

    pub(crate) async fn claim_slots_concurrently(
        writer: &GatewayStore,
        reader: &GatewayStore,
        upstream: i64,
        prefix: &str,
    ) -> Vec<String> {
        let barrier = Arc::new(Barrier::new(16));
        let mut attempts = Vec::new();
        for i in 0..16 {
            let store = if i % 2 == 0 { writer } else { reader }.clone();
            let owner = format!("{prefix}-{i}");
            let barrier = barrier.clone();
            attempts.push(tokio::spawn(async move {
                barrier.wait().await;
                store
                    .claim_upstream_slot(upstream, &owner, 4, 30_000)
                    .await
                    .unwrap()
                    .then_some(owner)
            }));
        }
        let mut owners = Vec::new();
        for attempt in attempts {
            owners.extend(attempt.await.unwrap());
        }
        assert_eq!(owners.len(), 4);
        owners
    }

    #[tokio::test]
    async fn sqlite_caps_concurrent_upstream_leases() {
        let store = Store::in_memory(crate::SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        let gateway = store.into();
        claim_slots_concurrently(&gateway, &gateway, 1, "sqlite-concurrency").await;
    }

    async fn expiry(pool: &RepositoryPool, owner: &str) -> Result<Option<i64>, StoreError> {
        with_db!(pool, |Db, conn, _dialect| {
            Ok(sqlx::QueryBuilder::<Db>::new(
                "SELECT expires_at FROM upstream_slot_leases WHERE owner = ",
            )
            .push_bind(owner)
            .build_query_scalar()
            .fetch_optional(&mut *conn)
            .await?)
        })
    }

    pub(crate) async fn check_lease_duration(
        gateway: &GatewayStore,
        pool: &RepositoryPool,
        upstream: i64,
        owner: &str,
    ) {
        let max_ttl = i64::MAX as u64;
        for invalid in [0, max_ttl + 1] {
            let claim = gateway
                .claim_upstream_slot(upstream, owner, 1, invalid)
                .await;
            assert!(matches!(claim, Err(StoreError::Invalid(_))));
        }
        assert_eq!(expiry(pool, owner).await.unwrap(), None);
        assert!(
            gateway
                .claim_upstream_slot(upstream, owner, 1, max_ttl)
                .await
                .unwrap()
        );
        assert_eq!(expiry(pool, owner).await.unwrap(), Some(i64::MAX));

        assert!(gateway.renew_upstream_slot(owner, 30_000).await.unwrap());
        let before = expiry(pool, owner).await.unwrap();
        assert!(before.is_some_and(|at| at < i64::MAX));
        for invalid in [0, max_ttl + 1] {
            let renew = gateway.renew_upstream_slot(owner, invalid).await;
            assert!(matches!(renew, Err(StoreError::Invalid(_))));
        }
        assert_eq!(expiry(pool, owner).await.unwrap(), before);
        assert!(gateway.renew_upstream_slot(owner, max_ttl).await.unwrap());
        assert_eq!(expiry(pool, owner).await.unwrap(), Some(i64::MAX));
        gateway.release_upstream_slot(owner).await.unwrap();
    }

    #[tokio::test]
    async fn sqlite_validates_and_clamps_lease_duration() {
        let store = Store::in_memory(crate::SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        let pool = store.repository_pool();
        check_lease_duration(&store.into(), &pool, 1, "duration-test").await;
    }

    #[tokio::test]
    async fn expired_upstream_slots_cannot_be_renewed_or_release_replacements() {
        let store = Store::in_memory(crate::SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        assert!(
            store
                .claim_upstream_slot(1, "old", 1, 30_000)
                .await
                .unwrap()
        );
        assert!(store.renew_upstream_slot("old", 30_000).await.unwrap());
        assert!(
            !store
                .claim_upstream_slot(1, "new", 1, 30_000)
                .await
                .unwrap()
        );
        sqlx::query("UPDATE upstream_slot_leases SET expires_at = 0")
            .execute(&store.pool)
            .await
            .unwrap();
        assert!(!store.renew_upstream_slot("old", 30_000).await.unwrap());
        assert!(
            store
                .claim_upstream_slot(1, "new", 1, 30_000)
                .await
                .unwrap()
        );
        store.release_upstream_slot("old").await.unwrap();
        assert!(
            !store
                .claim_upstream_slot(1, "third", 1, 30_000)
                .await
                .unwrap()
        );
    }
}
