//! Prometheus metrics at `GET /metrics`.
//!
//! Counters and histograms are updated as requests finish; gauges (key
//! cooldowns, requests in flight) are read from routing and health state
//! when scraped, so they are always current and cost nothing in between.
//!
//! Labels are bounded: protocol pairs, upstream names (from the
//! administrator), the model as the client asked for it only among models
//! some upstream serves (anything else is `other`, so a client cannot make
//! up label values), status classes rather than codes.
//!
//! The recorder belongs to the [`AppState`](crate::state::AppState), not
//! the process: two gateways in one process (tests) keep apart.
//!
//! Access: `FASTLLM_METRICS_TOKEN` as a bearer token; without it,
//! `/metrics` answers only to loopback clients.

use std::fmt::Write as _;
use std::time::Duration;

use fastllm_store::{LogDeliveryObservation, LogOutboxStatus};
use metrics::{Counter, Histogram, Key, Label, Level, Metadata, Recorder};
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle, PrometheusRecorder};

const META: Metadata<'static> = Metadata::new("fastllm", Level::INFO, None);

/// Seconds: from 5 ms to 10 minutes, for whole requests and first bytes.
const LATENCY_BUCKETS: &[f64] = &[
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0, 120.0, 300.0, 600.0,
];
/// Seconds of the gateway's own overhead: microseconds to tens of ms.
const OVERHEAD_BUCKETS: &[f64] = &[
    0.000_05, 0.000_1, 0.000_25, 0.000_5, 0.001, 0.002_5, 0.005, 0.01, 0.025, 0.05, 0.1,
];

/// The gateway's metrics.
pub(crate) struct Metrics {
    recorder: PrometheusRecorder,
    handle: PrometheusHandle,
}

impl std::fmt::Debug for Metrics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Metrics").finish_non_exhaustive()
    }
}

/// One finished relay request, as metrics see it.
pub(crate) struct Finished<'a> {
    pub(crate) upstream: &'a str,
    pub(crate) protocol: &'static str,
    pub(crate) upstream_protocol: &'static str,
    pub(crate) model: &'a str,
    pub(crate) status: u16,
    /// `complete`, `upstream_error`, `client_gone`, `gateway_error`.
    pub(crate) outcome: &'static str,
    pub(crate) stream: bool,
    pub(crate) attempts: u32,
    pub(crate) duration: Duration,
    pub(crate) first_byte: Option<Duration>,
    pub(crate) overhead: Option<Duration>,
    pub(crate) input_tokens: u64,
    pub(crate) cache_read_tokens: u64,
    pub(crate) cache_write_tokens: u64,
    pub(crate) output_tokens: u64,
    pub(crate) reasoning_tokens: u64,
    pub(crate) cost_micro_usd: Option<i64>,
    pub(crate) usage_estimated: bool,
}

/// A status code's class, for a label with few values.
fn status_class(status: u16) -> &'static str {
    match status {
        0 => "none",
        200..=299 => "2xx",
        400..=499 => "4xx",
        500..=599 => "5xx",
        _ => "other",
    }
}

fn label(k: &'static str, v: impl Into<String>) -> Label {
    Label::new(k, v.into())
}

impl Metrics {
    pub(crate) fn new() -> Self {
        let recorder = PrometheusBuilder::new()
            .set_buckets_for_metric(
                metrics_exporter_prometheus::Matcher::Suffix("_seconds".into()),
                LATENCY_BUCKETS,
            )
            .and_then(|b| {
                b.set_buckets_for_metric(
                    metrics_exporter_prometheus::Matcher::Full("fastllm_overhead_seconds".into()),
                    OVERHEAD_BUCKETS,
                )
            })
            .unwrap_or_default()
            .build_recorder();
        let handle = recorder.handle();
        let m = Self { recorder, handle };
        m.describe();
        m
    }

    fn describe(&self) {
        let c = |name: &'static str, help: &'static str| {
            self.recorder
                .describe_counter(name.into(), None, help.into());
        };
        let h = |name: &'static str, help: &'static str| {
            self.recorder.describe_histogram(
                name.into(),
                Some(metrics::Unit::Seconds),
                help.into(),
            );
        };
        c(
            "fastllm_requests_total",
            "Relay requests, by upstream, model, protocols, status class and outcome.",
        );
        c(
            "fastllm_upstream_attempts_total",
            "Upstream tries made, the answering one included.",
        );
        c(
            "fastllm_tokens_total",
            "Tokens, by kind (input, cache_read, cache_write, output, reasoning).",
        );
        c(
            "fastllm_cost_micro_usd_total",
            "Amount charged to billed callers, in micro-USD.",
        );
        c(
            "fastllm_usage_estimated_total",
            "Requests whose usage the upstream did not report and the gateway estimated.",
        );
        c(
            "fastllm_conversion_diagnostics_total",
            "Conversion diagnostics, by code and direction.",
        );
        c(
            "fastllm_refused_total",
            "Requests the gateway answered itself, by reason.",
        );
        c(
            "fastllm_request_log_delivery_attempts_total",
            "Target delivery attempts completed by this worker.",
        );
        c(
            "fastllm_request_log_delivery_results_total",
            "Completed source delivery steps by this worker.",
        );
        c(
            "fastllm_request_log_delivery_source_errors_total",
            "Delivery batches interrupted by a source database error.",
        );
        h(
            "fastllm_request_duration_seconds",
            "Time from receiving a request to its last byte.",
        );
        h(
            "fastllm_first_byte_seconds",
            "Time from receiving a request to the upstream's response headers.",
        );
        h(
            "fastllm_overhead_seconds",
            "The gateway's own time before the upstream send, waits excluded.",
        );
    }

    fn counter(&self, name: &'static str, labels: Vec<Label>) -> Counter {
        self.recorder
            .register_counter(&Key::from_parts(name, labels), &META)
    }

    fn histogram(&self, name: &'static str, labels: Vec<Label>) -> Histogram {
        self.recorder
            .register_histogram(&Key::from_parts(name, labels), &META)
    }

    pub(crate) fn log_delivery(&self, observation: LogDeliveryObservation) {
        use LogDeliveryObservation::{
            Acknowledged, LeaseLost, RetryScheduled, TargetApplied, TargetFailed,
        };
        let (metric, outcome) = match observation {
            TargetApplied => ("fastllm_request_log_delivery_attempts_total", "success"),
            TargetFailed => ("fastllm_request_log_delivery_attempts_total", "failed"),
            Acknowledged => ("fastllm_request_log_delivery_results_total", "acknowledged"),
            RetryScheduled => (
                "fastllm_request_log_delivery_results_total",
                "retry_scheduled",
            ),
            LeaseLost => ("fastllm_request_log_delivery_results_total", "lease_lost"),
        };
        self.counter(metric, vec![label("outcome", outcome)])
            .increment(1);
    }

    pub(crate) fn log_delivery_source_error(&self) {
        self.counter(
            "fastllm_request_log_delivery_source_errors_total",
            Vec::new(),
        )
        .increment(1);
    }

    /// Records a relayed request.
    pub(crate) fn finished(&self, f: &Finished<'_>) {
        let base = || {
            vec![
                label("upstream", f.upstream),
                label("model", f.model),
                label("protocol", f.protocol),
                label("upstream_protocol", f.upstream_protocol),
            ]
        };
        let mut labels = base();
        labels.push(label("status", status_class(f.status)));
        labels.push(label("outcome", f.outcome));
        labels.push(label("stream", if f.stream { "true" } else { "false" }));
        self.counter("fastllm_requests_total", labels).increment(1);
        self.counter(
            "fastllm_upstream_attempts_total",
            vec![label("upstream", f.upstream)],
        )
        .increment(u64::from(f.attempts));
        let mut lat = base();
        lat.push(label("stream", if f.stream { "true" } else { "false" }));
        self.histogram("fastllm_request_duration_seconds", lat.clone())
            .record(f.duration.as_secs_f64());
        if let Some(t) = f.first_byte {
            self.histogram("fastllm_first_byte_seconds", lat)
                .record(t.as_secs_f64());
        }
        if let Some(t) = f.overhead {
            self.histogram(
                "fastllm_overhead_seconds",
                vec![label("protocol", f.protocol)],
            )
            .record(t.as_secs_f64());
        }
        for (kind, n) in [
            ("input", f.input_tokens),
            ("cache_read", f.cache_read_tokens),
            ("cache_write", f.cache_write_tokens),
            ("output", f.output_tokens),
            ("reasoning", f.reasoning_tokens),
        ] {
            if n > 0 {
                let mut l = vec![label("upstream", f.upstream), label("model", f.model)];
                l.push(label("kind", kind));
                self.counter("fastllm_tokens_total", l).increment(n);
            }
        }
        if let Some(c @ 1..) = f.cost_micro_usd {
            self.counter(
                "fastllm_cost_micro_usd_total",
                vec![label("upstream", f.upstream), label("model", f.model)],
            )
            .increment(u64::try_from(c).unwrap_or(0));
        }
        if f.usage_estimated {
            self.counter(
                "fastllm_usage_estimated_total",
                vec![label("upstream", f.upstream)],
            )
            .increment(1);
        }
    }

    /// Records a request the gateway answered without an upstream reply.
    pub(crate) fn refused(&self, protocol: &'static str, status: u16) {
        let reason = match status {
            400 | 413 | 422 => "bad_request",
            401 | 403 => "unauthorized",
            402 => "payment_required",
            404 => "not_found",
            429 => "rate_limited",
            502 | 504 => "upstream_unreachable",
            503 => "busy",
            508 => "loop_detected",
            _ => "other",
        };
        self.counter(
            "fastllm_refused_total",
            vec![label("protocol", protocol), label("reason", reason)],
        )
        .increment(1);
    }

    /// Counts conversion diagnostics by code.
    pub(crate) fn diagnostics(
        &self,
        client: &'static str,
        wire: &'static str,
        codes: &[&'static str],
    ) {
        for code in codes {
            self.counter(
                "fastllm_conversion_diagnostics_total",
                vec![
                    label("code", *code),
                    label("from", client),
                    label("to", wire),
                ],
            )
            .increment(1);
        }
    }

    /// The text exposition, with `gauges` (already formatted) appended.
    pub(crate) fn render(&self, gauges: &str) -> String {
        self.handle.run_upkeep();
        let mut out = self.handle.render();
        out.push_str(gauges);
        out
    }
}

/// Gauges read from live state at scrape time, in the text format.
#[derive(Default)]
pub(crate) struct Gauges {
    out: String,
    described: std::collections::HashSet<&'static str>,
}

impl Gauges {
    pub(crate) fn log_outbox(&mut self, status: Option<&LogOutboxStatus>, sample_up: bool) {
        self.set(
            "fastllm_request_log_outbox_sample_up",
            "Whether the last request log outbox sample succeeded.",
            &[],
            f64::from(u8::from(sample_up)),
        );
        let Some(status) = status else { return };
        for (name, help, value) in [
            (
                "fastllm_request_log_outbox_pending",
                "Events awaiting acknowledgement.",
                status.pending_events as f64,
            ),
            (
                "fastllm_request_log_outbox_payload_bytes",
                "Serialized payload bytes awaiting acknowledgement.",
                status.pending_payload_bytes as f64,
            ),
            (
                "fastllm_request_log_outbox_oldest_age_seconds",
                "Age of the oldest unacknowledged event when sampled.",
                status.oldest_age_seconds() as f64,
            ),
            (
                "fastllm_request_log_outbox_slots_used",
                "Event slots used by queued and reserved events.",
                status.slots_used as f64,
            ),
            (
                "fastllm_request_log_outbox_slot_limit",
                "Shared admission limit in event slots.",
                status.slot_limit as f64,
            ),
            (
                "fastllm_request_log_outbox_utilization_ratio",
                "Fraction of outbox admission capacity in use.",
                status.slots_used as f64 / status.slot_limit as f64,
            ),
            (
                "fastllm_request_log_outbox_sample_timestamp_seconds",
                "Database time of the last successful outbox sample.",
                status.sampled_at as f64,
            ),
        ] {
            self.set(name, help, &[], value);
        }
    }

    pub(crate) fn database_pool(&mut self, stats: fastllm_store::DatabasePoolStats) {
        let backend = [("backend", stats.backend)];
        self.set(
            "fastllm_db_pool_connections",
            "Database connections in the pool.",
            &backend,
            f64::from(stats.connections),
        );
        self.set(
            "fastllm_db_pool_idle_connections",
            "Idle database connections.",
            &backend,
            stats.idle_connections as f64,
        );
        self.set(
            "fastllm_db_pool_max_connections",
            "Maximum connections in the database pool.",
            &backend,
            f64::from(stats.max_connections),
        );
        let acquired = stats.acquire;
        let time = "fastllm_db_acquire_seconds";
        let label = stats.backend;
        let _ = writeln!(
            self.out,
            "# HELP {time} Time to acquire a connection on monitored database paths.\n# TYPE {time} histogram"
        );
        for (upper, count) in fastllm_store::DATABASE_ACQUIRE_BUCKETS
            .into_iter()
            .zip(acquired.buckets)
        {
            let _ = writeln!(
                self.out,
                "{time}_bucket{{backend=\"{label}\",le=\"{upper}\"}} {count}"
            );
        }
        let _ = writeln!(
            self.out,
            "{time}_bucket{{backend=\"{label}\",le=\"+Inf\"}} {}\n{time}_count{{backend=\"{label}\"}} {}\n{time}_sum{{backend=\"{label}\"}} {}",
            acquired.count, acquired.count, acquired.seconds_sum
        );
        let _ = writeln!(
            self.out,
            "# HELP fastllm_db_acquire_timeouts_total Connection checkout timeouts on monitored database paths.\n# TYPE fastllm_db_acquire_timeouts_total counter\nfastllm_db_acquire_timeouts_total{{backend=\"{label}\"}} {}",
            acquired.timeouts
        );
    }

    pub(crate) fn set(&mut self, name: &'static str, help: &str, labels: &[(&str, &str)], v: f64) {
        if self.described.insert(name) {
            let _ = writeln!(self.out, "# HELP {name} {help}\n# TYPE {name} gauge");
        }
        let _ = write!(self.out, "{name}");
        if !labels.is_empty() {
            self.out.push('{');
            for (i, (k, val)) in labels.iter().enumerate() {
                if i > 0 {
                    self.out.push(',');
                }
                let _ = write!(self.out, "{k}=\"{}\"", escape(val));
            }
            self.out.push('}');
        }
        let _ = writeln!(self.out, " {v}");
    }

    pub(crate) fn finish(self) -> String {
        self.out
    }
}

/// Escapes a label value for the text format.
fn escape(v: &str) -> String {
    v.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_and_renders() {
        let m = Metrics::new();
        m.finished(&Finished {
            upstream: "ch",
            protocol: "anthropic",
            upstream_protocol: "openai_chat",
            model: "m",
            status: 200,
            outcome: "complete",
            stream: true,
            attempts: 2,
            duration: Duration::from_millis(1500),
            first_byte: Some(Duration::from_millis(300)),
            overhead: Some(Duration::from_micros(200)),
            input_tokens: 10,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 5,
            reasoning_tokens: 0,
            cost_micro_usd: Some(42),
            usage_estimated: false,
        });
        m.refused("openai_chat", 429);
        m.diagnostics("anthropic", "openai_chat", &["unknown_field_dropped"]);
        let mut g = Gauges::default();
        g.set(
            "fastllm_keys",
            "Keys.",
            &[("upstream", "a\"b"), ("state", "cooling")],
            1.0,
        );
        let text = m.render(&g.finish());
        for want in [
            "fastllm_requests_total{upstream=\"ch\",model=\"m\",protocol=\"anthropic\",upstream_protocol=\"openai_chat\",status=\"2xx\",outcome=\"complete\",stream=\"true\"} 1",
            "fastllm_upstream_attempts_total{upstream=\"ch\"} 2",
            "fastllm_tokens_total{upstream=\"ch\",model=\"m\",kind=\"output\"} 5",
            "fastllm_cost_micro_usd_total{upstream=\"ch\",model=\"m\"} 42",
            "fastllm_refused_total{protocol=\"openai_chat\",reason=\"rate_limited\"} 1",
            "fastllm_conversion_diagnostics_total{code=\"unknown_field_dropped\",from=\"anthropic\",to=\"openai_chat\"} 1",
            "fastllm_first_byte_seconds_bucket{",
            "fastllm_keys{upstream=\"a\\\"b\",state=\"cooling\"} 1",
        ] {
            assert!(text.contains(want), "missing {want}\n{text}");
        }
    }
}
