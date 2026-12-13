//! Fixed-price wallet packages, managed by platform owners.

use sqlx::{Connection, FromRow, QueryBuilder};
use uuid::Uuid;

use super::{Accounts, valid_payment_amount};
use crate::StoreError;
use crate::repository::{with_db, write_tx};

#[derive(Debug, Clone, FromRow)]
pub struct TopUpPackage {
    pub id: String,
    pub name: String,
    pub price_cents: i64,
    pub price_cny_cents: Option<i64>,
    pub credit_amount: i64,
    pub enabled: bool,
    pub valid_days: Option<i64>,
    pub wallet_fallback: Option<bool>,
    pub quota_reset: Option<String>,
    pub auto_renew: Option<bool>,
    pub revision: i64,
}

#[derive(Debug)]
pub struct TopUpPackageInput {
    pub name: String,
    pub price_cents: i64,
    /// Missing leaves the CNY price unchanged on edit. Explicit null clears it.
    pub price_cny_cents: Option<Option<i64>>,
    pub credit_amount: i64,
    pub enabled: bool,
    pub valid_days: Option<i64>,
    pub wallet_fallback: Option<bool>,
    pub quota_reset: Option<String>,
    pub auto_renew: Option<bool>,
}

pub(super) const PACKAGE_FIELDS: &str = "id, name, price_cents, price_cny_cents, credit_amount, enabled, revision, valid_days, wallet_fallback, quota_reset, auto_renew";

impl Accounts {
    /// Lists the available packages, or includes disabled packages for management.
    pub async fn top_up_packages(
        &self,
        include_disabled: bool,
    ) -> Result<Vec<TopUpPackage>, StoreError> {
        with_db!(&self.pool, |Db, conn, _dialect| {
            let mut query = QueryBuilder::<Db>::new("SELECT ");
            query.push(PACKAGE_FIELDS).push(" FROM top_up_packages");
            if !include_disabled {
                query.push(" WHERE enabled");
            }
            Ok(query
                .push(" ORDER BY price_cents, name, id")
                .build_query_as()
                .fetch_all(&mut *conn)
                .await?)
        })
    }

    /// Creates a package or edits it against the revision previously read by the operator.
    pub async fn save_top_up_package(
        &self,
        existing: Option<(&str, i64)>,
        input: &TopUpPackageInput,
    ) -> Result<TopUpPackage, StoreError> {
        let name = input.name.trim();
        if name.is_empty() || name.chars().count() > 80 {
            return Err(StoreError::Invalid(
                "package name must be 1 to 80 characters".into(),
            ));
        }
        if !valid_payment_amount(input.price_cents) {
            return Err(StoreError::Invalid(
                "package price must be between 50 and 99999999 USD cents".into(),
            ));
        }
        if input
            .price_cny_cents
            .flatten()
            .is_some_and(|price| !(1..=99_999_999).contains(&price))
        {
            return Err(StoreError::Invalid(
                "CNY package price must be between 1 and 99999999 fen".into(),
            ));
        }
        if !(1..=9_007_199_254_740_991).contains(&input.credit_amount) {
            return Err(StoreError::Invalid(
                "package credit amount is outside its supported range".into(),
            ));
        }
        if input
            .valid_days
            .is_some_and(|days| !(1..=366).contains(&days))
        {
            return Err(StoreError::Invalid(
                "validity must be between 1 and 366 days".into(),
            ));
        }
        let wallet_fallback = input
            .valid_days
            .map(|_| input.wallet_fallback.unwrap_or(false));
        let quota_reset = input.quota_reset.as_deref();
        let auto_renew = input.auto_renew.unwrap_or(false);
        if quota_reset.is_some_and(|period| !matches!(period, "day" | "month"))
            || input.valid_days.is_none() && (quota_reset.is_some() || auto_renew)
        {
            return Err(StoreError::Invalid(
                "daily or monthly resets and auto-renewal require a timed package".into(),
            ));
        }
        let id = existing.map_or_else(|| Uuid::now_v7().to_string(), |(id, _)| id.to_owned());
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            if let Some((_, revision)) = existing {
                let mut update = QueryBuilder::<Db>::new("UPDATE top_up_packages SET name = ");
                update
                    .push_bind(name)
                    .push(", price_cents = ")
                    .push_bind(input.price_cents);
                if let Some(price) = input.price_cny_cents {
                    update.push(", price_cny_cents = ").push_bind(price);
                }
                let updated = update
                    .push(", credit_amount = ")
                    .push_bind(input.credit_amount)
                    .push(", enabled = ")
                    .push_bind(input.enabled)
                    .push(", valid_days = ")
                    .push_bind(input.valid_days)
                    .push(", wallet_fallback = ")
                    .push_bind(wallet_fallback)
                    .push(", quota_reset = ")
                    .push_bind(quota_reset)
                    .push(", auto_renew = ")
                    .push_bind(auto_renew)
                    .push(", revision = revision + 1 WHERE id = ")
                    .push_bind(&id)
                    .push(" AND revision = ")
                    .push_bind(revision)
                    .build()
                    .execute(&mut *tx)
                    .await?;
                if updated.rows_affected() == 0 {
                    return Err(StoreError::TopUpPackageChanged);
                }
            } else {
                let mut insert = QueryBuilder::<Db>::new(
                    "INSERT INTO top_up_packages (id, name, price_cents, price_cny_cents, credit_amount, enabled, valid_days, wallet_fallback, quota_reset, auto_renew) ",
                );
                insert
                    .push_values([()], |mut values, ()| {
                        values
                            .push_bind(&id)
                            .push_bind(name)
                            .push_bind(input.price_cents)
                            .push_bind(input.price_cny_cents.flatten())
                            .push_bind(input.credit_amount)
                            .push_bind(input.enabled)
                            .push_bind(input.valid_days)
                            .push_bind(wallet_fallback)
                            .push_bind(quota_reset)
                            .push_bind(auto_renew);
                    })
                    .build()
                    .execute(&mut *tx)
                    .await?;
            }
            let mut query = QueryBuilder::<Db>::new("SELECT ");
            let package = query
                .push(PACKAGE_FIELDS)
                .push(" FROM top_up_packages WHERE id = ")
                .push_bind(&id)
                .build_query_as()
                .fetch_one(&mut *tx)
                .await?;
            tx.commit().await?;
            Ok(package)
        })
    }
}
