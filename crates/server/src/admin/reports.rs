//! Spend reports: `GET /api/admin/reports/spend` for the platform and
//! `GET /api/admin/portal/reports/spend` for a customer account, plus the
//! `key: value` tags they can group by.
//!
//! A report covers one calendar month in the gateway's time zone and
//! groups billed spend by account, member, model, or the value of an
//! account tag (the platform's). Add `format=csv` for a spreadsheet.
//! Requests are attributed to the member recorded with them.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use fastllm_core::access::PortalAction;
use fastllm_core::quota::Period;
use fastllm_core::tags::{Tag, Totals};
use fastllm_store::{SpendBy, SpendScope, Tagged};
use serde::{Deserialize, Serialize};

use super::error::store_error;
use super::{Admin, AdminError, Customer};
use crate::state::AppState;

/// A tag on an account or upstream.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct TagView {
    key: String,
    value: String,
}

impl TagView {
    pub(super) fn pair(self) -> (String, String) {
        (self.key, self.value)
    }
}

pub(super) fn views(tags: Vec<Tag>) -> Vec<TagView> {
    tags.into_iter()
        .map(|t| TagView {
            key: t.key,
            value: t.value,
        })
        .collect()
}

/// A spend report.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct SpendReport {
    /// The month, `YYYY-MM`.
    month: String,
    /// `account`, `member`, `model` or `tag`.
    by: String,
    /// The tag key grouped by, when `by` is `tag`.
    tag: Option<String>,
    rows: Vec<SpendLine>,
    total: SpendLine,
}

/// One line of a spend report.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct SpendLine {
    /// The account or member id; `null` for a model or tag line, or
    /// spending by no member (an API key the platform made).
    id: Option<i64>,
    /// What to show: a name, a model, a tag value; `null` for spending
    /// with none (no member, untagged).
    label: Option<String>,
    requests: u64,
    failed: u64,
    /// micro-USD.
    cost: i64,
    input_tokens: u64,
    output_tokens: u64,
}

impl SpendLine {
    fn of(id: Option<i64>, label: Option<String>, t: &Totals) -> Self {
        Self {
            id,
            label,
            requests: t.requests,
            failed: t.failed,
            cost: t.cost,
            input_tokens: t.input_tokens,
            output_tokens: t.output_tokens,
        }
    }
}

/// The keys and values in use, for suggesting while tagging and for
/// picking a report's grouping.
#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct TagKey {
    key: String,
    values: Vec<String>,
}

pub(super) fn params(q: Option<&str>) -> HashMap<String, String> {
    q.unwrap_or_default()
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (decode(k), decode(v)))
        .collect()
}

/// Percent-decodes a query component (`+` is a space).
fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
                match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(b) => {
                        out.push(b);
                        i += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The month asked for (`month=YYYY-MM`, default this month) as
/// `[from, to)` in Unix milliseconds in the gateway's time zone.
fn month_range(
    p: &HashMap<String, String>,
    tz: chrono::FixedOffset,
) -> Result<(String, i64, i64), AdminError> {
    let now = fastllm_core::clock::unix_secs();
    let at = match p.get("month") {
        None => now,
        Some(m) => {
            let day = chrono::NaiveDate::parse_from_str(&format!("{m}-15"), "%Y-%m-%d")
                .map_err(|_| AdminError::BadRequest("`month` must be YYYY-MM".into()))?;
            day.and_hms_opt(12, 0, 0)
                .and_then(|d| d.and_local_timezone(tz).single())
                .map_or(now, |d| d.timestamp())
        }
    };
    let (from, to) = (Period::Month.start(at, tz), Period::Month.end(at, tz));
    let label = chrono::DateTime::from_timestamp(from, 0)
        .map(|d| d.with_timezone(&tz).format("%Y-%m").to_string())
        .unwrap_or_default();
    Ok((label, from * 1000, to * 1000))
}

/// What a report is grouped by.
enum By {
    Rows(SpendBy),
    Tag(String),
}

fn by_of(p: &HashMap<String, String>, default: SpendBy) -> Result<(By, String), AdminError> {
    let by = p.get("by").map_or("", String::as_str);
    let rows = |b| Ok((By::Rows(b), by.to_owned()));
    match by {
        "" => Ok((
            By::Rows(default),
            match default {
                SpendBy::Account => "account",
                SpendBy::Member => "member",
                SpendBy::Model => "model",
                SpendBy::Project => "project",
            }
            .to_owned(),
        )),
        "account" => rows(SpendBy::Account),
        "member" => rows(SpendBy::Member),
        "model" => rows(SpendBy::Model),
        "tag" => {
            let key = p
                .get("tag")
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty())
                .ok_or_else(|| AdminError::BadRequest("`by=tag` needs `tag=<key>`".into()))?;
            Ok((By::Tag(key), "tag".into()))
        }
        other => Err(AdminError::BadRequest(format!(
            "`by` must be account, member, model or tag, not `{other}`"
        ))),
    }
}

/// Names for ids: accounts and members.
async fn names(
    st: &AppState,
    by: SpendBy,
    scope: SpendScope,
) -> Result<HashMap<i64, String>, AdminError> {
    Ok(match by {
        SpendBy::Account => st
            .accounts()
            .users()
            .await
            .map_err(store_error)?
            .into_iter()
            .filter(|u| match scope {
                SpendScope::Organization(id) => u.org_id == Some(id),
                _ => true,
            })
            .map(|u| (u.id, u.name))
            .collect(),
        SpendBy::Member => st
            .members()
            .list(None)
            .await
            .map_err(store_error)?
            .into_iter()
            .map(|m| (m.id, m.display_name.unwrap_or(m.username)))
            .collect(),
        SpendBy::Model => HashMap::new(),
        SpendBy::Project => st
            .projects()
            .list(match scope {
                SpendScope::Organization(id) => Some(id),
                _ => None,
            })
            .await
            .map_err(store_error)?
            .into_iter()
            .map(|p| (p.id, p.name))
            .collect(),
    })
}

/// Builds a report of `account`'s spending (every account's with
/// `None`), grouped as `p` asks; tags are looked up on `tagged`.
async fn report(
    st: &AppState,
    p: &HashMap<String, String>,
    account: Option<i64>,
    default: SpendBy,
    tagged: Tagged,
) -> Result<SpendReport, AdminError> {
    let (month, from, to) = month_range(p, st.time_zone())?;
    let (by, by_name) = by_of(p, default)?;
    let logs = st.spend_logs();
    let scope = account.map_or(SpendScope::All, SpendScope::Account);
    let (rows, tag) = match by {
        By::Rows(b) => {
            let raw = logs.spend(from, to, b, scope).await.map_err(store_error)?;
            let names = names(st, b, scope).await?;
            let lines = raw
                .iter()
                .map(|r| {
                    let label = match &r.model {
                        Some(m) => Some(m.clone()),
                        None => r.id.and_then(|id| names.get(&id).cloned()),
                    };
                    SpendLine::of(r.id, label, &r.totals)
                })
                .collect();
            (lines, None)
        }
        By::Tag(key) => {
            let base = match tagged {
                Tagged::Account => SpendBy::Account,
                // Spend reports aggregate customer charges.
                Tagged::Upstream => {
                    return Err(AdminError::BadRequest(
                        "spend is not reported by upstream tag".into(),
                    ));
                }
            };
            let raw = logs
                .spend(from, to, base, scope)
                .await
                .map_err(store_error)?;
            let tags = st.tags().all(tagged).await.map_err(store_error)?;
            let pairs: Vec<(Option<i64>, Totals)> =
                raw.into_iter().map(|r| (r.id, r.totals)).collect();
            let lines = fastllm_core::tags::by_tag(&pairs, &key, |id| tags.get(&id).cloned())
                .into_iter()
                .map(|(v, t)| SpendLine::of(None, v, &t))
                .collect();
            (lines, Some(key))
        }
    };
    Ok(finish(month, by_name, tag, rows))
}

fn finish(month: String, by: String, tag: Option<String>, rows: Vec<SpendLine>) -> SpendReport {
    let mut total = Totals::default();
    for r in &rows {
        total.add(&Totals {
            requests: r.requests,
            failed: r.failed,
            cost: r.cost,
            input_tokens: r.input_tokens,
            output_tokens: r.output_tokens,
        });
    }
    SpendReport {
        month,
        by,
        tag,
        rows,
        total: SpendLine::of(None, None, &total),
    }
}

/// JSON, or a CSV download with `format=csv`.
fn respond(p: &HashMap<String, String>, r: SpendReport) -> Response {
    if p.get("format").map(String::as_str) != Some("csv") {
        return Json(r).into_response();
    }
    let mut out =
        String::from("\u{feff}label,requests,failed,cost_usd,input_tokens,output_tokens\n");
    for line in r.rows.iter().chain(std::iter::once(&r.total)) {
        let label = if std::ptr::eq(line, &r.total) {
            "TOTAL".to_owned()
        } else {
            line.label.clone().unwrap_or_else(|| "-".into())
        };
        out.push_str(&format!(
            "{},{},{},{},{},{}\n",
            csv_field(&label),
            line.requests,
            line.failed,
            usd(line.cost),
            line.input_tokens,
            line.output_tokens
        ));
    }
    let name = format!(
        "spend-{}-{}.csv",
        r.month,
        r.tag.as_deref().unwrap_or(&r.by)
    );
    let mut res = out.into_response();
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    if let Ok(v) = HeaderValue::from_str(&format!(
        "attachment; filename=\"{}\"",
        name.replace(
            |c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '.',
            "_"
        )
    )) {
        h.insert(header::CONTENT_DISPOSITION, v);
    }
    res
}

/// A CSV field, quoted when it needs to be. A leading `=`, `+`, `-` or
/// `@` is prefixed with `'` so spreadsheets do not run it as a formula.
pub(super) fn csv_field(s: &str) -> String {
    let s = if s.starts_with(['=', '+', '-', '@']) && s != "-" {
        format!("'{s}")
    } else {
        s.to_owned()
    };
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

/// micro-USD as dollars with six decimals, no rounding.
fn usd(micro: i64) -> String {
    let sign = if micro < 0 { "-" } else { "" };
    let a = micro.unsigned_abs();
    format!("{sign}{}.{:06}", a / 1_000_000, a % 1_000_000)
}

/// `GET /api/admin/reports/spend?month=&by=&tag=&account=&format=`.
pub(super) async fn platform_spend(
    _: Admin,
    State(st): State<Arc<AppState>>,
    RawQuery(q): RawQuery,
) -> Result<Response, AdminError> {
    let p = params(q.as_deref());
    let account = p
        .get("account")
        .map(|a| {
            a.parse::<i64>()
                .map_err(|_| AdminError::BadRequest("`account` must be an id".into()))
        })
        .transpose()?;
    let r = report(&st, &p, account, SpendBy::Account, Tagged::Account).await?;
    Ok(respond(&p, r))
}

/// `GET /api/admin/portal/reports/spend?month=&by=&format=`: the
/// account's spend, by member (the default) or model.
pub(super) async fn portal_spend(
    me: Customer,
    State(st): State<Arc<AppState>>,
    RawQuery(q): RawQuery,
) -> Result<Response, AdminError> {
    let p = params(q.as_deref());
    me.require(PortalAction::SeeAllApiKeys)?;
    if !matches!(
        p.get("by").map(String::as_str),
        None | Some("member" | "model")
    ) {
        return Err(AdminError::BadRequest(
            "`by` must be member or model".into(),
        ));
    }
    let r = report(&st, &p, Some(me.account), SpendBy::Member, Tagged::Account).await?;
    Ok(respond(&p, r))
}

pub(super) async fn organization_spend(
    st: &AppState,
    id: i64,
    q: Option<&str>,
) -> Result<Response, AdminError> {
    let p = params(q);
    let (month, from, to) = month_range(&p, st.time_zone())?;
    let (by, name) = match p.get("by").map(String::as_str) {
        None | Some("team") => (SpendBy::Account, "team"),
        Some("project") => (SpendBy::Project, "project"),
        _ => {
            return Err(AdminError::BadRequest(
                "`by` must be team or project".into(),
            ));
        }
    };
    let scope = SpendScope::Organization(id);
    let names = names(st, by, scope).await?;
    let rows = st
        .spend_logs()
        .spend(from, to, by, scope)
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|r| {
            let label = r.id.map(|key| {
                names
                    .get(&key)
                    .cloned()
                    .unwrap_or_else(|| format!("#{key}"))
            });
            SpendLine::of(r.id, label, &r.totals)
        })
        .collect();
    Ok(respond(&p, finish(month, name.into(), None, rows)))
}

/// Tag keys in use and their values, sorted.
fn keys_of(all: HashMap<i64, Vec<Tag>>, keep: impl Fn(i64) -> bool) -> Vec<TagKey> {
    let mut by: std::collections::BTreeMap<String, (String, std::collections::BTreeSet<String>)> =
        std::collections::BTreeMap::new();
    for (id, tags) in all {
        if !keep(id) {
            continue;
        }
        for t in tags {
            by.entry(t.key.to_lowercase())
                .or_insert_with(|| (t.key.clone(), std::collections::BTreeSet::new()))
                .1
                .insert(t.value);
        }
    }
    by.into_values()
        .map(|(key, values)| TagKey {
            key,
            values: values.into_iter().collect(),
        })
        .collect()
}

/// `GET /api/admin/tags`: account tag keys and values in use.
pub(super) async fn platform_tags(
    _: Admin,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Vec<TagKey>>, AdminError> {
    let all = st.tags().all(Tagged::Account).await.map_err(store_error)?;
    Ok(Json(keys_of(all, |_| true)))
}

/// `GET /api/admin/upstreams/tags`: upstream tag keys and values in use.
pub(super) async fn upstream_tags(
    _: Admin,
    State(st): State<Arc<AppState>>,
) -> Result<Json<Vec<TagKey>>, AdminError> {
    let all = st.tags().all(Tagged::Upstream).await.map_err(store_error)?;
    Ok(Json(keys_of(all, |_| true)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_cells_are_safe() {
        assert_eq!(csv_field("研发"), "研发");
        assert_eq!(csv_field("a,b"), "\"a,b\"");
        assert_eq!(csv_field("=cmd()"), "'=cmd()");
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(usd(1_500_000), "1.500000");
        assert_eq!(usd(-7), "-0.000007");
        assert_eq!(decode("%E7%A0%94%E5%8F%91+x"), "研发 x");
    }
}
