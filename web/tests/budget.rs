//! The Paycheck Budget app's server API: budget sync between devices and
//! Plaid, run over real HTTP against the test-mode fake Plaid.

use paycheckzero_web::bank::{SavedPlaid, SavedProviders};
use paycheckzero_web::config::Config;
use serde_json::{json, Value};

/// Each test points PZ_PLAID_API (process-wide) at its own server, so they
/// take turns rather than reach each other's server after it stops.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Srv {
    base: String,
    http: reqwest::Client,
}

impl Srv {
    async fn start() -> Srv {
        let state = paycheckzero_web::build_state(Config::for_tests()).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        // The fake Plaid lives on the same server under /__test/plaid.
        std::env::set_var("PZ_PLAID_API", format!("{base}/__test/plaid"));
        state
            .save_providers(SavedProviders {
                plaid: Some(SavedPlaid { client_id: "cid".into(), secret: "sec".into(), environment: "sandbox".into(), countries: vec!["US".into()] }),
            })
            .await
            .unwrap();
        let app = paycheckzero_web::app(state);
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
        Srv { base, http }
    }

    async fn call(&self, method: &str, path: &str, tok: Option<&str>, body: Option<Value>) -> (u16, Value) {
        let mut rb = self.http.request(method.parse().unwrap(), format!("{}{path}", self.base));
        if let Some(t) = tok {
            rb = rb.bearer_auth(t);
        }
        if let Some(b) = body {
            rb = rb.header("content-type", "application/json").body(b.to_string());
        }
        let r = rb.send().await.unwrap();
        let status = r.status().as_u16();
        let text = r.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }
}

async fn register(s: &Srv) -> String {
    let (st, v) = s.call("POST", "/api/v1/auth/register", None, Some(json!({"email": "me@example.com", "password": "secret-pass"}))).await;
    assert_eq!(st, 201, "{v}");
    v["access_token"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn budget_state_syncs_with_versions_and_plaid_round_trip() {
    let _turn = SERIAL.lock().await;
    let s = Srv::start().await;

    // Nothing works signed out, and cookies alone need the extra header.
    assert_eq!(s.call("GET", "/api/v1/budget/state", None, None).await.0, 401);
    let tok = register(&s).await;
    let t = Some(tok.as_str());

    // --- state
    let (st, v) = s.call("GET", "/api/v1/budget/state", t, None).await;
    assert_eq!((st, v["version"].as_i64(), v["state"].is_null()), (200, Some(0), true));
    let phone = json!({"v": 2, "at": 1, "tx": [{"id": "a", "note": "Sam’s Club"}]});
    let (st, v) = s.call("PUT", "/api/v1/budget/state", t, Some(json!({"base_version": 0, "state": phone}))).await;
    assert_eq!((st, v["version"].as_i64()), (200, Some(1)));
    // The computer still thinks there's nothing saved: it gets the phone's copy back.
    let (st, v) = s.call("PUT", "/api/v1/budget/state", t, Some(json!({"base_version": 0, "state": {"v": 2, "at": 0}}))).await;
    assert_eq!((st, v["version"].as_i64()), (409, Some(1)));
    assert_eq!(v["state"], phone);
    assert_eq!(s.call("PUT", "/api/v1/budget/state", t, Some(json!({"base_version": 1, "state": [1, 2]}))).await.0, 400);
    let (_, v) = s.call("GET", "/api/v1/budget/state", t, None).await;
    assert_eq!(v["state"], phone);

    // --- Plaid
    let (st, v) = s.call("GET", "/api/v1/budget/plaid", t, None).await;
    assert_eq!((st, v["configured"].as_bool(), v["items"].as_array().map(Vec::len)), (200, Some(true), Some(0)));
    let (st, v) = s.call("POST", "/api/v1/budget/plaid/link-token", t, Some(json!({"android_package_name": "io.github.larrydewey.paycheckbudget"}))).await;
    assert_eq!((st, v["link_token"].as_str()), (200, Some("link-sandbox-1")), "{v}");
    let (st, v) = s.call("POST", "/api/v1/budget/plaid/exchange", t, Some(json!({"public_token": "public-sandbox-1", "institution": "Ally"}))).await;
    assert_eq!(st, 200, "{v}");
    let item = v["item"]["id"].as_str().unwrap().to_string();
    assert_eq!(v["item"]["institution"], "Ally");
    assert_eq!(v["accounts"].as_array().unwrap().len(), 3);
    assert_eq!(v["accounts"][1]["balances"]["current"], 250.0);
    // The access token never leaves the server.
    assert!(!v.to_string().contains("access-sandbox"));

    let (st, v) = s.call("POST", &format!("/api/v1/budget/plaid/items/{item}/sync"), t, Some(json!({}))).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["next_cursor"], "c1");
    let added = v["added"].as_array().unwrap();
    assert_eq!(added.len(), 9);
    assert!(added.iter().any(|x| x["pending"] == true));
    assert_eq!(v["accounts"].as_array().unwrap().len(), 3);
    let (_, v) = s.call("POST", &format!("/api/v1/budget/plaid/items/{item}/sync"), t, Some(json!({"cursor": "c1"}))).await;
    assert_eq!((v["added"].as_array().unwrap().len(), v["next_cursor"].as_str()), (0, Some("c1")));

    let (st, v) = s.call("GET", "/api/v1/budget/plaid", t, None).await;
    assert_eq!((st, v["items"][0]["institution"].as_str()), (200, Some("Ally")));
    assert_eq!(s.call("GET", &format!("/api/v1/budget/plaid/items/{item}/accounts"), t, None).await.0, 200);

    // Unknown connections are not found; a removed one is gone.
    assert_eq!(s.call("POST", "/api/v1/budget/plaid/items/nope/sync", t, None).await.0, 404);
    assert_eq!(s.call("DELETE", &format!("/api/v1/budget/plaid/items/{item}"), t, None).await.0, 204);
    assert_eq!(s.call("POST", &format!("/api/v1/budget/plaid/items/{item}/sync"), t, None).await.0, 404);
}

#[tokio::test]
async fn page_needs_a_session_and_cookie_calls_need_the_header() {
    let _turn = SERIAL.lock().await;
    let s = Srv::start().await;
    let r = s.http.get(format!("{}/budget", s.base)).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 303, "signed out: off to the login page");
    let tok = register(&s).await;
    // The page uses the browser's sign-in cookie.
    let cookie = format!("pz_at={tok}");
    let r = s.http.get(format!("{}/budget", s.base)).header("cookie", &cookie).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let html = r.text().await.unwrap();
    assert!(html.contains("<meta name=\"pb-server\" content=\"same-origin\">"));
    assert!(html.contains("<title>Paycheck Budget</title>"));
    let r = s.http.get(format!("{}/api/v1/budget/state", s.base)).header("cookie", &cookie).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 401, "cookies without X-PZ-Budget are refused");
    let r = s.http.get(format!("{}/api/v1/budget/state", s.base)).header("cookie", &cookie).header("x-pz-budget", "1").send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
}

#[tokio::test]
async fn the_front_door_is_paycheck_budget_and_classic_screens_remain() {
    let _turn = SERIAL.lock().await;
    let s = Srv::start().await;
    let tok = register(&s).await;
    let cookie = format!("pz_at={tok}");
    let loc = |r: &reqwest::Response| r.headers().get("location").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let r = s.http.get(format!("{}/", s.base)).header("cookie", &cookie).send().await.unwrap();
    assert_eq!((r.status().as_u16(), loc(&r).as_str()), (303, "/budget"));
    let r = s.http.get(format!("{}/classic", s.base)).header("cookie", &cookie).send().await.unwrap();
    assert!(r.status().is_redirection() && loc(&r).starts_with("/months"), "classic home still opens the old screens: {}", loc(&r));
    // Signing in goes to the app, or to a path on this server it was asked for, never elsewhere.
    for (next, want) in [("", "/budget?signed_in=1"), ("/classic", "/classic?signed_in=1"), ("//evil.example", "/budget?signed_in=1"), ("https://evil.example/", "/budget?signed_in=1")] {
        let r = s
            .http
            .post(format!("{}/ui/login", s.base))
            .header("origin", &s.base)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(format!("email=me%40example.com&password=secret-pass&next={}", next.replace(':', "%3A").replace('/', "%2F")))
            .send()
            .await
            .unwrap();
        assert_eq!(loc(&r), want, "next={next:?}");
    }
}
