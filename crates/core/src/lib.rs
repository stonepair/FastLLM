//! Gateway domain logic that needs neither HTTP nor a database: what a
//! request costs, the balance ledger, in-flight reservations, session
//! affinity, upstream health, and scheduling.
//!
//! `fastllm-store` persists these types and `fastllm-server` drives them;
//! this crate depends on neither.

pub mod access;
pub mod affinity;
pub mod catalog;
pub mod client;
pub mod clock;
pub mod health;
pub mod ledger;
pub mod limits;
pub mod listing;
pub mod password;
pub mod pricing;
pub mod quota;
pub mod reservation;
pub mod routing;
pub mod schedule;
pub mod settings;
pub mod tags;
