//! Stripe-hosted checkout and authenticated settlement for wallet top-ups.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path, State, rejection::JsonRejection};
use axum::http::{HeaderMap, StatusCode, header};
use fastllm_core::{
    access::{Area, PortalAction},
    clock::unix_secs,
};
use fastllm_store::{
    CheckoutChannel, PaymentOrder, PaymentProvider, PaymentSelection, PaymentState, PaymentUpdate,
    StoreError,
};
use futures::{StreamExt, stream};
use hmac::{Hmac, KeyInit, Mac};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use uuid::Uuid;

use crate::admin::top_up_packages::TopUpPackageView;
use crate::admin::{Admin, AdminError, Customer, store_error};
use crate::state::AppState;

mod epay;
mod refunds;
mod subscriptions;
pub(crate) use epay::{Epay, webhook as epay_webhook};
pub(crate) use refunds::{admin_refund, admin_resolve as admin_resolve_refund};
pub(crate) use subscriptions::{SubscriptionView, admin_cancel, wallet_cancel};

const ORDER_METADATA: &str = "fastllm_wallet_order";
const PACKAGE_ORDER_METADATA: &str = "fastllm_wallet_package_order";
const PASS_ORDER_METADATA: &str = "fastllm_wallet_pass_order";
const WEBHOOK_TOLERANCE_SECS: u64 = 5 * 60;

#[derive(Clone)]
pub(crate) struct Stripe {
    client: reqwest::Client,
    api_base: Url,
    return_url: Url,
    secret_key: String,
    signing_secret: String,
    livemode: bool,
    refunds_enabled: bool,
}

impl std::fmt::Debug for Stripe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stripe")
            .field("livemode", &self.livemode)
            .finish_non_exhaustive()
    }
}

impl Stripe {
    pub(crate) fn from_lookup(get: &impl Fn(&str) -> Option<String>) -> Result<Option<Self>> {
        let read = |key| {
            get(key)
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        let values = (
            read("FASTLLM_STRIPE_SECRET_KEY"),
            read("FASTLLM_STRIPE_WEBHOOK_SECRET"),
            read("FASTLLM_STRIPE_RETURN_URL"),
        );
        let (secret_key, signing_secret, return_url) = match values {
            (None, None, None) => return Ok(None),
            (Some(key), Some(signing), Some(url)) => (key, signing, url),
            _ => anyhow::bail!(
                "set FASTLLM_STRIPE_SECRET_KEY, FASTLLM_STRIPE_WEBHOOK_SECRET and FASTLLM_STRIPE_RETURN_URL together"
            ),
        };
        let livemode = secret_key.starts_with("sk_live_") || secret_key.starts_with("rk_live_");
        ensure!(
            livemode || secret_key.starts_with("sk_test_") || secret_key.starts_with("rk_test_"),
            "FASTLLM_STRIPE_SECRET_KEY must be a Stripe secret or restricted key"
        );
        ensure!(
            signing_secret.starts_with("whsec_"),
            "FASTLLM_STRIPE_WEBHOOK_SECRET must be a Stripe webhook signing secret"
        );
        let return_url = Url::parse(&return_url).context("invalid FASTLLM_STRIPE_RETURN_URL")?;
        let local = matches!(
            return_url.host_str(),
            Some("localhost" | "127.0.0.1" | "[::1]")
        );
        ensure!(
            (return_url.scheme() == "https" || local && return_url.scheme() == "http")
                && return_url.host().is_some()
                && return_url.username().is_empty()
                && return_url.password().is_none(),
            "FASTLLM_STRIPE_RETURN_URL must be HTTPS or a local HTTP development URL"
        );
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .context("building Stripe HTTP client")?;
        let refunds_enabled = read("FASTLLM_STRIPE_REFUNDS_ENABLED")
            .map(|enabled| enabled.parse::<bool>())
            .transpose()
            .context("FASTLLM_STRIPE_REFUNDS_ENABLED must be true or false")?
            .unwrap_or_default();
        Ok(Some(Self {
            client,
            api_base: Url::parse("https://api.stripe.com/v1/")?,
            return_url,
            secret_key,
            signing_secret,
            livemode,
            refunds_enabled,
        }))
    }

    async fn checkout(&self, order: &PaymentOrder) -> Result<CheckoutSession, AdminError> {
        let key = format!("fastllm-wallet-{}", order.id);
        // Older replicas recognize only the ordinary order marker. They
        // must not attempt to settle package orders during a rolling upgrade.
        let recurring = order.auto_renew == Some(true);
        let metadata_field = if recurring {
            "metadata[fastllm_wallet_subscription_order]"
        } else if order.valid_days.is_some() {
            "metadata[fastllm_wallet_pass_order]"
        } else if order.package_id.is_some() {
            "metadata[fastllm_wallet_package_order]"
        } else {
            "metadata[fastllm_wallet_order]"
        };
        let mut form = vec![
            (
                "mode",
                if recurring { "subscription" } else { "payment" }.to_owned(),
            ),
            ("payment_method_types[0]", "card".to_owned()),
            ("line_items[0][quantity]", "1".to_owned()),
            (
                "line_items[0][price_data][currency]",
                order.currency.clone(),
            ),
            (
                "line_items[0][price_data][product_data][name]",
                order
                    .package_name
                    .clone()
                    .unwrap_or_else(|| "FastLLM account credit".to_owned()),
            ),
            (
                "line_items[0][price_data][unit_amount]",
                order.amount_cents.to_string(),
            ),
            ("client_reference_id", order.id.clone()),
            (metadata_field, order.id.clone()),
            ("success_url", self.return_url.to_string()),
            ("cancel_url", self.return_url.to_string()),
            ("expires_at", order.expires_at.to_string()),
            ("adaptive_pricing[enabled]", "false".to_owned()),
        ];
        if recurring {
            form.extend([
                (
                    "subscription_data[metadata][fastllm_subscription_order]",
                    order.id.clone(),
                ),
                (
                    "line_items[0][price_data][recurring][interval]",
                    "day".to_owned(),
                ),
                (
                    "line_items[0][price_data][recurring][interval_count]",
                    order
                        .valid_days
                        .ok_or_else(|| {
                            AdminError::internal(std::io::Error::other(
                                "missing recurring package duration",
                            ))
                        })?
                        .to_string(),
                ),
            ]);
        }
        let endpoint = self
            .api_base
            .join("checkout/sessions")
            .map_err(AdminError::internal)?;
        let request = self
            .client
            .post(endpoint)
            .bearer_auth(&self.secret_key)
            .header("Idempotency-Key", key)
            .form(&form);
        self.send(request).await
    }

    async fn session(&self, session: &str) -> Result<CheckoutSession, AdminError> {
        if !valid_session_id(session) {
            return Err(AdminError::internal(std::io::Error::other(
                "invalid stored Stripe session ID",
            )));
        }
        let endpoint = self
            .api_base
            .join(&format!("checkout/sessions/{session}"))
            .map_err(AdminError::internal)?;
        self.send(self.client.get(endpoint).bearer_auth(&self.secret_key))
            .await
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Result<CheckoutSession, AdminError> {
        let response = request
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|error| {
                tracing::warn!(status = ?error.status(), "Stripe Checkout request failed");
                AdminError::BadGateway(
                    "could not reach or complete the Stripe Checkout request".into(),
                )
            })?;
        response.json().await.map_err(|_| {
            AdminError::BadGateway("Stripe returned an invalid Checkout Session".into())
        })
    }
}

#[derive(Deserialize)]
struct CheckoutSession {
    id: String,
    mode: String,
    status: String,
    payment_status: String,
    livemode: bool,
    amount_total: Option<i64>,
    currency: Option<String>,
    client_reference_id: Option<String>,
    #[serde(default)]
    metadata: std::collections::HashMap<String, String>,
    url: Option<String>,
    subscription: Option<String>,
    payment_intent: Option<String>,
}

fn valid_session_id(id: &str) -> bool {
    id.len() <= 255
        && id.strip_prefix("cs_").is_some_and(|tail| {
            !tail.is_empty() && tail.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        })
}

impl CheckoutSession {
    fn order_reference(&self) -> Option<(&str, bool, bool, bool)> {
        match (
            self.metadata.get(ORDER_METADATA),
            self.metadata.get(PACKAGE_ORDER_METADATA),
            self.metadata.get(PASS_ORDER_METADATA),
            self.metadata.get(subscriptions::SESSION_METADATA),
        ) {
            (Some(id), None, None, None) => Some((id, false, false, false)),
            (None, Some(id), None, None) => Some((id, true, false, false)),
            (None, None, Some(id), None) => Some((id, true, true, false)),
            (None, None, None, Some(id)) => Some((id, true, true, true)),
            _ => None,
        }
    }

    fn update(&self, live: bool, order: &str) -> Result<PaymentUpdate<'_>, AdminError> {
        let invalid =
            || AdminError::BadRequest("Checkout Session does not match a FastLLM order".into());
        let Some((reference, is_package, is_timed, is_subscription)) = self.order_reference()
        else {
            return Err(invalid());
        };
        if reference != order
            || self.client_reference_id.as_deref() != Some(reference)
            || self.livemode != live
            || self.mode
                != if is_subscription {
                    "subscription"
                } else {
                    "payment"
                }
            || !valid_session_id(&self.id)
        {
            return Err(invalid());
        }
        let state = match (self.status.as_str(), self.payment_status.as_str()) {
            ("complete", "paid") if !is_subscription => PaymentState::Paid,
            ("complete", "paid") => PaymentState::Processing,
            ("complete", "unpaid") => PaymentState::Processing,
            ("open", "unpaid") => PaymentState::Open,
            ("expired", "unpaid") => PaymentState::Expired,
            _ => return Err(invalid()),
        };
        let checkout_url = self.url.as_deref().filter(|url| {
            Url::parse(url).is_ok_and(|url| {
                url.scheme() == "https"
                    && url.host().is_some()
                    && url.username().is_empty()
                    && url.password().is_none()
            })
        });
        if state == PaymentState::Open && checkout_url.is_none() {
            return Err(invalid());
        }
        Ok(PaymentUpdate {
            order_id: reference,
            is_package,
            is_timed,
            is_subscription,
            provider: PaymentProvider::Stripe,
            provider_reference: &self.id,
            amount_cents: self.amount_total.ok_or_else(invalid)?,
            currency: self.currency.as_deref().ok_or_else(invalid)?,
            checkout_url,
            state,
        })
    }
}

#[derive(Deserialize)]
struct Event {
    #[serde(rename = "type")]
    kind: String,
    livemode: bool,
    data: EventData,
}

#[derive(Deserialize)]
struct EventData {
    object: serde_json::Value,
}

fn verify_signature(secret: &str, header: &str, body: &[u8], now: i64) -> bool {
    let values = || {
        header
            .split(',')
            .filter_map(|item| item.trim().split_once('='))
    };
    let Some(timestamp) = values().find_map(|(key, value)| (key == "t").then_some(value)) else {
        return false;
    };
    let Ok(time) = timestamp.parse::<i64>() else {
        return false;
    };
    if now.abs_diff(time) > WEBHOOK_TOLERANCE_SECS {
        return false;
    }
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(timestamp.as_bytes());
    mac.update(b".");
    mac.update(body);
    values().filter(|(key, _)| *key == "v1").any(|(_, value)| {
        hex::decode(value).is_ok_and(|signature| mac.clone().verify_slice(&signature).is_ok())
    })
}

pub(crate) async fn webhook(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, AdminError> {
    let stripe = configured(&st)?;
    let signature = headers
        .get("stripe-signature")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if !verify_signature(&stripe.signing_secret, signature, &body, unix_secs()) {
        return Err(AdminError::BadRequest(
            "invalid Stripe webhook signature".into(),
        ));
    }
    let event: Event = serde_json::from_slice(&body)
        .map_err(|_| AdminError::BadRequest("invalid Stripe webhook body".into()))?;
    if event.livemode != stripe.livemode {
        return Ok(StatusCode::NO_CONTENT);
    }
    if matches!(
        event.kind.as_str(),
        "refund.created" | "refund.updated" | "refund.failed"
    ) {
        refunds::webhook(&st, stripe, &event.data.object).await?;
        return Ok(StatusCode::NO_CONTENT);
    }
    if !matches!(
        event.kind.as_str(),
        "checkout.session.completed"
            | "checkout.session.async_payment_succeeded"
            | "checkout.session.expired"
    ) {
        return match subscriptions::webhook(&st, stripe, &event.kind, &event.data.object).await {
            Ok(()) | Err(AdminError::NotFound(_)) => Ok(StatusCode::NO_CONTENT),
            Err(error) => Err(error),
        };
    }
    if !event.data.object.get("metadata").is_some_and(|metadata| {
        metadata.get(ORDER_METADATA).is_some()
            || metadata.get(PACKAGE_ORDER_METADATA).is_some()
            || metadata.get(PASS_ORDER_METADATA).is_some()
            || metadata.get(subscriptions::SESSION_METADATA).is_some()
    }) {
        return Ok(StatusCode::NO_CONTENT);
    }
    let session: CheckoutSession = serde_json::from_value(event.data.object)
        .map_err(|_| AdminError::BadRequest("invalid Stripe Checkout Session".into()))?;
    let (id, _, _, _) = session
        .order_reference()
        .ok_or_else(|| AdminError::BadRequest("missing Stripe order reference".into()))?;
    match apply_session(&st, stripe, &session, id).await {
        Ok(_) | Err(AdminError::NotFound(_)) => Ok(StatusCode::NO_CONTENT),
        Err(error) => Err(error),
    }
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct PaymentOrderView {
    id: String,
    amount_cents: i64,
    currency: String,
    payment_method: String,
    credit_amount: i64,
    package_name: Option<String>,
    valid_days: Option<i64>,
    auto_renew: bool,
    status: String,
    checkout_url: Option<String>,
    created_at: i64,
    expires_at: i64,
    credited_at: Option<i64>,
    refund_status: Option<String>,
    can_refund: bool,
}

impl PaymentOrderView {
    fn from_order(order: PaymentOrder, show_checkout: bool, manage_refunds: bool) -> Self {
        let usable = order.expires_at > unix_secs()
            && order.status == "pending"
            && order.confirmed_at.is_none();
        let can_refund =
            manage_refunds && order.supports_wallet_refund() && order.refund_status.is_none();
        Self {
            id: order.id,
            amount_cents: order.amount_cents,
            currency: order.currency,
            payment_method: order.payment_method,
            credit_amount: order.credit_amount,
            package_name: order.package_name,
            valid_days: order.valid_days,
            auto_renew: order.auto_renew == Some(true),
            status: if order.status == "pending" && order.confirmed_at.is_some() {
                "paid_uncredited".into()
            } else if order.provider_reference.is_none() && !usable && order.status == "pending" {
                "expired".into()
            } else {
                order.status
            },
            checkout_url: if usable && show_checkout {
                order.checkout_url
            } else {
                None
            },
            created_at: order.created_at,
            expires_at: order.expires_at,
            credited_at: order.credited_at,
            refund_status: order.refund_status,
            can_refund,
        }
    }
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct OrderList {
    enabled: bool,
    methods: Vec<String>,
    orders: Vec<PaymentOrderView>,
    packages: Vec<TopUpPackageView>,
    passes: Vec<UsagePassView>,
    subscriptions: Vec<SubscriptionView>,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub(crate) struct UsagePassView {
    id: String,
    name: String,
    credit_amount: i64,
    remaining: i64,
    wallet_fallback: bool,
    quota_reset: Option<String>,
    next_reset_at: Option<i64>,
    starts_at: i64,
    expires_at: i64,
}

impl From<fastllm_store::UsagePass> for UsagePassView {
    fn from(pass: fastllm_store::UsagePass) -> Self {
        Self {
            id: pass.id,
            name: pass.name,
            credit_amount: pass.credit_amount,
            remaining: pass.remaining,
            wallet_fallback: pass.wallet_fallback,
            quota_reset: pass.quota_reset,
            next_reset_at: pass.next_reset_at,
            starts_at: pass.starts_at,
            expires_at: pass.expires_at,
        }
    }
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct CreatePaymentOrder {
    request_id: String,
    #[cfg_attr(feature = "ts", ts(optional))]
    method: Option<String>,
    #[cfg_attr(feature = "ts", ts(optional))]
    amount_cents: Option<i64>,
    #[cfg_attr(feature = "ts", ts(optional))]
    package: Option<PaymentPackageSelection>,
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub(crate) struct PaymentPackageSelection {
    id: String,
    revision: i64,
}

fn configured(st: &AppState) -> Result<&Stripe, AdminError> {
    st.stripe()
        .ok_or_else(|| AdminError::NotFound("Stripe Checkout is disabled".into()))
}

pub(crate) fn payment_ops_actions(
    st: &AppState,
    order: &PaymentOrder,
    submitted: bool,
) -> (bool, bool, bool) {
    let refund = refunds::enabled(st, order);
    let can_refund = refund && order.supports_wallet_refund() && order.refund_status.is_none();
    let can_refresh = match order.provider.as_str() {
        "stripe" => {
            st.stripe().is_some() && (order.status != "credited" || order.auto_renew == Some(true))
        }
        "epay" => st.epay().is_some_and(|epay| epay.matches(order)) && order.status != "credited",
        _ => false,
    };
    let can_check_refund = match order.provider.as_str() {
        "stripe" => st.stripe().is_some(),
        "epay" => refund && (!submitted || st.epay().is_some_and(Epay::can_query_refund)),
        _ => false,
    } && order.refund_status.as_deref() == Some("pending");
    (can_refresh, can_refund, can_check_refund)
}

pub(crate) async fn orders(
    me: Customer,
    State(st): State<Arc<AppState>>,
) -> Result<(HeaderMap, Json<OrderList>), AdminError> {
    me.require(PortalAction::ManageSettings)?;
    list(&st, me.account, true).await
}

pub(crate) async fn admin_orders(
    admin: Admin,
    State(st): State<Arc<AppState>>,
    Path(account): Path<i64>,
) -> Result<(HeaderMap, Json<OrderList>), AdminError> {
    admin.require_owner()?;
    list(&st, account, false).await
}

fn no_store() -> HeaderMap {
    HeaderMap::from_iter([(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    )])
}

async fn list(
    st: &AppState,
    account: i64,
    show_checkout: bool,
) -> Result<(HeaderMap, Json<OrderList>), AdminError> {
    let stripe = st.stripe();
    let epay = st.epay();
    let enabled = stripe.is_some() || epay.is_some();
    let mut methods = Vec::new();
    if stripe.is_some() {
        methods.push("stripe".to_owned());
    }
    if epay.is_some() {
        methods.extend(["alipay".to_owned(), "wxpay".to_owned()]);
    }
    let orders = st
        .accounts()
        .payment_orders(account)
        .await
        .map_err(store_error)?
        .into_iter()
        .map(|order| {
            let available = if order.provider == PaymentProvider::Epay.key() {
                epay.is_some_and(|epay| epay.matches(&order))
            } else {
                stripe.is_some()
            };
            let manage_refunds = !show_checkout && refunds::enabled(st, &order);
            PaymentOrderView::from_order(order, available && show_checkout, manage_refunds)
        })
        .collect();
    let packages = if enabled && show_checkout {
        st.accounts()
            .top_up_packages(false)
            .await
            .map_err(store_error)?
            .into_iter()
            .filter(|package| {
                stripe.is_some()
                    || package.price_cny_cents.is_some() && package.auto_renew != Some(true)
            })
            .map(Into::into)
            .collect()
    } else {
        Vec::new()
    };
    let passes = st
        .accounts()
        .usage_passes(account)
        .await
        .map_err(store_error)?
        .into_iter()
        .map(Into::into)
        .collect();
    let subscriptions = st
        .accounts()
        .wallet_subscriptions(account)
        .await
        .map_err(store_error)?
        .into_iter()
        .map(Into::into)
        .collect();
    Ok((
        no_store(),
        Json(OrderList {
            enabled,
            methods,
            orders,
            packages,
            passes,
            subscriptions,
        }),
    ))
}

pub(crate) async fn create(
    me: Customer,
    State(st): State<Arc<AppState>>,
    body: Result<Json<CreatePaymentOrder>, JsonRejection>,
) -> Result<(HeaderMap, Json<PaymentOrderView>), AdminError> {
    me.require(PortalAction::ManageSettings)?;
    let Json(body) = body.map_err(|error| AdminError::BadRequest(error.body_text()))?;
    let method = body.method.as_deref().unwrap_or("stripe");
    let epay = match method {
        "stripe" => None,
        "alipay" | "wxpay" => Some(
            st.epay()
                .ok_or_else(|| AdminError::NotFound("Epay is disabled".into()))?,
        ),
        _ => return Err(AdminError::BadRequest("unknown payment method".into())),
    };
    let channel = match epay {
        Some(epay) => epay.channel(method)?,
        None => {
            configured(&st)?;
            CheckoutChannel::Stripe
        }
    };
    let request_id = Uuid::parse_str(&body.request_id)
        .map_err(|_| AdminError::BadRequest("request_id must be a UUID".into()))?;
    let package_id;
    let selection = match (body.amount_cents, body.package) {
        (Some(cents), None) => PaymentSelection::Custom(cents),
        (None, Some(package)) => {
            package_id = Uuid::parse_str(&package.id)
                .map_err(|_| AdminError::BadRequest("invalid top-up package ID".into()))?
                .to_string();
            PaymentSelection::Package {
                id: &package_id,
                revision: package.revision,
            }
        }
        _ => {
            return Err(AdminError::BadRequest(
                "choose one amount or one top-up package".into(),
            ));
        }
    };
    let mut order = st
        .accounts()
        .open_checkout_order(me.account, request_id, selection, channel)
        .await
        .map_err(store_error)?;
    if let Some(epay) = epay {
        order = epay.checkout(&st, order).await?;
    } else if order.provider_reference.is_none()
        && order.status == "pending"
        && order.expires_at > unix_secs()
    {
        let stripe = configured(&st)?;
        let session = stripe.checkout(&order).await?;
        order = apply_session(&st, stripe, &session, &order.id).await?;
    }
    Ok((
        no_store(),
        Json(PaymentOrderView::from_order(order, true, false)),
    ))
}

pub(crate) async fn refresh(
    me: Customer,
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<(HeaderMap, Json<PaymentOrderView>), AdminError> {
    me.require(PortalAction::ManageSettings)?;
    reconcile(&st, me.account, &id, true).await
}

pub(crate) async fn admin_refresh(
    admin: Admin,
    State(st): State<Arc<AppState>>,
    Path((account, id)): Path<(i64, String)>,
) -> Result<(HeaderMap, Json<PaymentOrderView>), AdminError> {
    admin.require(Area::Accounts, true)?;
    reconcile(&st, account, &id, false).await
}

async fn reconcile(
    st: &AppState,
    account: i64,
    id: &str,
    show_checkout: bool,
) -> Result<(HeaderMap, Json<PaymentOrderView>), AdminError> {
    let order = st
        .accounts()
        .payment_order(account, id)
        .await
        .map_err(store_error)?;
    let order = reconcile_provider_order(st, order, show_checkout).await?;
    let manage_refunds = !show_checkout && refunds::enabled(st, &order);
    Ok((
        no_store(),
        Json(PaymentOrderView::from_order(
            order,
            show_checkout,
            manage_refunds,
        )),
    ))
}

async fn reconcile_provider_order(
    st: &AppState,
    order: PaymentOrder,
    allow_checkout: bool,
) -> Result<PaymentOrder, AdminError> {
    if order.provider == PaymentProvider::Epay.key() {
        let epay = st
            .epay()
            .ok_or_else(|| AdminError::NotFound("Epay is disabled".into()))?;
        if order.checkout_url.is_none()
            && order.status == "pending"
            && order.expires_at > unix_secs()
            && allow_checkout
        {
            let user = st
                .accounts()
                .user(order.account_id)
                .await
                .map_err(store_error)?;
            if !user.enabled {
                return Err(AdminError::Forbidden("this account is disabled".into()));
            }
            return epay.checkout(st, order).await;
        }
        epay.reconcile(st, order).await
    } else {
        reconcile_order(st, configured(st)?, order, allow_checkout).await
    }
}

async fn reconcile_order(
    st: &AppState,
    stripe: &Stripe,
    mut order: PaymentOrder,
    allow_checkout: bool,
) -> Result<PaymentOrder, AdminError> {
    if order.provider != PaymentProvider::Stripe.key() {
        return Err(AdminError::BadRequest(
            "payment channel does not match the order".into(),
        ));
    }
    let id = order.id.clone();
    let account = order.account_id;
    if order.auto_renew == Some(true)
        && let Some(sub) = st
            .accounts()
            .wallet_subscription(account, &id)
            .await
            .map_err(store_error)?
    {
        subscriptions::reconcile(st, stripe, &id, &sub.stripe_id).await?;
        order = st
            .accounts()
            .payment_order(account, &id)
            .await
            .map_err(store_error)?;
    } else if order.status == "pending" {
        let session = match order.provider_reference.as_deref() {
            Some(session_id) => Some(stripe.session(session_id).await?),
            None if allow_checkout && order.expires_at > unix_secs() => {
                let user = st.accounts().user(account).await.map_err(store_error)?;
                if !user.enabled {
                    return Err(AdminError::Forbidden("this account is disabled".into()));
                }
                Some(stripe.checkout(&order).await?)
            }
            None => None,
        };
        if let Some(session) = session {
            order = apply_session(st, stripe, &session, &id).await?;
        }
    }
    Ok(order)
}

pub(crate) async fn reconcile_pending(st: &AppState) -> anyhow::Result<()> {
    let (stripe, epay, refunds, epay_refunds) = tokio::join!(
        reconcile_pending_orders(st, PaymentProvider::Stripe, st.stripe().is_some()),
        reconcile_pending_orders(st, PaymentProvider::Epay, st.epay().is_some()),
        refunds::reconcile_pending(st),
        epay::refunds::reconcile_pending(st),
    );
    stripe.and(epay).and(refunds).and(epay_refunds)
}

async fn reconcile_pending_orders(
    st: &AppState,
    provider: PaymentProvider,
    enabled: bool,
) -> anyhow::Result<()> {
    if !enabled {
        return Ok(());
    }
    let accounts = st.accounts();
    let orders = accounts.due_payment_orders(provider).await?;
    stream::iter(orders)
        .for_each_concurrent(4, |(id, account)| {
            let accounts = &accounts;
            async move {
                let check = async {
                    if accounts
                        .claim_payment_reconciliation(&id)
                        .await
                        .map_err(store_error)?
                    {
                        let order = accounts
                            .payment_order(account, &id)
                            .await
                            .map_err(store_error)?;
                        if order.status == "pending" {
                            reconcile_provider_order(st, order, false).await?;
                        }
                    }
                    Ok::<(), AdminError>(())
                };
                match tokio::time::timeout(Duration::from_secs(90), check).await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        tracing::warn!(order = id, %error, "payment reconciliation failed")
                    }
                    Err(_) => tracing::warn!(order = id, "payment reconciliation timed out"),
                }
            }
        })
        .await;
    Ok(())
}

async fn apply_session(
    st: &AppState,
    stripe: &Stripe,
    session: &CheckoutSession,
    id: &str,
) -> Result<PaymentOrder, AdminError> {
    let event = session.update(stripe.livemode, id)?;
    let is_subscription = event.is_subscription;
    let order = apply(st, event).await?;
    if is_subscription && let Some(sub) = session.subscription.as_deref() {
        subscriptions::reconcile(st, stripe, id, sub).await?;
        return st
            .accounts()
            .payment_order(order.account_id, id)
            .await
            .map_err(store_error);
    }
    Ok(order)
}

async fn apply(st: &AppState, event: PaymentUpdate<'_>) -> Result<PaymentOrder, AdminError> {
    let accounts = st.accounts();
    let order = async {
        accounts.record_confirmed_payment(&event).await?;
        accounts.apply_payment_update(event).await
    }
    .await
    .map_err(|error| match error {
        StoreError::PaymentOrderMismatch => {
            AdminError::BadRequest("payment does not match the order".into())
        }
        StoreError::NotFound(ref target) if target != "payment order" => {
            AdminError::internal(error)
        }
        StoreError::Invalid(_) => AdminError::internal(error),
        other => store_error(other),
    })?;
    if order.status == "credited" {
        st.reload_billing().await.map_err(AdminError::internal)?;
    }
    Ok(order)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use axum::{
        Router,
        routing::{get, post},
    };
    use fastllm_store::{AccountKind, Role, SecretKey, Store};
    use serde_json::{Value, json};

    const SIGNING_SECRET: &str = "whsec_fixture";

    fn settings() -> crate::Settings {
        crate::Settings::from_lookup(|key| {
            match key {
                "FASTLLM_STRIPE_SECRET_KEY" => Some("sk_test_fixture"),
                "FASTLLM_STRIPE_WEBHOOK_SECRET" => Some(SIGNING_SECRET),
                "FASTLLM_STRIPE_RETURN_URL" => Some("https://gateway.example.test/portal"),
                _ => None,
            }
            .map(str::to_owned)
        })
        .unwrap()
    }

    fn checkout_session(order: &str, amount: i64, paid: bool, metadata_key: &str) -> Value {
        json!({
            "id": format!("cs_test_{}", Uuid::parse_str(order).unwrap().simple()),
            "mode": "payment",
            "status": if paid { "complete" } else { "open" },
            "payment_status": if paid { "paid" } else { "unpaid" },
            "livemode": false,
            "currency": "usd",
            "amount_total": amount,
            "metadata": { (metadata_key): order },
            "client_reference_id": order,
            "url": if paid { None } else { Some("https://checkout.stripe.com/example") }
        })
    }

    fn signed(body: &[u8], time: i64) -> HeaderMap {
        let mut mac = Hmac::<Sha256>::new_from_slice(SIGNING_SECRET.as_bytes()).unwrap();
        mac.update(time.to_string().as_bytes());
        mac.update(b".");
        mac.update(body);
        let signature = hex::encode(mac.finalize().into_bytes());
        HeaderMap::from_iter([(
            header::HeaderName::from_static("stripe-signature"),
            format!("t={time},v1=0000,v1={signature}").parse().unwrap(),
        )])
    }

    #[tokio::test]
    async fn stripe_recurring_invoice_funds_each_cycle_once_and_can_cancel() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let store = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        let password = "subscription fixture password";
        let member = store
            .members()
            .sign_up(
                "subscription-user",
                None,
                &fastllm_core::password::hash(password).unwrap(),
            )
            .await
            .unwrap();
        let account = member.account_id;
        let offer = store
            .accounts()
            .save_top_up_package(
                None,
                &fastllm_store::TopUpPackageInput {
                    name: "Recurring".into(),
                    price_cents: 125,
                    price_cny_cents: None,
                    credit_amount: 2_000_000,
                    enabled: true,
                    valid_days: Some(30),
                    wallet_fallback: Some(false),
                    quota_reset: Some("day".into()),
                    auto_renew: Some(true),
                },
            )
            .await
            .unwrap();
        let request_id = Uuid::now_v7();
        let order = store
            .accounts()
            .open_payment_order(
                account,
                request_id,
                PaymentSelection::Package {
                    id: &offer.id,
                    revision: offer.revision,
                },
            )
            .await
            .unwrap();

        let metadata = json!({ (subscriptions::ORDER_METADATA): &order.id });
        let end = order.created_at + 30 * 86_400;
        let invoice = |id: &str, start, until, paid, reason: &str| {
            json!({
                "id": id, "livemode": false, "currency": "usd", "amount_due": 125,
                "amount_paid": if paid { 125 } else { 0 }, "status": if paid { "paid" } else { "open" },
                "billing_reason": reason,
                "parent": { "subscription_details": { "subscription": "sub_fixture", "metadata": metadata } },
                "lines": { "has_more": false, "data": [{ "amount": 125, "period": { "start": start, "end": until } }] }
            })
        };
        let first = invoice(
            "in_first",
            order.created_at,
            end,
            true,
            "subscription_create",
        );
        let first_open = invoice(
            "in_first",
            order.created_at,
            end,
            false,
            "subscription_create",
        );
        let failed = invoice(
            "in_retry",
            end,
            end + 30 * 86_400,
            false,
            "subscription_cycle",
        );
        let renewed = invoice(
            "in_retry",
            end,
            end + 30 * 86_400,
            true,
            "subscription_cycle",
        );
        let retry_paid = Arc::new(AtomicBool::new(false));
        let pay_retry = retry_paid.clone();
        let first_paid = Arc::new(AtomicBool::new(false));
        let pay_first = first_paid.clone();
        let cancel_sent = Arc::new(AtomicBool::new(false));
        let record_cancel = cancel_sent.clone();
        let latest_paid = retry_paid.clone();
        let response = move |cancelled| {
            json!({
                "id": "sub_fixture", "livemode": false, "status": "active",
                "cancel_at_period_end": cancelled, "metadata": metadata,
                "latest_invoice": if latest_paid.load(Ordering::SeqCst) { "in_retry" } else { "in_first" },
            })
        };
        let subscription_get = response.clone();
        let mut checkout = checkout_session(&order.id, 125, false, subscriptions::SESSION_METADATA);
        checkout["mode"] = json!("subscription");
        let upstream = Router::new()
            .route(
                "/v1/checkout/sessions",
                post(move |body: Bytes| async move {
                    let form = Url::parse(&format!(
                        "https://example.test/?{}",
                        String::from_utf8_lossy(&body)
                    ))
                    .unwrap();
                    let fields: std::collections::HashMap<_, _> =
                        form.query_pairs().into_owned().collect();
                    assert_eq!(fields["mode"], "subscription");
                    assert_eq!(
                        fields["line_items[0][price_data][recurring][interval]"],
                        "day"
                    );
                    assert_eq!(
                        fields["line_items[0][price_data][recurring][interval_count]"],
                        "30"
                    );
                    assert_eq!(
                        fields["subscription_data[metadata][fastllm_subscription_order]"],
                        fields["client_reference_id"]
                    );
                    Json(checkout)
                }),
            )
            .route(
                "/v1/invoices/{id}",
                get(
                    move |Path(id): Path<String>, headers: HeaderMap| async move {
                        assert_eq!(headers["stripe-version"], "2025-06-30.basil");
                        assert_eq!(headers["authorization"], "Bearer sk_test_fixture");
                        Json(match id.as_str() {
                            "in_first" if pay_first.load(Ordering::SeqCst) => first,
                            "in_first" => first_open,
                            "in_retry" if pay_retry.load(Ordering::SeqCst) => renewed,
                            "in_retry" => failed,
                            _ => panic!("unexpected invoice {id}"),
                        })
                    },
                ),
            )
            .route(
                "/v1/subscriptions/sub_fixture",
                get(move || async move { Json(subscription_get(false)) }).post(
                    move |body: Bytes| async move {
                        assert_eq!(body, "cancel_at_period_end=true");
                        record_cancel.store(true, Ordering::SeqCst);
                        Json(response(true))
                    },
                ),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let mut settings = settings();
        settings.stripe.as_mut().unwrap().api_base =
            Url::parse(&format!("http://{endpoint}/v1/")).unwrap();
        let state = Arc::new(AppState::new(store, settings).await.unwrap());
        let stripe = state.stripe().unwrap();
        let gateway = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", gateway.local_addr().unwrap());
        let app = crate::routes::router(state.clone());
        tokio::spawn(async move { axum::serve(gateway, app).await.unwrap() });
        let client = reqwest::Client::new();
        let login = client
            .post(format!("{base}/api/admin/session"))
            .json(&json!({"username": "subscription-user", "password": password}))
            .send()
            .await
            .unwrap();
        assert_eq!(login.status(), StatusCode::NO_CONTENT);
        let cookie = login
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|cookie| cookie.to_str().ok())
            .find(|cookie| cookie.starts_with(crate::admin::session::ACCESS_COOKIE))
            .and_then(|cookie| cookie.split(';').next())
            .unwrap();
        let wallet = |path: &str| {
            client
                .post(format!("{base}/api/admin/portal/wallet/orders{path}"))
                .header(header::COOKIE, cookie)
                .header("x-fastllm-account", account)
        };
        let pending: Value = wallet("")
            .json(&json!({
                "request_id": request_id.to_string(),
                "package": {"id": offer.id, "revision": offer.revision},
            }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(pending["status"], "pending");
        assert_eq!(pending["id"], order.id);
        assert!(pending["checkout_url"].is_string());
        let event = |kind: &str, object: Value| {
            Bytes::from(
                json!({ "type": kind, "livemode": false, "data": { "object": object } })
                    .to_string(),
            )
        };
        let post_event = |body: Bytes, headers: HeaderMap| {
            client
                .post(format!("{base}/api/payments/stripe/webhook"))
                .headers(headers)
                .body(body)
                .send()
        };
        let notify = |body: Bytes| post_event(body.clone(), signed(&body, unix_secs()));
        let mut completed = checkout_session(&order.id, 125, true, subscriptions::SESSION_METADATA);
        completed["mode"] = json!("subscription");
        completed["subscription"] = json!("sub_fixture");
        completed["payment_status"] = json!("unpaid");
        let completed = event("checkout.session.completed", completed);
        assert_eq!(
            post_event(completed.clone(), HeaderMap::new())
                .await
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            notify(completed).await.unwrap().status(),
            StatusCode::NO_CONTENT
        );
        let processing = state
            .accounts()
            .payment_order(account, &order.id)
            .await
            .unwrap();
        assert_eq!(processing.status, "pending");
        assert!(processing.checkout_url.is_none());
        let session = stripe.checkout(&order).await.unwrap();
        let replayed = apply_session(&state, stripe, &session, &order.id)
            .await
            .unwrap();
        assert!(replayed.checkout_url.is_none());
        assert!(
            state
                .accounts()
                .usage_passes(account)
                .await
                .unwrap()
                .is_empty()
        );

        let invoice_event = |kind, id| event(kind, json!({"id": id}));
        first_paid.store(true, Ordering::SeqCst);
        let paid = invoice_event("invoice.paid", "in_first");
        let (first, replay) = tokio::join!(notify(paid.clone()), notify(paid));
        assert_eq!(first.unwrap().status(), StatusCode::NO_CONTENT);
        assert_eq!(replay.unwrap().status(), StatusCode::NO_CONTENT);
        assert_eq!(
            state.accounts().usage_passes(account).await.unwrap().len(),
            1
        );

        assert_eq!(
            notify(invoice_event("invoice.payment_failed", "in_retry"))
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
        let read_subscription = || async {
            state
                .accounts()
                .wallet_subscription(account, &order.id)
                .await
                .unwrap()
                .unwrap()
        };
        let sub = read_subscription().await;
        assert_eq!(sub.paid_through, end);
        assert_eq!(sub.failed_since, Some(end));
        assert_eq!(
            state.accounts().usage_passes(account).await.unwrap().len(),
            1
        );
        assert!(state.accounts().delete_user(account).await.is_err());

        retry_paid.store(true, Ordering::SeqCst);
        let refreshed: Value = wallet(&format!("/{}/refresh", order.id))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(refreshed["status"], "credited");
        assert_eq!(
            notify(invoice_event("invoice.paid", "in_retry"))
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
        let usage = state.accounts().usage_passes(account).await.unwrap();
        assert_eq!(usage.len(), 2);
        assert_eq!(usage[0].starts_at, end);
        assert_eq!(usage[0].quota_reset.as_deref(), Some("day"));
        assert_eq!(read_subscription().await.failed_since, None);
        assert!(
            state
                .accounts()
                .balance_entries(account)
                .await
                .unwrap()
                .is_empty()
        );
        wallet(&format!("/{}/cancel", order.id))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        assert!(cancel_sent.load(Ordering::SeqCst));
        let canceled = read_subscription().await;
        assert!(canceled.cancel_at_period_end);
        assert_eq!(canceled.paid_through, end + 30 * 86_400);
    }

    #[tokio::test]
    async fn stripe_wallet_refund_reverses_a_late_failure_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let store = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        let account = store
            .accounts()
            .create_account("refund-customer", Role::User, AccountKind::Personal)
            .await
            .unwrap();
        let order = store
            .accounts()
            .open_payment_order(account, Uuid::now_v7(), PaymentSelection::Custom(125))
            .await
            .unwrap();
        let mut checkout_response = checkout_session(&order.id, 125, true, ORDER_METADATA);
        checkout_response["payment_intent"] = json!("pi_refund_fixture");
        let checkout: CheckoutSession = serde_json::from_value(checkout_response.clone()).unwrap();
        store
            .accounts()
            .apply_payment_update(checkout.update(false, &order.id).unwrap())
            .await
            .unwrap();
        let refund = json!({
            "id": "re_fixture", "payment_intent": "pi_refund_fixture", "amount": 125,
            "currency": "usd", "status": "succeeded", "metadata": {"fastllm_refund_order": order.id},
        });
        let refunded = refund.clone();
        let mut failed = refund.clone();
        failed["status"] = json!("failed");
        let posts = Arc::new(AtomicUsize::new(0));
        let count = posts.clone();
        let expected_key = format!("fastllm-wallet-refund-{}", order.id);
        let upstream = Router::new()
            .route(
                "/v1/checkout/sessions/{id}",
                get(move || async move { Json(checkout_response) }),
            )
            .route(
                "/v1/refunds",
                get(|| async { Json(json!({"data": []})) }).post(
                    move |headers: HeaderMap, body: Bytes| async move {
                        assert_eq!(headers["idempotency-key"], expected_key);
                        let form = Url::parse(&format!(
                            "https://fixture.test/?{}",
                            String::from_utf8_lossy(&body)
                        ))
                        .unwrap();
                        let fields: std::collections::HashMap<_, _> =
                            form.query_pairs().into_owned().collect();
                        assert_eq!(fields["payment_intent"], "pi_refund_fixture");
                        assert_eq!(fields["amount"], "125");
                        assert_eq!(
                            fields["metadata[fastllm_refund_order]"],
                            refunded["metadata"]["fastllm_refund_order"]
                                .as_str()
                                .unwrap()
                        );
                        count.fetch_add(1, Ordering::SeqCst);
                        Json(refunded)
                    },
                ),
            )
            .route(
                "/v1/refunds/re_fixture",
                get(move || async move { Json(failed) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
        let mut settings = settings();
        let stripe = settings.stripe.as_mut().unwrap();
        stripe.api_base = Url::parse(&format!("http://{endpoint}/v1/")).unwrap();
        stripe.refunds_enabled = true;
        let state = Arc::new(AppState::new(store, settings).await.unwrap());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = crate::routes::router(state.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::new();
        let setup = client
            .post(format!("{base}/api/admin/setup"))
            .json(&json!({"username": "refund-admin", "password": "refund admin password"}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let cookie = setup
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find(|value| value.starts_with(crate::admin::session::ACCESS_COOKIE))
            .and_then(|value| value.split(';').next())
            .unwrap();

        for _ in 0..2 {
            let response: Value = client
                .post(format!(
                    "{base}/api/admin/users/{account}/payment-orders/{}/refund",
                    order.id
                ))
                .header(header::COOKIE, cookie)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(response["refund_status"], "succeeded");
        }
        assert_eq!(posts.load(Ordering::SeqCst), 1);
        assert_eq!(state.accounts().user(account).await.unwrap().balance, 0);

        let body = Bytes::from(
            json!({
                "type": "refund.failed", "livemode": false, "data": {"object": refund}
            })
            .to_string(),
        );
        for _ in 0..2 {
            let response = client
                .post(format!("{base}/api/payments/stripe/webhook"))
                .headers(signed(&body, unix_secs()))
                .body(body.clone())
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NO_CONTENT);
        }
        assert_eq!(
            state.accounts().user(account).await.unwrap().balance,
            1_250_000
        );
        assert_eq!(
            state
                .accounts()
                .balance_entries(account)
                .await
                .unwrap()
                .len(),
            3
        );
    }

    #[tokio::test]
    async fn stripe_webhook_and_order_lookup_credit_only_verified_payments() {
        let upstream = Router::new()
            .route(
                "/v1/checkout/sessions",
                post(|headers: HeaderMap, body: Bytes| async move {
                    let form = Url::parse(&format!(
                        "https://example.test/?{}",
                        String::from_utf8_lossy(&body)
                    ))
                    .unwrap();
                    let fields: std::collections::HashMap<_, _> =
                        form.query_pairs().into_owned().collect();
                    let order = &fields["client_reference_id"];
                    assert_eq!(headers["authorization"], "Bearer sk_test_fixture");
                    assert_eq!(
                        headers["idempotency-key"],
                        format!("fastllm-wallet-{order}")
                    );
                    let package = fields.contains_key("metadata[fastllm_wallet_pass_order]");
                    let (metadata_field, marker) = if package {
                        ("metadata[fastllm_wallet_pass_order]", PASS_ORDER_METADATA)
                    } else {
                        ("metadata[fastllm_wallet_order]", ORDER_METADATA)
                    };
                    assert_eq!(fields[metadata_field], *order);
                    assert_eq!(
                        fields["line_items[0][price_data][product_data][name]"],
                        if package {
                            "Starter"
                        } else {
                            "FastLLM account credit"
                        }
                    );
                    assert_eq!(fields["line_items[0][price_data][unit_amount]"], "125");
                    assert_eq!(fields["line_items[0][price_data][currency]"], "usd");
                    assert_eq!(fields["adaptive_pricing[enabled]"], "false");
                    Json(checkout_session(order, 125, false, marker))
                }),
            )
            .route(
                "/v1/checkout/sessions/{id}",
                get(|Path(id): Path<String>, headers: HeaderMap| async move {
                    assert_eq!(headers["authorization"], "Bearer sk_test_fixture");
                    let order = Uuid::parse_str(id.strip_prefix("cs_test_").unwrap()).unwrap();
                    Json(checkout_session(
                        &order.to_string(),
                        125,
                        true,
                        PASS_ORDER_METADATA,
                    ))
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, upstream).await.unwrap();
        });

        let mut settings = settings();
        settings.stripe.as_mut().unwrap().api_base =
            Url::parse(&format!("http://{endpoint}/v1/")).unwrap();
        let store = Store::in_memory(SecretKey::generate().unwrap().0)
            .await
            .unwrap();
        let account = store
            .accounts()
            .create_account("checkout-user", Role::User, AccountKind::Personal)
            .await
            .unwrap();
        let state = Arc::new(AppState::new(store, settings).await.unwrap());
        let stripe = state.stripe().unwrap();
        let order = state
            .accounts()
            .open_payment_order(account, Uuid::now_v7(), PaymentSelection::Custom(125))
            .await
            .unwrap();
        let session = stripe.checkout(&order).await.unwrap();
        let order = apply(&state, session.update(false, &order.id).unwrap())
            .await
            .unwrap();
        assert_eq!(order.status, "pending");
        assert!(order.checkout_url.is_some());

        let event = |amount| {
            Bytes::from(
                json!({
                    "type": "checkout.session.completed",
                    "livemode": false,
                    "data": { "object": checkout_session(&order.id, amount, true, ORDER_METADATA) }
                })
                .to_string(),
            )
        };
        let body = event(125);
        let state_arg = || State(state.clone());
        assert!(
            webhook(state_arg(), HeaderMap::new(), body.clone())
                .await
                .is_err()
        );
        assert!(
            webhook(state_arg(), signed(&body, unix_secs() - 301), body.clone())
                .await
                .is_err()
        );
        let wrong = event(126);
        assert!(
            webhook(state_arg(), signed(&wrong, unix_secs()), wrong)
                .await
                .is_err()
        );
        assert!(
            state
                .accounts()
                .balance_entries(account)
                .await
                .unwrap()
                .is_empty()
        );
        let valid = signed(&body, unix_secs());
        let (one, two) = tokio::join!(
            webhook(state_arg(), valid.clone(), body.clone()),
            webhook(state_arg(), valid, body),
        );
        assert_eq!(one.unwrap(), StatusCode::NO_CONTENT);
        assert_eq!(two.unwrap(), StatusCode::NO_CONTENT);
        let entries = state.accounts().balance_entries(account).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].balance_after, 1_250_000);

        let offer = state
            .accounts()
            .save_top_up_package(
                None,
                &fastllm_store::TopUpPackageInput {
                    name: "Starter".into(),
                    price_cents: 125,
                    price_cny_cents: None,
                    credit_amount: 2_000_000,
                    enabled: true,
                    valid_days: Some(30),
                    wallet_fallback: Some(false),
                    quota_reset: None,
                    auto_renew: None,
                },
            )
            .await
            .unwrap();
        let order = state
            .accounts()
            .open_payment_order(
                account,
                Uuid::now_v7(),
                PaymentSelection::Package {
                    id: &offer.id,
                    revision: offer.revision,
                },
            )
            .await
            .unwrap();
        let session = stripe.checkout(&order).await.unwrap();
        apply(&state, session.update(false, &order.id).unwrap())
            .await
            .unwrap();
        let (a, b) = tokio::join!(reconcile_pending(&state), reconcile_pending(&state));
        a.unwrap();
        b.unwrap();
        assert_eq!(
            state
                .accounts()
                .payment_order(account, &order.id)
                .await
                .unwrap()
                .status,
            "credited"
        );
        let (_, Json(recovered)) = reconcile(&state, account, &order.id, false).await.unwrap();
        assert_eq!(recovered.status, "credited");
        assert!(recovered.checkout_url.is_none());
        let entries = state.accounts().balance_entries(account).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].balance_after, 1_250_000);
        let passes = state.accounts().usage_passes(account).await.unwrap();
        assert_eq!(passes.len(), 1);
        assert_eq!(passes[0].remaining, 2_000_000);
        assert!(!passes[0].wallet_fallback);
        let notification = Bytes::from(
            json!({
                "type": "checkout.session.completed",
                "livemode": false,
                "data": {"object": checkout_session(&order.id, 125, true, PASS_ORDER_METADATA)},
            })
            .to_string(),
        );
        assert_eq!(
            webhook(
                state_arg(),
                signed(&notification, unix_secs()),
                notification
            )
            .await
            .unwrap(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            state.accounts().usage_passes(account).await.unwrap().len(),
            1
        );
    }
}
