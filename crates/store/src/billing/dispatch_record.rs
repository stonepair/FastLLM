//! The on-disk format of `billing_holds.upstream_attempt`.

use serde::{Deserialize, Serialize};

use crate::{Origin, Outcome, RequestLogRecord, StoreError};

#[cfg(test)]
mod tests;

const VERSION: u64 = 1;

fn is_zero(value: &u64) -> bool {
    *value == 0
}

// V1 keeps the original flat JSON layout. Older replicas ignore the added
// version field, so either version can recover holds during a rolling upgrade.
// Keep these fields and enum spellings stable when changing the log model.
#[derive(Serialize, Deserialize)]
#[serde(remote = "RequestLogRecord")]
struct LogV1 {
    id: i64,
    created_at: i64,
    api_key_id: Option<i64>,
    upstream_id: Option<i64>,
    upstream_name: Option<String>,
    model: String,
    protocol: String,
    upstream_protocol: Option<String>,
    status: u16,
    #[serde(with = "OutcomeV1")]
    outcome: Outcome,
    stream: bool,
    attempts: u32,
    hops: u32,
    first_byte_ms: Option<u32>,
    duration_ms: u32,
    overhead_us: Option<u32>,
    input_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    cache_write_long_tokens: u64,
    output_tokens: u64,
    reasoning_tokens: u64,
    audio_input_tokens: u64,
    audio_output_tokens: u64,
    web_searches: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    web_fetches: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    client_web_fetches: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_hint: Option<String>,
    user_id: Option<i64>,
    member_id: Option<i64>,
    project_id: Option<i64>,
    org_id: Option<i64>,
    cost: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    original_charge: Option<String>,
    upstream_cost: Option<i64>,
    upstream_cost_ratio_ppm: Option<i64>,
    service_tier: Option<String>,
    usage_estimated: bool,
    request_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approval_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    route_groups: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    route_trace: Option<String>,
    #[serde(with = "OriginV1")]
    origin: Origin,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Outcome")]
enum OutcomeV1 {
    Complete,
    UpstreamError,
    ClientGone,
    GatewayError,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Origin")]
enum OriginV1 {
    Client,
    Test,
    Probe,
}

#[derive(Serialize)]
struct RecordRef<'a> {
    reconciliation_version: u64,
    #[serde(flatten, with = "LogV1")]
    log: &'a RequestLogRecord,
}

#[derive(Deserialize)]
struct Record {
    #[serde(default)]
    reconciliation_version: u64,
    #[serde(flatten, with = "LogV1")]
    log: RequestLogRecord,
}

pub(crate) fn encode(log: &RequestLogRecord) -> Result<String, StoreError> {
    serde_json::to_string(&RecordRef {
        reconciliation_version: VERSION,
        log,
    })
    .map_err(|error| StoreError::Invalid(error.to_string()))
}

#[derive(Debug)]
pub(crate) enum DecodeError {
    Malformed(serde_json::Error),
    Unsupported(u64),
}

pub(crate) fn decode(evidence: &str) -> Result<RequestLogRecord, DecodeError> {
    #[derive(Deserialize)]
    struct Version {
        reconciliation_version: u64,
    }

    match serde_json::from_str::<Record>(evidence) {
        Ok(record) if matches!(record.reconciliation_version, 0 | VERSION) => Ok(record.log),
        Ok(record) => Err(DecodeError::Unsupported(record.reconciliation_version)),
        Err(error) => {
            // Future versions can also change the record body. Recognize their
            // version before classifying a decoding failure as damaged evidence.
            if let Ok(header) = serde_json::from_str::<Version>(evidence)
                && !matches!(header.reconciliation_version, 0 | VERSION)
            {
                return Err(DecodeError::Unsupported(header.reconciliation_version));
            }
            Err(DecodeError::Malformed(error))
        }
    }
}
