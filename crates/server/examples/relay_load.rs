//! End-to-end relay load harness against a fake upstream.
//!
//! Starts an in-memory gateway with one fake OpenAI Chat upstream, sends
//! `--requests` completion requests at `--concurrency` workers, and prints
//! throughput, latency percentiles, first-byte time (streaming), process
//! memory and database pool acquisition statistics as JSON.
//!
//! ```sh
//! cargo run --release -p fastllm-server --example relay_load -- \
//!   --requests 2000 --concurrency 32 --mode stream
//! ```

#![allow(clippy::print_stdout, clippy::unwrap_used)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::serve::ListenerExt;
use fastllm_protocol::relay::Protocol;
use fastllm_providers::Provider;
use fastllm_server::{AppState, Settings, app};
use fastllm_store::{NewUpstream, SecretKey, Store};
use futures::StreamExt;
use serde_json::{Value, json};

const API_KEY: &str = "sk-load-test";

struct Args {
    requests: usize,
    concurrency: usize,
    stream: bool,
    model: String,
}

fn parse_args() -> Result<Args> {
    let mut args = Args {
        requests: 1000,
        concurrency: 16,
        stream: false,
        model: "load-model".to_owned(),
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().with_context(|| format!("{name} needs a value"));
        match arg.as_str() {
            "--requests" => args.requests = value("--requests")?.parse()?,
            "--concurrency" => args.concurrency = value("--concurrency")?.parse()?,
            "--model" => args.model = value("--model")?,
            "--mode" => {
                args.stream = match value("--mode")?.as_str() {
                    "json" => false,
                    "stream" => true,
                    other => bail!("unknown mode `{other}`; use json or stream"),
                }
            }
            "-h" | "--help" => {
                println!(
                    "usage: relay_load [--requests N] [--concurrency N] [--mode json|stream] [--model NAME]"
                );
                std::process::exit(0);
            }
            other => bail!("unknown argument `{other}`; try --help"),
        }
    }
    if args.requests == 0 || args.concurrency == 0 {
        bail!("--requests and --concurrency must be positive");
    }
    Ok(args)
}

/// The fake upstream: a non-streamed reply or a short SSE stream.
async fn upstream(State(model): State<String>, body: Bytes) -> Response {
    let Ok(request) = serde_json::from_slice::<Value>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if request["stream"].as_bool().unwrap_or(false) {
        let model = request["model"].as_str().unwrap_or(&model);
        let event = |value: Value| -> Result<Bytes, std::io::Error> {
            Ok(Bytes::from(format!(
                "data: {}\n\n",
                serde_json::to_string(&value).unwrap()
            )))
        };
        let mut chunks = Vec::new();
        let chunk = |delta: Value, finish: Value, usage: Value| {
            json!({
                "id": "chatcmpl-load", "object": "chat.completion.chunk", "created": 0,
                "model": model, "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
                "usage": usage,
            })
        };
        chunks.push(event(chunk(
            json!({"role": "assistant", "content": ""}),
            Value::Null,
            Value::Null,
        )));
        for _ in 0..8 {
            chunks.push(event(chunk(
                json!({"content": "hello "}),
                Value::Null,
                Value::Null,
            )));
        }
        chunks.push(event(chunk(
            json!({}),
            json!("stop"),
            json!({"prompt_tokens": 12, "completion_tokens": 8, "total_tokens": 20}),
        )));
        chunks.push(Ok(Bytes::from_static(b"data: [DONE]\n\n")));
        Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(futures::stream::iter(chunks)))
            .unwrap()
    } else {
        axum::Json(json!({
            "id": "chatcmpl-load", "object": "chat.completion", "created": 0, "model": model,
            "choices": [{"index": 0, "finish_reason": "stop",
                         "message": {"role": "assistant", "content": "hello"}}],
            "usage": {"prompt_tokens": 12, "completion_tokens": 1, "total_tokens": 13},
        }))
        .into_response()
    }
}

struct Sample {
    latency_ms: f64,
    ttfb_ms: Option<f64>,
    ok: bool,
}

async fn worker(
    client: reqwest::Client,
    url: String,
    payload: Bytes,
    stream: bool,
    next: Arc<AtomicUsize>,
    total: usize,
) -> Vec<Sample> {
    let mut samples = Vec::new();
    loop {
        if next.fetch_add(1, Ordering::Relaxed) >= total {
            break;
        }
        let started = Instant::now();
        let outcome: Result<Option<f64>, ()> = async {
            let response = client
                .post(&url)
                .header("authorization", format!("Bearer {API_KEY}"))
                .header("content-type", "application/json")
                .body(payload.clone())
                .send()
                .await
                .map_err(|_| ())?;
            if !response.status().is_success() {
                return Err(());
            }
            if stream {
                let mut body = response.bytes_stream();
                body.next().await.ok_or(())?.map_err(|_| ())?;
                let ttfb = started.elapsed().as_secs_f64() * 1000.0;
                while let Some(chunk) = body.next().await {
                    chunk.map_err(|_| ())?;
                }
                Ok(Some(ttfb))
            } else {
                response.bytes().await.map_err(|_| ())?;
                Ok(None)
            }
        }
        .await;
        let latency_ms = started.elapsed().as_secs_f64() * 1000.0;
        samples.push(Sample {
            latency_ms,
            ttfb_ms: outcome.as_ref().ok().copied().flatten(),
            ok: outcome.is_ok(),
        });
    }
    samples
}

fn summary(values: &mut [f64]) -> Value {
    values.sort_by(f64::total_cmp);
    let pick = |q: f64| values[((values.len() - 1) as f64 * q).round() as usize];
    json!({
        "p50": pick(0.50),
        "p95": pick(0.95),
        "p99": pick(0.99),
        "max": values[values.len() - 1],
        "mean": values.iter().sum::<f64>() / values.len() as f64,
    })
}

/// Resident set size in MiB, from `/proc/self/status` on Linux.
fn rss_mib() -> Option<f64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("VmRSS:"))?;
    let kib: f64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib / 1024.0)
}

async fn serve(router: Router) -> Result<SocketAddr> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    // Small SSE chunks would otherwise wait on Nagle and delayed ACKs.
    let listener = listener.tap_io(|stream| {
        let _ = stream.set_nodelay(true);
    });
    tokio::spawn(async move {
        if let Err(error) = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        {
            eprintln!("server stopped: {error}");
        }
    });
    Ok(addr)
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse_args()?;
    let upstream = serve(
        Router::new()
            .route("/v1/chat/completions", post(upstream))
            .with_state(args.model.clone()),
    )
    .await?;

    let store = Store::in_memory(SecretKey::generate()?.0).await?;
    store
        .upsert(&NewUpstream {
            name: "load".to_owned(),
            protocol: Protocol::OpenAiChat,
            provider: Provider::Generic,
            base_url: format!("http://{upstream}"),
            proxy: None,
            enabled: true,
            settings: serde_json::Map::new(),
            remark: None,
            models: [(args.model.clone(), None)].into_iter().collect(),
            key: Some("upstream-key".to_owned()),
        })
        .await?;
    let keys = store.api_keys();
    let made = keys.create_for_test("load", None).await?;
    keys.set_secret_for_test(made.record.id, API_KEY).await?;

    let state = Arc::new(AppState::new(store.clone(), Settings::from_lookup(|_| None)?).await?);
    state.start_request_log();
    let base = format!("http://{}", serve(app(state.clone())).await?);
    let url = format!("{base}/v1/chat/completions");

    let payload: Bytes = serde_json::to_vec(&json!({
        "model": args.model,
        "messages": [{"role": "user", "content": "Say hello."}],
        "max_tokens": 16,
        "stream": args.stream,
    }))?
    .into();
    let client = reqwest::Client::builder()
        .pool_max_idle_per_host(args.concurrency)
        .timeout(Duration::from_secs(120))
        .build()?;

    let next = Arc::new(AtomicUsize::new(0));
    let started = Instant::now();
    let workers = (0..args.concurrency).map(|_| {
        tokio::spawn(worker(
            client.clone(),
            url.clone(),
            payload.clone(),
            args.stream,
            next.clone(),
            args.requests,
        ))
    });
    let mut samples = Vec::new();
    for worker in workers.collect::<Vec<_>>() {
        samples.extend(worker.await?);
    }
    let elapsed = started.elapsed();
    state.flush_request_log().await;

    let errors = samples.iter().filter(|sample| !sample.ok).count();
    let mut latencies: Vec<f64> = samples.iter().map(|sample| sample.latency_ms).collect();
    let mut ttfbs: Vec<f64> = samples.iter().filter_map(|sample| sample.ttfb_ms).collect();
    let pool = store.pool_stats();
    let acquire_avg_ms = if pool.acquire.count > 0 {
        pool.acquire.seconds_sum * 1000.0 / pool.acquire.count as f64
    } else {
        0.0
    };
    let report = json!({
        "mode": if args.stream { "stream" } else { "json" },
        "model": args.model,
        "concurrency": args.concurrency,
        "requests": samples.len(),
        "errors": errors,
        "duration_secs": elapsed.as_secs_f64(),
        "requests_per_sec": samples.len() as f64 / elapsed.as_secs_f64(),
        "latency_ms": summary(&mut latencies),
        "ttfb_ms": (!ttfbs.is_empty()).then(|| summary(&mut ttfbs)),
        "rss_mib": rss_mib(),
        "database_pool": {
            "backend": pool.backend,
            "connections": pool.connections,
            "max_connections": pool.max_connections,
            "acquire_count": pool.acquire.count,
            "acquire_timeouts": pool.acquire.timeouts,
            "acquire_avg_ms": acquire_avg_ms,
        },
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    if errors > 0 {
        bail!("{errors} of {} requests failed", samples.len());
    }
    Ok(())
}
