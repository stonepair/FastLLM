//! Hosted CNY checkout and authenticated order lookup for the classic Epay protocol.

use std::{borrow::Cow, collections::BTreeMap};

use axum::{extract::RawQuery, http::Method};
use md5::Md5;
use serde_json::Value;
use sha2::Digest;
use subtle::ConstantTimeEq;

use super::*;

pub(super) mod refunds;

const PROVIDER: PaymentProvider = PaymentProvider::Epay;
const PAID: &str = "TRADE_SUCCESS";
const MAX_RESPONSE: usize = 64 * 1024;

#[derive(Clone)]
pub(crate) struct Epay {
    client: reqwest::Client,
    base: Url,
    merchant_id: String,
    merchant_key: String,
    merchant: String,
    notify_url: Url,
    return_url: Url,
    refund_protocol: Option<refunds::RefundProtocol>,
}

impl std::fmt::Debug for Epay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Epay").finish_non_exhaustive()
    }
}

fn configured_url(value: &str, name: &str) -> Result<Url> {
    let url = Url::parse(value).with_context(|| format!("invalid {name}"))?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    ensure!(
        (url.scheme() == "https" || url.scheme() == "http" && local)
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none(),
        "{name} must be HTTPS or a local HTTP development URL without credentials or a fragment"
    );
    Ok(url)
}

fn token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'-' | b'_'))
}

impl Epay {
    pub(crate) fn from_lookup(get: &impl Fn(&str) -> Option<String>) -> Result<Option<Self>> {
        let read = |name| {
            get(name)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let (base, merchant_id, merchant_key, notify, ret) = match (
            read("FASTLLM_EPAY_GATEWAY_URL"),
            read("FASTLLM_EPAY_MERCHANT_ID"),
            read("FASTLLM_EPAY_MERCHANT_KEY"),
            read("FASTLLM_EPAY_NOTIFY_URL"),
            read("FASTLLM_EPAY_RETURN_URL"),
        ) {
            (None, None, None, None, None) => return Ok(None),
            (Some(base), Some(id), Some(key), Some(notify), Some(ret)) => {
                (base, id, key, notify, ret)
            }
            _ => anyhow::bail!("set all five FASTLLM_EPAY payment settings together"),
        };
        ensure!(token(&merchant_id), "invalid FASTLLM_EPAY_MERCHANT_ID");
        let mut base = configured_url(&base, "FASTLLM_EPAY_GATEWAY_URL")?;
        ensure!(
            base.query().is_none(),
            "FASTLLM_EPAY_GATEWAY_URL must not include a query"
        );
        if !base.path().ends_with('/') {
            let path = format!("{}/", base.path());
            base.set_path(&path);
        }
        let merchant = hex::encode(Sha256::digest(format!("{}\n{merchant_id}", base.as_str())));
        let notify_url = configured_url(&notify, "FASTLLM_EPAY_NOTIFY_URL")?;
        ensure!(
            notify_url.query().is_none(),
            "FASTLLM_EPAY_NOTIFY_URL must not include a query"
        );
        let return_url = configured_url(&ret, "FASTLLM_EPAY_RETURN_URL")?;
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("building Epay HTTP client")?;
        let refund_protocol = match read("FASTLLM_EPAY_REFUND_PROTOCOL").as_deref() {
            None => None,
            Some("classic") => Some(refunds::RefundProtocol::Classic),
            Some("jianpay") => Some(refunds::RefundProtocol::Jianpay),
            Some(_) => anyhow::bail!("FASTLLM_EPAY_REFUND_PROTOCOL must be classic or jianpay"),
        };
        Ok(Some(Self {
            client,
            base,
            merchant_id,
            merchant_key,
            merchant,
            notify_url,
            return_url,
            refund_protocol,
        }))
    }

    pub(super) fn channel(
        &self,
        method: &str,
    ) -> Result<fastllm_store::CheckoutChannel<'_>, AdminError> {
        match method {
            "alipay" => Ok(fastllm_store::CheckoutChannel::Alipay(&self.merchant)),
            "wxpay" => Ok(fastllm_store::CheckoutChannel::Wechat(&self.merchant)),
            _ => Err(AdminError::BadRequest("unknown payment method".into())),
        }
    }

    pub(super) fn matches(&self, order: &PaymentOrder) -> bool {
        order.provider == PROVIDER.key()
            && order.provider_merchant.as_deref() == Some(&self.merchant)
            && order.currency == "cny"
            && matches!(order.payment_method.as_str(), "alipay" | "wxpay")
    }

    pub(super) async fn checkout(
        &self,
        st: &AppState,
        order: PaymentOrder,
    ) -> Result<PaymentOrder, AdminError> {
        if !self.matches(&order) {
            return Err(mismatch());
        }
        if order.checkout_url.is_some()
            || order.confirmed_at.is_some()
            || order.status != "pending"
            || order.expires_at <= unix_secs()
        {
            return Ok(order);
        }
        let amount = format!(
            "{}.{:02}",
            order.amount_cents / 100,
            order.amount_cents % 100
        );
        let name = order
            .package_name
            .as_deref()
            .unwrap_or("FastLLM")
            .replace(|ch: char| matches!(ch, '&' | '=') || ch.is_control(), " ");
        let name = name.trim();
        let merchant_order = order.id.replace('-', "");
        let values = BTreeMap::from([
            ("money", amount.as_str()),
            ("name", if name.is_empty() { "FastLLM" } else { name }),
            ("notify_url", self.notify_url.as_str()),
            ("out_trade_no", merchant_order.as_str()),
            ("pid", self.merchant_id.as_str()),
            ("return_url", self.return_url.as_str()),
            ("type", order.payment_method.as_str()),
        ]);
        let signature = hex::encode(self.sign(values.iter().map(|(&k, &v)| (k, v))));
        let mut url = self.base.join("submit.php").map_err(AdminError::internal)?;
        url.query_pairs_mut()
            .extend_pairs(values)
            .append_pair("sign", &signature)
            .append_pair("sign_type", "MD5");
        st.accounts()
            .attach_epay_checkout(order.account_id, &order.id, url.as_str())
            .await
            .map_err(store_error)
    }

    fn sign<'a>(&self, fields: impl Iterator<Item = (&'a str, &'a str)>) -> [u8; 16] {
        let canonical = fields
            .filter(|(key, value)| !matches!(*key, "sign" | "sign_type") && !value.is_empty())
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join("&");
        let mut hash = Md5::new();
        hash.update(canonical);
        hash.update(self.merchant_key.as_bytes());
        hash.finalize().into()
    }

    async fn paid_order(&self, order: &PaymentOrder) -> Result<Option<String>, AdminError> {
        if !self.matches(order) {
            return Err(mismatch());
        }
        let merchant_order = order.id.replace('-', "");
        let fields = [
            ("act", "order"),
            ("pid", self.merchant_id.as_str()),
            ("key", self.merchant_key.as_str()),
            ("out_trade_no", merchant_order.as_str()),
        ];
        let mut url = self.base.join("api.php").map_err(AdminError::internal)?;
        url.query_pairs_mut().extend_pairs(fields);
        let mut response = self
            .client
            .get(url)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|_| query_error())?;
        let value = read_json(&mut response).await?;
        if scalar(&value["code"]) != "1" {
            return Err(query_error());
        }
        let result = value
            .get("data")
            .filter(|v| v.is_object())
            .unwrap_or(&value);
        if scalar(&result["out_trade_no"]) != merchant_order
            || result
                .get("pid")
                .is_some_and(|pid| scalar(pid) != self.merchant_id)
        {
            return Err(mismatch());
        }
        let paid = if let Some(status) = result.get("trade_status").and_then(Value::as_str) {
            status == PAID
        } else {
            scalar(&result["status"]) == "1"
        };
        if !paid {
            return Ok(None);
        }
        let trade = scalar(&result["trade_no"]);
        if !token(&trade)
            || parse_money(&scalar(&result["money"])) != Some(order.amount_cents)
            || scalar(&result["type"]) != order.payment_method
            || result
                .get("currency")
                .is_some_and(|currency| !scalar(currency).eq_ignore_ascii_case("cny"))
        {
            return Err(mismatch());
        }
        Ok(Some(trade.into_owned()))
    }

    pub(super) async fn reconcile(
        &self,
        st: &AppState,
        order: PaymentOrder,
    ) -> Result<PaymentOrder, AdminError> {
        if order.status == "credited"
            || order.checkout_url.is_none() && order.confirmed_at.is_none()
        {
            return Ok(order);
        }
        let Some(trade) = self.paid_order(&order).await? else {
            return Ok(order);
        };
        settle(st, &order, &trade).await
    }
}

async fn read_json(response: &mut reqwest::Response) -> Result<Value, AdminError> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| query_error())? {
        if body.len().saturating_add(chunk.len()) > MAX_RESPONSE {
            return Err(query_error());
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| query_error())
}

fn scalar(value: &Value) -> Cow<'_, str> {
    match value {
        Value::String(text) => Cow::Borrowed(text),
        Value::Number(number) => Cow::Owned(number.to_string()),
        _ => Cow::Borrowed(""),
    }
}

fn parse_money(value: &str) -> Option<i64> {
    let (whole, fraction) = value.split_once('.').unwrap_or((value, "0"));
    if whole.is_empty()
        || fraction.is_empty()
        || fraction.len() > 2
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|ch| ch.is_ascii_digit())
    {
        return None;
    }
    let cents: i64 = fraction.parse().ok()?;
    let cents = if fraction.len() == 1 {
        cents * 10
    } else {
        cents
    };
    whole
        .parse::<i64>()
        .ok()?
        .checked_mul(100)?
        .checked_add(cents)
}

fn mismatch() -> AdminError {
    AdminError::BadRequest("Epay payment does not match the order".into())
}

fn query_error() -> AdminError {
    AdminError::BadGateway("could not verify the order with Epay".into())
}

async fn settle(
    st: &AppState,
    order: &PaymentOrder,
    trade: &str,
) -> Result<PaymentOrder, AdminError> {
    apply(
        st,
        PaymentUpdate {
            order_id: &order.id,
            provider: PROVIDER,
            is_package: true,
            is_timed: order.valid_days.is_some(),
            is_subscription: false,
            provider_reference: trade,
            amount_cents: order.amount_cents,
            currency: "cny",
            checkout_url: None,
            state: PaymentState::Paid,
        },
    )
    .await
}

pub(crate) async fn webhook(
    State(st): State<Arc<AppState>>,
    method: Method,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Result<&'static str, AdminError> {
    let epay = st
        .epay()
        .ok_or_else(|| AdminError::NotFound("Epay is disabled".into()))?;
    let raw = if method == Method::POST && !body.is_empty() {
        body.as_ref()
    } else {
        query.as_deref().unwrap_or_default().as_bytes()
    };
    if raw.len() > 8192 {
        return Err(mismatch());
    }
    let mut params = BTreeMap::new();
    for (key, value) in form_urlencoded::parse(raw) {
        if !token(&key)
            || value.contains(['&', '='])
            || value.chars().any(char::is_control)
            || params.insert(key, value).is_some()
        {
            return Err(mismatch());
        }
    }
    let field = |name| params.get(name).map_or("", |value| value.as_ref());
    let mut supplied = [0; 16];
    let expected = epay.sign(params.iter().map(|(k, v)| (k.as_ref(), v.as_ref())));
    if !field("sign_type").eq_ignore_ascii_case("MD5")
        || field("pid") != epay.merchant_id
        || hex::decode_to_slice(field("sign"), &mut supplied).is_err()
        || !bool::from(expected.ct_eq(&supplied))
    {
        return Err(AdminError::BadRequest(
            "invalid Epay notification signature".into(),
        ));
    }
    if field("trade_status") != PAID {
        return Ok("success");
    }
    let id = Uuid::parse_str(field("out_trade_no")).map_err(|_| mismatch())?;
    if id.simple().to_string() != field("out_trade_no") {
        return Err(mismatch());
    }
    let id = id.to_string();
    let order = st
        .accounts()
        .provider_payment_order(PROVIDER, &id)
        .await
        .map_err(store_error)?;
    if !epay.matches(&order)
        || field("type") != order.payment_method
        || parse_money(field("money")) != Some(order.amount_cents)
        || !token(field("trade_no"))
        || (params.contains_key("currency") && !field("currency").eq_ignore_ascii_case("cny"))
    {
        return Err(mismatch());
    }
    if order.status == "credited" && order.provider_reference.as_deref() == Some(field("trade_no"))
    {
        return Ok("success");
    }
    let trade = epay.paid_order(&order).await?.ok_or_else(query_error)?;
    if trade != field("trade_no") {
        return Err(mismatch());
    }
    settle(&st, &order, &trade).await?;
    Ok("success")
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::HashMap;

    use axum::{Router, routing::get};
    use fastllm_store::{SecretKey, Store, TopUpPackageInput};
    use serde_json::json;
    use tokio::sync::Mutex;

    use super::*;

    #[tokio::test]
    async fn alipay_and_wechat_settle_cny_packages_through_http() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let gateway_orders = Arc::new(Mutex::new(HashMap::<String, Value>::new()));
        let query_orders = gateway_orders.clone();
        let refund_submissions = Arc::new(AtomicUsize::new(0));
        let submissions = refund_submissions.clone();
        let merchant = Router::new().route(
            "/api.php",
            get(move |RawQuery(query): RawQuery| {
                let query_orders = query_orders.clone();
                async move {
                    let query: HashMap<_, _> =
                        form_urlencoded::parse(query.as_deref().unwrap_or_default().as_bytes())
                            .into_owned()
                            .collect();
                    assert_eq!(query["act"], "order");
                    assert_eq!(query["pid"], "epay_fixture");
                    assert_eq!(query["key"], "fixture-merchant-key");
                    assert_eq!(query["out_trade_no"].len(), 32);
                    Json(
                        query_orders
                            .lock()
                            .await
                            .get(&query["out_trade_no"])
                            .cloned()
                            .unwrap_or_else(|| json!({"code": -1})),
                    )
                }
            })
            .post(move |RawQuery(query): RawQuery, body: Bytes| async move {
                assert_eq!(query.as_deref(), Some("act=refund"));
                let fields: HashMap<_, _> = form_urlencoded::parse(&body).into_owned().collect();
                assert_eq!(fields["trade_no"], "trade_alipay");
                assert_eq!(fields["money"], "68.00");
                assert_eq!(fields["pid"], "epay_fixture");
                submissions.fetch_add(1, Ordering::SeqCst);
                StatusCode::GATEWAY_TIMEOUT
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let merchant_url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, merchant).await.unwrap() });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let notify = format!("{base}/api/payments/epay/notify");
        let settings = crate::Settings::from_lookup(|key| match key {
            "FASTLLM_EPAY_GATEWAY_URL" => Some(merchant_url.clone()),
            "FASTLLM_EPAY_MERCHANT_ID" => Some("epay_fixture".into()),
            "FASTLLM_EPAY_MERCHANT_KEY" => Some("fixture-merchant-key".into()),
            "FASTLLM_EPAY_NOTIFY_URL" => Some(notify.clone()),
            "FASTLLM_EPAY_RETURN_URL" => Some(format!("{base}/portal")),
            "FASTLLM_EPAY_REFUND_PROTOCOL" => Some("classic".into()),
            _ => None,
        })
        .unwrap();
        let store = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        let password = "payment fixture password";
        let member = store
            .members()
            .sign_up(
                "epay-customer",
                None,
                &fastllm_core::password::hash(password).unwrap(),
            )
            .await
            .unwrap();
        let mut input = TopUpPackageInput {
            name: "Wallet credit".into(),
            price_cents: 1000,
            price_cny_cents: Some(Some(6800)),
            credit_amount: 12_000_000,
            enabled: true,
            valid_days: None,
            wallet_fallback: None,
            quota_reset: None,
            auto_renew: None,
        };
        let wallet_package = store
            .accounts()
            .save_top_up_package(None, &input)
            .await
            .unwrap();
        input.name = "Timed API credit".into();
        input.valid_days = Some(7);
        let timed_package = store
            .accounts()
            .save_top_up_package(None, &input)
            .await
            .unwrap();
        let state = Arc::new(AppState::new(store, settings).await.unwrap());
        let router = crate::routes::router(state.clone());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        let client = reqwest::Client::new();
        let login = client
            .post(format!("{base}/api/admin/session"))
            .json(&json!({"username": "epay-customer", "password": password}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let cookie = login
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find(|value| value.starts_with(crate::admin::session::ACCESS_COOKIE))
            .and_then(|value| value.split(';').next())
            .unwrap();
        let orders_url = format!("{base}/api/admin/portal/wallet/orders");
        let mut wallet_order_id = String::new();
        let orders: Value = client
            .get(&orders_url)
            .header(header::COOKIE, cookie)
            .header("x-fastllm-account", member.account_id)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(orders["methods"], json!(["alipay", "wxpay"]));

        for (method, package) in [("alipay", wallet_package), ("wxpay", timed_package)] {
            let request = json!({
                "request_id": Uuid::now_v7().to_string(), "method": method,
                "package": {"id": package.id, "revision": package.revision}
            });
            let order: Value = client
                .post(&orders_url)
                .header(header::COOKIE, cookie)
                .header("x-fastllm-account", member.account_id)
                .json(&request)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            let id = order["id"].as_str().unwrap();
            if method == "alipay" {
                wallet_order_id = id.to_owned();
            }
            assert_eq!(order["payment_method"], method);
            assert_eq!(order["currency"], "cny");
            assert_eq!(order["amount_cents"], 6800);
            assert_eq!(order["credit_amount"], 12_000_000);

            let checkout = Url::parse(order["checkout_url"].as_str().unwrap()).unwrap();
            let params: BTreeMap<_, _> = checkout.query_pairs().collect();
            assert_eq!(checkout.path(), "/submit.php");
            assert_eq!(params["type"], method);
            assert_eq!(params["money"], "68.00");
            assert_eq!(params["out_trade_no"], id.replace('-', ""));
            assert!(!params.contains_key("key"));
            assert_eq!(
                params["sign"],
                hex::encode(
                    state.epay().unwrap().sign(
                        params
                            .iter()
                            .map(|(key, value)| (key.as_ref(), value.as_ref()))
                    )
                )
            );

            // Future edits change new quotes. The original order keeps its amount and credit.
            input.price_cny_cents = Some(Some(9900));
            input.credit_amount = 15_000_000;
            state
                .accounts()
                .save_top_up_package(Some((&package.id, package.revision)), &input)
                .await
                .unwrap();
            let merchant_id = params["out_trade_no"].to_string();
            let trade = format!("trade_{method}");
            let mut review = json!({
                "code": "1", "data": {"out_trade_no": merchant_id, "trade_no": trade,
                "pid": "epay_fixture", "type": method, "status": 1, "money": "68.00"}
            });
            let notification = |amount: &str, wrong_signature: bool| {
                let mut fields = BTreeMap::from([
                    ("money", amount),
                    ("out_trade_no", merchant_id.as_str()),
                    ("trade_no", trade.as_str()),
                    ("type", method),
                    ("trade_status", PAID),
                    ("pid", "epay_fixture"),
                    ("sign_type", "MD5"),
                ]);
                let sign = hex::encode(if wrong_signature {
                    [0; 16]
                } else {
                    state
                        .epay()
                        .unwrap()
                        .sign(fields.iter().map(|(&key, &value)| (key, value)))
                });
                fields.insert("sign", &sign);
                form_urlencoded::Serializer::new(String::new())
                    .extend_pairs(fields)
                    .finish()
            };
            if method == "alipay" {
                for body in [notification("68.00", true), notification("68.01", false)] {
                    let result = client.post(&notify).body(body).send().await.unwrap();
                    assert_eq!(result.status(), StatusCode::BAD_REQUEST);
                }
                review["data"]["money"] = json!("68.01");
                gateway_orders
                    .lock()
                    .await
                    .insert(merchant_id.clone(), review.clone());
                let result = client
                    .post(&notify)
                    .body(notification("68.00", false))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(result.status(), StatusCode::BAD_REQUEST);
                assert_eq!(
                    state
                        .accounts()
                        .user(member.account_id)
                        .await
                        .unwrap()
                        .balance,
                    0
                );
                review["data"]["money"] = json!("68.00");
                gateway_orders
                    .lock()
                    .await
                    .insert(merchant_id.clone(), review);
                state
                    .accounts()
                    .record_confirmed_payment(&PaymentUpdate {
                        order_id: id,
                        provider: PaymentProvider::Epay,
                        is_package: true,
                        is_timed: false,
                        is_subscription: false,
                        provider_reference: &trade,
                        amount_cents: 6800,
                        currency: "cny",
                        checkout_url: None,
                        state: PaymentState::Paid,
                    })
                    .await
                    .unwrap();
                let waiting: Value = client
                    .get(&orders_url)
                    .header(header::COOKIE, cookie)
                    .header("x-fastllm-account", member.account_id)
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                assert_eq!(waiting["orders"][0]["id"], id);
                assert_eq!(waiting["orders"][0]["status"], "paid_uncredited");
                assert!(waiting["orders"][0]["checkout_url"].is_null());
                let query = notification("68.00", false);
                let (a, b) = tokio::join!(
                    client.get(format!("{notify}?{query}")).send(),
                    client.post(&notify).body(query.clone()).send(),
                );
                assert_eq!(a.unwrap().text().await.unwrap(), "success");
                assert_eq!(b.unwrap().text().await.unwrap(), "success");
            } else {
                gateway_orders.lock().await.insert(merchant_id, review);
                // Missed notifications are recovered through the same paid-order check.
                state.reconcile_payment_orders().await.unwrap();
            }
            let saved = state
                .accounts()
                .payment_order(member.account_id, id)
                .await
                .unwrap();
            assert_eq!(saved.status, "credited");
            assert_eq!(saved.provider_reference.as_deref(), Some(trade.as_str()));
        }
        assert_eq!(
            state
                .accounts()
                .user(member.account_id)
                .await
                .unwrap()
                .balance,
            12_000_000
        );
        assert_eq!(
            state
                .accounts()
                .balance_entries(member.account_id)
                .await
                .unwrap()
                .len(),
            1
        );
        let passes = state
            .accounts()
            .usage_passes(member.account_id)
            .await
            .unwrap();
        assert_eq!(passes.len(), 1);
        assert_eq!(passes[0].remaining, 12_000_000);

        let operations = format!("{base}/api/admin/payments");
        let denied = client
            .get(format!("{operations}/orders"))
            .header(header::COOKIE, cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        let setup = client
            .post(format!("{base}/api/admin/setup"))
            .json(&json!({"username": "epay-owner", "password": "operator fixture password"}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let owner = setup
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find(|value| value.starts_with(crate::admin::session::ACCESS_COOKIE))
            .and_then(|value| value.split(';').next())
            .unwrap();
        let orders: Value = client
            .get(format!(
                "{operations}/orders?method=alipay&q={wallet_order_id}"
            ))
            .header(header::COOKIE, owner)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(orders["orders"].as_array().unwrap().len(), 1);
        let detail: Value = client
            .get(format!("{operations}/orders/{wallet_order_id}"))
            .header(header::COOKIE, owner)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(detail["can_refund"], true);
        let refund = format!(
            "{base}/api/admin/users/{}/payment-orders/{wallet_order_id}/refund",
            member.account_id
        );
        let credentials = json!({
            "username": "epay-operator", "password": "operator fixture password", "role": "operator"
        });
        client
            .post(format!("{base}/api/admin/members"))
            .header(header::COOKIE, owner)
            .json(&credentials)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let login = client
            .post(format!("{base}/api/admin/session"))
            .json(&json!({"username": "epay-operator", "password": "operator fixture password"}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let operator = login
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find(|value| value.starts_with(crate::admin::session::ACCESS_COOKIE))
            .and_then(|value| value.split(';').next())
            .unwrap();
        let detail: Value = client
            .get(format!("{operations}/orders/{wallet_order_id}"))
            .header(header::COOKIE, operator)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(detail["can_refund"], false);
        let denied = client
            .post(&refund)
            .header(header::COOKIE, operator)
            .send()
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
        assert_eq!(refund_submissions.load(Ordering::SeqCst), 0);
        let first = client
            .post(&refund)
            .header(header::COOKIE, owner)
            .send()
            .await
            .unwrap();
        assert_eq!(first.status(), StatusCode::BAD_GATEWAY);
        let repeat: Value = client
            .post(&refund)
            .header(header::COOKIE, owner)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(repeat["refund_status"], "pending");
        state.reconcile_payment_orders().await.unwrap();
        assert_eq!(refund_submissions.load(Ordering::SeqCst), 1);
        assert_eq!(
            state
                .accounts()
                .user(member.account_id)
                .await
                .unwrap()
                .balance,
            0
        );
        let end = unix_secs() + 10;
        let csv = client
            .get(format!("{operations}/cash?from=0&to={end}&format=csv"))
            .header(header::COOKIE, owner)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(csv.contains("alipay,cny,pending_refund,6800,"));
        assert!(csv.contains("wxpay,cny,payment,6800,"));
    }
}
