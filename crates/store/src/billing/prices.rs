//! Model prices: base rates, long-context tiers and service tiers, and
//! group price multipliers.

use std::collections::HashMap;

use sqlx::{ColumnIndex, Decode, QueryBuilder, Row, Type};

use crate::query::Dialect;
use crate::repository::{RepositoryPool, read_tx, with_db, write_tx};

use super::*;

/// Modality and reasoning prices from a row of any of the price tables.
fn extras<R: Row>(r: &R) -> Extras
where
    &'static str: ColumnIndex<R>,
    for<'r> Option<i64>: Decode<'r, R::Database> + Type<R::Database>,
{
    Extras {
        input_audio: r.get("input_audio"),
        output_audio: r.get("output_audio"),
        cache_read_audio: r.get("cache_read_audio"),
        reasoning: r.get("reasoning"),
        input_image: r.get("input_image"),
        output_image: r.get("output_image"),
        cache_read_image: r.get("cache_read_image"),
    }
}

/// Stored name of a service tier in `model_price_tiers` (standard is '').
fn tier_key(tier: ServiceTier) -> &'static str {
    match tier {
        ServiceTier::Standard => "",
        t => t.as_str(),
    }
}

/// Model prices and group price multipliers on the shared database backends.
#[derive(Debug, Clone)]
pub struct Pricing {
    pub(super) pool: RepositoryPool,
}

const PRICE_COLUMNS: &[&str] = &[
    "input",
    "output",
    "cache_read",
    "cache_write",
    "cache_write_long",
    "per_request",
    "fast_ratio",
    "input_audio",
    "output_audio",
    "cache_read_audio",
    "reasoning",
    "input_image",
    "output_image",
    "cache_read_image",
    "web_search",
    "web_search_per_request",
];

macro_rules! lock_price_writes {
    ($tx:ident, $dialect:ident) => {
        // Triggers update the shared revision row. Acquire it before any
        // price rows so concurrent imports cannot invert that lock order.
        if !matches!($dialect, Dialect::Sqlite) {
            let sql = if matches!($dialect, Dialect::Mysql) {
                "SELECT auth FROM runtime_versions WHERE `only` = 1 FOR UPDATE"
            } else {
                r#"SELECT auth FROM runtime_versions WHERE "only" = 1 FOR UPDATE"#
            };
            sqlx::query_scalar::<_, i64>(sql)
                .fetch_one(&mut *$tx)
                .await?;
        }
    };
}
pub(super) use lock_price_writes;

macro_rules! insert_tiers {
    ($db:ty, $tx:ident, $model:ident, $tier:expr, $tiers:expr) => {{
        let tier = tier_key($tier);
        for t in $tiers {
            let mut query = QueryBuilder::<$db>::new(
                "INSERT INTO model_price_tiers (model, service_tier, above_tokens, input, output,
                   cache_read, cache_write, cache_write_long,
                   input_audio, output_audio, cache_read_audio, reasoning,
                   input_image, output_image, cache_read_image) ",
            );
            query.push_values(std::iter::once(t), |mut row, t| {
                row.push_bind($model)
                    .push_bind(tier)
                    .push_bind(t.above_tokens)
                    .push_bind(t.input)
                    .push_bind(t.output)
                    .push_bind(t.cache_read)
                    .push_bind(t.cache_write)
                    .push_bind(t.cache_write_long)
                    .push_bind(t.extras.input_audio)
                    .push_bind(t.extras.output_audio)
                    .push_bind(t.extras.cache_read_audio)
                    .push_bind(t.extras.reasoning)
                    .push_bind(t.extras.input_image)
                    .push_bind(t.extras.output_image)
                    .push_bind(t.extras.cache_read_image);
            });
            query.build().execute(&mut *$tx).await?;
        }
    }};
}

macro_rules! replace_price {
    ($db:ty, $tx:ident, $dialect:ident, $p:ident) => {{
        let model = $p.model.trim();
        let mut query = QueryBuilder::<$db>::new("INSERT INTO model_prices (model, ");
        query.push(PRICE_COLUMNS.join(", ")).push(") ");
        query.push_values(std::iter::once($p), |mut row, p| {
            row.push_bind(model)
                .push_bind(p.input)
                .push_bind(p.output)
                .push_bind(p.cache_read)
                .push_bind(p.cache_write)
                .push_bind(p.cache_write_long)
                .push_bind(p.per_request)
                .push_bind(p.fast_ratio)
                .push_bind(p.extras.input_audio)
                .push_bind(p.extras.output_audio)
                .push_bind(p.extras.cache_read_audio)
                .push_bind(p.extras.reasoning)
                .push_bind(p.extras.input_image)
                .push_bind(p.extras.output_image)
                .push_bind(p.extras.cache_read_image)
                .push_bind(p.web_search)
                .push_bind(p.web_search_per_request);
        });
        let (conflict, record) = if matches!($dialect, Dialect::Mysql) {
            (" AS incoming ON DUPLICATE KEY UPDATE ", "incoming.")
        } else {
            (" ON CONFLICT (model) DO UPDATE SET ", "excluded.")
        };
        query.push(conflict);
        for col in PRICE_COLUMNS {
            query
                .push(col)
                .push(" = ")
                .push(record)
                .push(col)
                .push(", ");
        }
        query
            .push("updated_at = ")
            .push($dialect.unix_seconds())
            .build()
            .execute(&mut *$tx)
            .await?;

        for sql in [
            "DELETE FROM model_price_tiers WHERE model = ",
            "DELETE FROM model_service_tiers WHERE model = ",
        ] {
            let mut delete = QueryBuilder::<$db>::new(sql);
            delete.push_bind(model).build().execute(&mut *$tx).await?;
        }
        insert_tiers!($db, $tx, model, ServiceTier::Standard, &$p.tiers);
        for t in &$p.service_tiers {
            let mut query = QueryBuilder::<$db>::new(
                "INSERT INTO model_service_tiers
                   (model, tier, input, output, cache_read, cache_write, cache_write_long,
                    input_audio, output_audio, cache_read_audio, reasoning,
                    input_image, output_image, cache_read_image) ",
            );
            query.push_values(std::iter::once(t), |mut row, t| {
                row.push_bind(model)
                    .push_bind(t.tier.as_str())
                    .push_bind(t.input)
                    .push_bind(t.output)
                    .push_bind(t.cache_read)
                    .push_bind(t.cache_write)
                    .push_bind(t.cache_write_long)
                    .push_bind(t.extras.input_audio)
                    .push_bind(t.extras.output_audio)
                    .push_bind(t.extras.cache_read_audio)
                    .push_bind(t.extras.reasoning)
                    .push_bind(t.extras.input_image)
                    .push_bind(t.extras.output_image)
                    .push_bind(t.extras.cache_read_image);
            });
            query.build().execute(&mut *$tx).await?;
            insert_tiers!($db, $tx, model, t.tier, &t.tiers);
        }
    }};
}

macro_rules! read_prices {
    ($db:ty, $conn:expr, $model:expr) => {{
        let model: Option<&str> = $model;
        let mut base = sqlx::QueryBuilder::<$db>::new("SELECT * FROM model_prices");
        let mut tiers = sqlx::QueryBuilder::<$db>::new("SELECT * FROM model_price_tiers");
        let mut service = sqlx::QueryBuilder::<$db>::new("SELECT * FROM model_service_tiers");
        if let Some(model) = model {
            for query in [&mut base, &mut tiers, &mut service] {
                query.push(" WHERE model = ").push_bind(model);
            }
        }
        let base = base
            .push(" ORDER BY model")
            .build()
            .fetch_all($conn)
            .await?;
        let tiers = tiers
            .push(" ORDER BY model, service_tier, above_tokens")
            .build()
            .fetch_all($conn)
            .await?;
        let service = service.build().fetch_all($conn).await?;
        $crate::billing::prices::assemble_prices(&base, &tiers, &service)
    }};
}

pub(crate) use read_prices;

impl Pricing {
    pub(crate) fn new(pool: RepositoryPool) -> Self {
        Self { pool }
    }

    /// Creates or replaces a model's price, including its tiers.
    ///
    /// # Errors
    /// Fails on invalid input or a database error.
    pub async fn set_price(&self, p: &Price) -> Result<(), StoreError> {
        self.set_prices(std::slice::from_ref(p)).await.map(|_| ())
    }

    /// Imports prices in one transaction. Later entries for the same model take precedence.
    ///
    /// # Errors
    /// Fails on invalid input or a database error.
    pub async fn set_prices(&self, prices: &[Price]) -> Result<usize, StoreError> {
        if prices.iter().any(|price| price.off_peak.is_some()) {
            return Err(StoreError::Invalid(
                "off-peak pricing is supplied by the official catalog".into(),
            ));
        }
        if let Some(why) = prices.iter().find_map(Price::invalid) {
            return Err(StoreError::Invalid(why));
        }
        if prices.is_empty() {
            return Ok(0);
        }
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            lock_price_writes!(tx, dialect);
            for p in prices {
                replace_price!(Db, tx, dialect, p);
            }
            tx.commit().await?;
            Ok(prices.len())
        })
    }

    /// Loads base rates and their tiers from the same snapshot, in model order.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn prices(&self) -> Result<Vec<Price>, StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = read_tx!(conn, dialect);
            let prices = read_prices!(Db, &mut *tx, None);
            tx.commit().await?;
            Ok(prices)
        })
    }

    /// Deletes a model's price and its tiers.
    ///
    /// # Errors
    /// Fails when the model has no price or on a database error.
    pub async fn delete_price(&self, model: &str) -> Result<(), StoreError> {
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut tx = write_tx!(conn, dialect);
            lock_price_writes!(tx, dialect);
            let mut delete = QueryBuilder::<Db>::new("DELETE FROM model_prices WHERE model = ");
            if delete
                .push_bind(model)
                .build()
                .execute(&mut *tx)
                .await?
                .rows_affected()
                == 0
            {
                return Err(StoreError::NotFound(format!("price for `{model}`")));
            }
            tx.commit().await?;
            Ok(())
        })
    }

    /// Sets a group's price multiplier in parts per million.
    ///
    /// # Errors
    /// Fails when the group does not exist, the multiplier is negative, or a write fails.
    pub async fn set_group_ratio(&self, group: i64, ratio_ppm: i64) -> Result<(), StoreError> {
        if ratio_ppm < 0 {
            return Err(StoreError::Invalid("price ratio cannot be negative".into()));
        }
        with_db!(&self.pool, |Db, conn, dialect| {
            let mut update = QueryBuilder::<Db>::new("UPDATE ");
            update
                .push(dialect.groups_table())
                .push(" SET price_ratio = ")
                .push_bind(ratio_ppm)
                .push(" WHERE id = ")
                .push_bind(group);
            if update.build().execute(&mut *conn).await?.rows_affected() == 0 {
                return Err(StoreError::NotFound(format!("group {group}")));
            }
            Ok(())
        })
    }
}

impl crate::Store {
    /// Model prices and group price multipliers.
    #[must_use]
    pub fn pricing(&self) -> Pricing {
        Pricing {
            pool: self.repository_pool(),
        }
    }
}

impl crate::NetworkStore {
    /// Model prices and group price multipliers.
    #[must_use]
    pub fn pricing(&self) -> Pricing {
        Pricing {
            pool: self.repository_pool(),
        }
    }
}

impl Billing {
    fn pricing(&self) -> Pricing {
        Pricing {
            pool: RepositoryPool::Sqlite(self.pool.clone(), self.monitor.clone()),
        }
    }

    /// Creates or replaces a model's price and its tiers.
    ///
    /// # Errors
    /// Fails on invalid input or a database error.
    pub async fn set_price(&self, p: &Price) -> Result<(), StoreError> {
        self.pricing().set_price(p).await
    }

    /// Imports prices in one transaction, returning how many were written.
    ///
    /// # Errors
    /// Fails on invalid input or a database error.
    pub async fn set_prices(&self, prices: &[Price]) -> Result<usize, StoreError> {
        self.pricing().set_prices(prices).await
    }

    /// Every custom price, by model.
    ///
    /// # Errors
    /// Fails on a database error.
    pub async fn prices(&self) -> Result<Vec<Price>, StoreError> {
        self.pricing().prices().await
    }

    /// Deletes a model's price and its tiers.
    ///
    /// # Errors
    /// Fails when the model has no price or on a database error.
    pub async fn delete_price(&self, model: &str) -> Result<(), StoreError> {
        self.pricing().delete_price(model).await
    }

    /// Sets a group's price multiplier in parts per million.
    ///
    /// # Errors
    /// Fails when the group does not exist, the multiplier is negative, or a write fails.
    pub async fn set_group_ratio(&self, group: i64, ratio_ppm: i64) -> Result<(), StoreError> {
        self.pricing().set_group_ratio(group, ratio_ppm).await
    }
}

pub(crate) fn assemble_prices<R: Row>(rows: &[R], tier_rows: &[R], service_rows: &[R]) -> Vec<Price>
where
    &'static str: ColumnIndex<R>,
    for<'r> i64: Decode<'r, R::Database> + Type<R::Database>,
    for<'r> Option<i64>: Decode<'r, R::Database> + Type<R::Database>,
    for<'r> String: Decode<'r, R::Database> + Type<R::Database>,
    for<'r> bool: Decode<'r, R::Database> + Type<R::Database>,
{
    // (model, service tier key) -> long-context tiers.
    let mut tiers: HashMap<(String, String), Vec<PriceTier>> = HashMap::new();
    for r in tier_rows {
        tiers
            .entry((r.get("model"), r.get("service_tier")))
            .or_default()
            .push(PriceTier {
                above_tokens: r.get("above_tokens"),
                input: r.get("input"),
                output: r.get("output"),
                cache_read: r.get("cache_read"),
                cache_write: r.get("cache_write"),
                cache_write_long: r.get("cache_write_long"),
                extras: extras(r),
            });
    }
    let mut service: HashMap<String, Vec<ServiceTierPrice>> = HashMap::new();
    for r in service_rows {
        let model: String = r.get("model");
        let name: String = r.get("tier");
        // The CHECK constraint admits only known names.
        let Some(tier) = ServiceTier::from_name(&name) else {
            continue;
        };
        service
            .entry(model.clone())
            .or_default()
            .push(ServiceTierPrice {
                tier,
                input: r.get("input"),
                output: r.get("output"),
                cache_read: r.get("cache_read"),
                cache_write: r.get("cache_write"),
                cache_write_long: r.get("cache_write_long"),
                extras: extras(r),
                tiers: tiers.remove(&(model, name)).unwrap_or_default(),
            });
    }
    rows.iter()
        .map(|r| {
            let mut p = price(r);
            p.tiers = tiers
                .remove(&(p.model.clone(), String::new()))
                .unwrap_or_default();
            p.service_tiers = service.remove(&p.model).unwrap_or_default();
            p.service_tiers.sort_by_key(|t| t.tier);
            p
        })
        .collect()
}

fn price<R: Row>(r: &R) -> Price
where
    &'static str: ColumnIndex<R>,
    for<'r> i64: Decode<'r, R::Database> + Type<R::Database>,
    for<'r> Option<i64>: Decode<'r, R::Database> + Type<R::Database>,
    for<'r> String: Decode<'r, R::Database> + Type<R::Database>,
    for<'r> bool: Decode<'r, R::Database> + Type<R::Database>,
{
    Price {
        model: r.get("model"),
        input: r.get("input"),
        output: r.get("output"),
        cache_read: r.get("cache_read"),
        cache_write: r.get("cache_write"),
        cache_write_long: r.get("cache_write_long"),
        per_request: r.get("per_request"),
        tiers: Vec::new(),
        service_tiers: Vec::new(),
        fast_ratio: r.get("fast_ratio"),
        extras: extras(r),
        web_search: r.get("web_search"),
        web_search_per_request: r.get("web_search_per_request"),
        off_peak: None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::billing::tests::store;

    #[tokio::test]
    async fn prices_and_group_ratios() {
        let s = store().await;
        let b = s.billing();
        let p = Price {
            model: "gpt-4o".into(),
            input: 2_500_000,
            output: 10_000_000,
            cache_read: Some(1_250_000),
            cache_write: None,
            cache_write_long: None,
            per_request: 0,
            tiers: Vec::new(),
            service_tiers: Vec::new(),
            fast_ratio: None,
            extras: Extras::default(),
            web_search: None,
            web_search_per_request: false,
            off_peak: None,
        };
        b.set_price(&p).await.unwrap();
        assert_eq!(b.prices().await.unwrap(), vec![p.clone()]);
        assert!(matches!(
            b.set_price(&Price {
                input: -1,
                ..p.clone()
            })
            .await,
            Err(StoreError::Invalid(_))
        ));
        assert_eq!(
            b.set_prices(&[Price {
                output: 1,
                ..p.clone()
            }])
            .await
            .unwrap(),
            1
        );
        assert_eq!(b.prices().await.unwrap()[0].output, 1);

        // Tiers are stored with the price and replaced with it.
        let tier = |above_tokens, input| PriceTier {
            above_tokens,
            input,
            output: 20_000_000,
            cache_read: None,
            cache_write: None,
            cache_write_long: Some(9),
            extras: Extras::default(),
        };
        let tiered = Price {
            tiers: vec![tier(128_000, 3_000_000), tier(272_000, 5_000_000)],
            ..p.clone()
        };
        b.set_price(&tiered).await.unwrap();
        assert_eq!(b.prices().await.unwrap(), vec![tiered.clone()]);
        b.set_price(&Price {
            tiers: vec![tier(200_000, 4_000_000)],
            ..p.clone()
        })
        .await
        .unwrap();
        assert_eq!(
            b.prices().await.unwrap()[0].tiers,
            vec![tier(200_000, 4_000_000)]
        );
        for bad in [
            vec![tier(0, 1)],
            vec![tier(5, 1), tier(5, 2)],
            vec![tier(5, -1)],
        ] {
            assert!(matches!(
                b.set_price(&Price {
                    tiers: bad,
                    ..p.clone()
                })
                .await,
                Err(StoreError::Invalid(_))
            ));
        }

        // Service tiers, each with its own long-context tiers, and the
        // fast ratio round-trip and are replaced with the price.
        let priority = ServiceTierPrice {
            tier: ServiceTier::Priority,
            input: 5_000_000,
            output: 20_000_000,
            cache_read: Some(500_000),
            cache_write: None,
            cache_write_long: None,
            extras: Extras {
                input_audio: Some(1),
                ..Extras::default()
            },
            tiers: vec![tier(272_000, 10_000_000)],
        };
        let flex = ServiceTierPrice {
            tier: ServiceTier::Flex,
            tiers: Vec::new(),
            ..priority.clone()
        };
        let full = Price {
            tiers: vec![tier(272_000, 5_000_000)],
            service_tiers: vec![flex.clone(), priority.clone()],
            fast_ratio: Some(2_000_000),
            extras: Extras {
                input_audio: Some(40_000_000),
                output_audio: Some(80_000_000),
                cache_read_audio: Some(2_500_000),
                reasoning: Some(30_000_000),
                input_image: Some(3_000_000),
                output_image: Some(60_000_000),
                cache_read_image: Some(1_000_000),
            },
            web_search: Some(10_000),
            web_search_per_request: true,
            off_peak: None,
            ..p.clone()
        };
        b.set_price(&full).await.unwrap();
        assert_eq!(b.prices().await.unwrap(), vec![full.clone()]);
        b.set_price(&p).await.unwrap();
        assert_eq!(b.prices().await.unwrap(), vec![p.clone()]);
        for bad in [
            vec![priority.clone(), priority.clone()],
            vec![ServiceTierPrice {
                tier: ServiceTier::Standard,
                ..priority.clone()
            }],
            vec![ServiceTierPrice {
                tiers: vec![tier(1, 1), tier(1, 2)],
                ..priority.clone()
            }],
        ] {
            assert!(matches!(
                b.set_price(&Price {
                    service_tiers: bad,
                    ..p.clone()
                })
                .await,
                Err(StoreError::Invalid(_))
            ));
        }
        assert!(matches!(
            b.set_price(&Price {
                fast_ratio: Some(0),
                ..p.clone()
            })
            .await,
            Err(StoreError::Invalid(_))
        ));
        b.set_price(&full).await.unwrap();

        sqlx::query(
            "CREATE TRIGGER reject_price BEFORE INSERT ON model_prices
             WHEN NEW.model = 'blocked' BEGIN SELECT RAISE(ABORT, 'fixture write failed'); END",
        )
        .execute(&b.pool)
        .await
        .unwrap();
        let revision = s.runtime_versions(false).await.unwrap().0;
        assert!(matches!(
            b.set_prices(&[
                p.clone(),
                Price {
                    model: "blocked".into(),
                    ..p
                }
            ])
            .await,
            Err(StoreError::Database(_))
        ));
        assert_eq!(b.prices().await.unwrap(), [full]);
        assert_eq!(s.runtime_versions(false).await.unwrap().0, revision);

        b.delete_price("gpt-4o").await.unwrap();
        assert!(
            sqlx::query("SELECT 1 FROM model_price_tiers")
                .fetch_optional(&b.pool)
                .await
                .unwrap()
                .is_none(),
            "tiers go with their price"
        );
        assert!(
            sqlx::query("SELECT 1 FROM model_service_tiers")
                .fetch_optional(&b.pool)
                .await
                .unwrap()
                .is_none(),
            "service tiers go with their price"
        );
        assert!(matches!(
            b.delete_price("gpt-4o").await,
            Err(StoreError::NotFound(_))
        ));

        let g = s.groups().create("vip", None).await.unwrap();
        b.set_group_ratio(g, 1_200_000).await.unwrap();
        assert_eq!(b.snapshot().await.unwrap().group_ratios[&g], 1_200_000);
        assert!(matches!(
            b.set_group_ratio(999, 1).await,
            Err(StoreError::NotFound(_))
        ));
    }
}
