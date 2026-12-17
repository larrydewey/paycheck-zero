//! Server side of the Paycheck Budget app (`budget-app/index.html`, also
//! packaged as the Android app in `android/`).
//!
//! The app keeps its whole budget as one JSON object. This module gives it
//! three things it cannot do on its own:
//!
//! - **Sync between devices.** `GET`/`PUT /api/v1/budget/state` store that
//!   object with a version; a stale `PUT` answers `409` with the newer copy.
//! - **Plaid.** Link tokens, the public-token exchange, `/transactions/sync`
//!   pages and `/item/remove` run here, so the Plaid secret and the access
//!   tokens (stored encrypted) never reach a phone or a browser. The sync
//!   cursor belongs to the client: it is saved in the budget JSON only after
//!   the transactions were merged, so a failed merge is simply pulled again.
//! - **The page itself** at `/budget`, for using the same budget on a
//!   computer (cookie sign-in, same API).
//!
//! The Android app signs in with the REST API (`/api/v1/auth/login`) and
//! sends `Authorization: Bearer`. The page at `/budget` uses the session
//! cookies instead and must send `X-PZ-Budget: 1` (a cross-site form cannot
//! set that header).

use crate::auth::{self, AuthUser};
use crate::bank::{open, seal, Plaid, ProviderError};
use crate::error::{AppError, AppResult};
use crate::Shared;
use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE, SET_COOKIE};
use axum::http::{HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use paycheckzero_core::Id;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Name of the budget document (one per user).
const DOC: &str = "state";
/// Largest budget JSON accepted (years of transactions fit comfortably).
const MAX_STATE_BYTES: usize = 25 * 1024 * 1024;
/// The app page, shared with the Android build.
const PAGE: &str = include_str!("../../budget-app/index.html");

pub fn routes(state: Shared) -> Router<Shared> {
    let api = Router::new()
        .route("/api/v1/budget/state", get(get_state).put(put_state).layer(DefaultBodyLimit::max(MAX_STATE_BYTES)))
        .route("/api/v1/budget/plaid", get(plaid_status))
        .route("/api/v1/budget/plaid/link-token", post(link_token))
        .route("/api/v1/budget/plaid/exchange", post(exchange))
        .route("/api/v1/budget/plaid/items/{id}", delete(remove_item))
        .route("/api/v1/budget/plaid/items/{id}/accounts", get(item_accounts))
        .route("/api/v1/budget/plaid/items/{id}/sync", post(sync_item))
        .route_layer(middleware::from_fn_with_state(state.clone(), bearer_or_session));
    let page = Router::new().route("/budget", get(page)).route_layer(middleware::from_fn_with_state(state, auth::require_session));
    api.merge(page)
}

/// Bearer tokens pass through to the [`AuthUser`] extractor. Without one,
/// the session cookies are used, but only with the `X-PZ-Budget` header.
async fn bearer_or_session(State(st): State<Shared>, mut req: Request, next: Next) -> Response {
    if req.headers().contains_key(AUTHORIZATION) {
        return next.run(req).await;
    }
    if !req.headers().contains_key("x-pz-budget") {
        return AppError::Unauthorized.into_response();
    }
    let Some((login, cookies)) = auth::session_user(&st, req.headers()).await else {
        return AppError::Unauthorized.into_response();
    };
    let Some(user) = AuthUser::resolve(&st, login).await else {
        return AppError::Unauthorized.into_response();
    };
    req.extensions_mut().insert(user);
    let mut resp = next.run(req).await;
    for c in cookies {
        resp.headers_mut().append(SET_COOKIE, c);
    }
    resp
}

async fn page() -> Response {
    static HTML: std::sync::LazyLock<String> =
        std::sync::LazyLock::new(|| PAGE.replacen("<head>", "<head>\n<meta name=\"pb-server\" content=\"same-origin\">", 1));
    let mut r = HTML.as_str().into_response();
    r.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    r.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    r
}

// ---------------------------------------------------------------- state

async fn get_state(State(st): State<Shared>, user: AuthUser) -> AppResult<Json<Value>> {
    Ok(Json(match st.store.budget_doc(user.id(), DOC).await? {
        Some(doc) => json!({ "version": doc.version, "updated_at": doc.updated_at, "state": parse_doc(&doc.data)? }),
        None => json!({ "version": 0, "updated_at": null, "state": null }),
    }))
}

fn parse_doc(data: &str) -> AppResult<Value> {
    serde_json::from_str(data).map_err(|e| AppError::Internal(format!("stored budget is not JSON: {e}")))
}

#[derive(Deserialize)]
struct PutState {
    /// The version this copy was based on (0 for the first save).
    base_version: i64,
    state: Value,
}

async fn put_state(State(st): State<Shared>, user: AuthUser, Json(r): Json<PutState>) -> AppResult<Response> {
    if !r.state.is_object() {
        return Err(AppError::bad("state must be a JSON object"));
    }
    let data = serde_json::to_string(&r.state).map_err(|e| AppError::Internal(e.to_string()))?;
    match st.store.save_budget_doc(user.id(), DOC, r.base_version.max(0), &data).await {
        Ok(version) => Ok(Json(json!({ "version": version })).into_response()),
        Err(paycheckzero_storage::StorageError::Conflict) => {
            // Someone else saved first: hand back their copy to merge with.
            let current = st.store.budget_doc(user.id(), DOC).await?;
            let body = match current {
                Some(doc) => json!({ "error": { "code": "STALE_WRITE", "message": "A newer copy was saved on another device." },
                                     "version": doc.version, "updated_at": doc.updated_at, "state": parse_doc(&doc.data)? }),
                None => json!({ "error": { "code": "STALE_WRITE", "message": "There is no saved copy yet." }, "version": 0, "state": null }),
            };
            Ok((StatusCode::CONFLICT, Json(body)).into_response())
        }
        Err(e) => Err(e.into()),
    }
}

// ---------------------------------------------------------------- Plaid

fn provider(e: ProviderError) -> AppError {
    match e {
        ProviderError::Reconnect(code) => AppError::bad(format!("RECONNECT: the bank needs you to sign in again ({code})")),
        ProviderError::Other(msg) => AppError::bad(msg),
    }
}

#[derive(Serialize)]
struct ItemOut {
    id: String,
    institution: String,
    created_at: String,
}

async fn plaid_status(State(st): State<Shared>, user: AuthUser) -> AppResult<Json<Value>> {
    let cfg = st.plaid_cfg();
    let items: Vec<ItemOut> = st
        .store
        .budget_plaid_items(user.id())
        .await?
        .into_iter()
        .map(|i| ItemOut { id: i.id.as_str().to_string(), institution: i.institution, created_at: i.created_at })
        .collect();
    Ok(Json(json!({
        "configured": cfg.is_some(),
        "environment": cfg.as_ref().map(|c| c.environment.clone()),
        "link_js": cfg.as_ref().map(|c| c.link_js.clone()),
        "items": items,
    })))
}

async fn access_token(st: &Shared, user: &AuthUser, id: &str) -> AppResult<(paycheckzero_storage::BudgetPlaidItem, String)> {
    let item = st.store.budget_plaid_items(user.id()).await?.into_iter().find(|i| i.id.as_str() == id).ok_or(AppError::NotFound)?;
    let token = open(&st.cfg.data_key, &item.access_token)
        .ok_or_else(|| AppError::bad("RECONNECT: the saved connection can't be read on this server (data key changed); connect the bank again"))?;
    Ok((item, token))
}

#[derive(Deserialize, Default)]
struct LinkTokenReq {
    /// Android: the app's package name, which Plaid needs for OAuth banks.
    #[serde(default)]
    android_package_name: Option<String>,
    /// Update mode: reconnect this existing connection.
    #[serde(default)]
    item: Option<String>,
}

async fn link_token(State(st): State<Shared>, user: AuthUser, body: Option<Json<LinkTokenReq>>) -> AppResult<Json<Value>> {
    let r = body.map(|Json(b)| b).unwrap_or_default();
    let plaid = st.plaid()?;
    let cfg = st.plaid_cfg().ok_or_else(|| AppError::bad("Plaid isn't set up on this server yet"))?;
    let mut req = json!({
        "client_name": "Paycheck Budget",
        "user": { "client_user_id": user.id().as_str() },
        "country_codes": cfg.countries,
        "language": "en",
    });
    if let Some(pkg) = r.android_package_name.filter(|p| valid_package(p)) {
        req["android_package_name"] = pkg.into();
    }
    match r.item {
        Some(id) => req["access_token"] = access_token(&st, &user, &id).await?.1.into(),
        None => {
            req["products"] = json!(["transactions"]);
            // Plaid sends 90 days unless asked for more; 730 is its maximum.
            req["transactions"] = json!({ "days_requested": 730 });
        }
    }
    let v: Value = plaid.post("/link/token/create", req).await.map_err(provider)?;
    let token = v["link_token"].as_str().ok_or_else(|| AppError::bad("Plaid sent no link token"))?;
    Ok(Json(json!({ "link_token": token })))
}

/// `com.example.app`: letters, digits and underscores in dot-separated parts.
fn valid_package(p: &str) -> bool {
    p.len() <= 200 && p.contains('.') && p.split('.').all(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

#[derive(Deserialize)]
struct ExchangeReq {
    public_token: String,
    #[serde(default)]
    institution: Option<String>,
}

async fn exchange(State(st): State<Shared>, user: AuthUser, Json(r): Json<ExchangeReq>) -> AppResult<Json<Value>> {
    let plaid = st.plaid()?;
    let (access, item_id) = plaid.exchange(r.public_token.trim()).await.map_err(provider)?;
    let name: String = r.institution.unwrap_or_default().trim().chars().take(200).collect();
    let name = if name.is_empty() { "Bank".to_string() } else { name };
    let item = st.store.add_budget_plaid_item(user.id(), &item_id, &name, &seal(&st.cfg.data_key, &access)).await?;
    let accounts = accounts(&plaid, &access).await?;
    Ok(Json(json!({ "item": { "id": item.id.as_str(), "institution": item.institution, "created_at": item.created_at }, "accounts": accounts })))
}

#[derive(Deserialize, Serialize)]
struct PBalances {
    #[serde(default)]
    current: Option<f64>,
    #[serde(default)]
    available: Option<f64>,
    #[serde(default)]
    iso_currency_code: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct PAccount {
    account_id: String,
    name: String,
    #[serde(default)]
    official_name: Option<String>,
    #[serde(default)]
    mask: Option<String>,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    subtype: Option<String>,
    balances: PBalances,
}

async fn accounts(plaid: &Plaid, access: &str) -> AppResult<Vec<PAccount>> {
    #[derive(Deserialize)]
    struct R {
        accounts: Vec<PAccount>,
    }
    let r: R = plaid.post("/accounts/get", json!({ "access_token": access })).await.map_err(provider)?;
    Ok(r.accounts)
}

async fn item_accounts(State(st): State<Shared>, user: AuthUser, Path(id): Path<String>) -> AppResult<Json<Value>> {
    let plaid = st.plaid()?;
    let (_, access) = access_token(&st, &user, &id).await?;
    Ok(Json(json!({ "accounts": accounts(&plaid, &access).await? })))
}

#[derive(Deserialize, Default)]
struct SyncReq {
    /// Where the last merged sync ended; absent for the first one.
    #[serde(default)]
    cursor: Option<String>,
}

/// One bank transaction, in Plaid's sign: positive is money leaving the account.
#[derive(Deserialize, Serialize)]
struct PTx {
    transaction_id: String,
    account_id: String,
    amount: f64,
    date: String,
    #[serde(default)]
    authorized_date: Option<String>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    merchant_name: Option<String>,
    #[serde(default)]
    pending: bool,
    #[serde(default)]
    pending_transaction_id: Option<String>,
    #[serde(default)]
    personal_finance_category: Option<Value>,
}

#[derive(Deserialize)]
struct PRemoved {
    transaction_id: String,
}

#[derive(Deserialize)]
struct PSync {
    #[serde(default)]
    added: Vec<PTx>,
    #[serde(default)]
    modified: Vec<PTx>,
    #[serde(default)]
    removed: Vec<PRemoved>,
    next_cursor: String,
    #[serde(default)]
    has_more: bool,
}

/// Every page since `cursor`. Plaid asks for a restart from the original
/// cursor when the data changes mid-way; that is retried a few times.
async fn sync_item(State(st): State<Shared>, user: AuthUser, Path(id): Path<String>, body: Option<Json<SyncReq>>) -> AppResult<Json<Value>> {
    let start = body.and_then(|Json(b)| b.cursor).filter(|c| !c.is_empty());
    let plaid = st.plaid()?;
    let (_, access) = access_token(&st, &user, &id).await?;
    let mut attempt = 0;
    'restart: loop {
        attempt += 1;
        let (mut added, mut modified, mut removed) = (Vec::new(), Vec::new(), Vec::new());
        let mut cursor = start.clone();
        for _ in 0..200 {
            let mut req = json!({ "access_token": access, "count": 500, "options": { "include_personal_finance_category": true } });
            if let Some(c) = &cursor {
                req["cursor"] = c.clone().into();
            }
            let page: PSync = match plaid.post("/transactions/sync", req).await {
                Ok(p) => p,
                Err(ProviderError::Other(m)) if attempt < 4 && m.contains("TRANSACTIONS_SYNC_MUTATION_DURING_PAGINATION") => continue 'restart,
                Err(e) => return Err(provider(e)),
            };
            added.extend(page.added);
            modified.extend(page.modified);
            removed.extend(page.removed.into_iter().map(|r| r.transaction_id));
            cursor = Some(page.next_cursor);
            if !page.has_more {
                break;
            }
        }
        let accounts = accounts(&plaid, &access).await?;
        return Ok(Json(json!({ "next_cursor": cursor, "added": added, "modified": modified, "removed": removed, "accounts": accounts })));
    }
}

async fn remove_item(State(st): State<Shared>, user: AuthUser, Path(id): Path<String>) -> AppResult<StatusCode> {
    let item_id = Id::new(id.clone());
    if let Ok((_, access)) = access_token(&st, &user, &id).await {
        // Tell Plaid to stop; forget it here even if Plaid can't be reached.
        if let Ok(plaid) = st.plaid() {
            if let Err(e) = plaid.post::<Value>("/item/remove", json!({ "access_token": access })).await {
                tracing::warn!("Plaid item/remove failed: {e:?}");
            }
        }
    }
    if st.store.delete_budget_plaid_item(user.id(), &item_id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound)
    }
}

#[cfg(test)]
mod tests {
    use super::valid_package;

    #[test]
    fn package_names() {
        assert!(valid_package("io.github.larrydewey.paycheckbudget"));
        assert!(!valid_package("nodots"));
        assert!(!valid_package("bad..name"));
        assert!(!valid_package("bad name.x"));
    }
}
