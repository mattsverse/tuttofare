//! Connecting boat.dev by signing in (OAuth) rather than with an API key, against the OAuth server
//! of `tests/common/fake_boat.rs`.
#![cfg(unix)]
#![allow(
    clippy::tests_outside_test_module,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::missing_assert_message,
    reason = "integration tests: clippy.toml's in-test exemptions only reach `#[cfg(test)]` code"
)]

mod common;

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use common::fake_boat::{FakeBoat, KEY};
use common::{TestApp, test_app, test_app_with_boat_sign_in};
use serde_json::{Value, json};
use tower::ServiceExt as _;

const ALL_SCOPES: &str = "account.read sandbox.read sandbox.create sandbox.resume sandbox.stop \
     sandbox.delete-own exec desktop snapshot.read";

async fn boat_info(app: &TestApp) -> Value {
    let (status, providers) = app.call("GET", &app.s("/computer-providers"), None).await;
    assert_eq!(status, StatusCode::OK, "{providers}");
    providers
        .as_array()
        .unwrap()
        .iter()
        .find(|provider| provider["kind"] == "boat")
        .cloned()
        .unwrap()
}

/// Starts a sign-in; returns the authorization URL and its query.
async fn start(app: &TestApp) -> (String, HashMap<String, String>) {
    let (status, started) = app
        .call("POST", &app.s("/computer-providers/boat/sign-in"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{started}");
    let url = started["authorization_url"].as_str().unwrap().to_owned();
    let query = reqwest::Url::parse(&url)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect();
    (url, query)
}

/// Follows boat's redirect back to Tuttofare; returns where Tuttofare sends the browser next.
async fn callback(app: &TestApp, query: &[(&str, &str)]) -> String {
    let mut url = reqwest::Url::parse("http://x/api/v1/computer-providers/oauth/callback").unwrap();
    url.query_pairs_mut().extend_pairs(query);
    let request = Request::builder()
        .uri(format!("{}?{}", url.path(), url.query().unwrap()))
        .header(header::COOKIE, &app.cookie)
        .body(Body::empty())
        .unwrap();
    let response = app.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    response.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .to_owned()
}

/// Signs the space in with every scope.
async fn sign_in(app: &TestApp) {
    let (url, query) = start(app).await;
    let code = app.boat.consent(&url, ALL_SCOPES);
    let location = callback(
        app,
        &[
            ("state", &query["state"]),
            ("code", &code),
            ("iss", &app.boat.issuer),
        ],
    )
    .await;
    assert_eq!(
        location,
        format!("/s/{}/settings/computers?connected=boat", app.space)
    );
}

fn error_of(location: &str) -> String {
    let url = reqwest::Url::parse(&format!("http://x{location}")).unwrap();
    url.query_pairs()
        .find(|(name, _)| name == "error")
        .map_or_else(String::new, |(_, value)| value.into_owned())
}

#[tokio::test]
async fn without_an_oauth_app_boat_takes_only_keys() {
    let app = test_app().await;
    let boat = boat_info(&app).await;
    assert_eq!(boat["sign_in"], false);
    let (status, problem) = app
        .call("POST", &app.s("/computer-providers/boat/sign-in"), None)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(problem["code"], "no_sign_in");
}

#[tokio::test]
async fn signing_in_connects_the_space() {
    let app = test_app_with_boat_sign_in().await;
    let boat = boat_info(&app).await;
    assert_eq!(boat["sign_in"], true);
    assert_eq!(boat["connection"], "missing");

    // Docker has no account to sign in to.
    let (status, _) = app
        .call("POST", &app.s("/computer-providers/docker/sign-in"), None)
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // A key first: signing in replaces it.
    let (status, _) = app
        .call(
            "PUT",
            &app.s("/computer-providers/boat/key"),
            Some(json!({"key": KEY})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(boat_info(&app).await["connection"], "api_key");

    let (_, query) = start(&app).await;
    assert_eq!(
        query["redirect_uri"],
        "http://127.0.0.1:8888/api/v1/computer-providers/oauth/callback"
    );
    assert_eq!(query["scope"], ALL_SCOPES);
    sign_in(&app).await;
    let boat = boat_info(&app).await;
    assert_eq!(boat["connection"], "signed_in", "{boat}");
    assert_eq!(boat["available"], true, "{boat}");
    assert_eq!(boat["detail"], "person@boat.test");
    let (_, secrets) = app.call("GET", &app.s("/secrets"), None).await;
    assert_eq!(
        secrets["secrets"],
        json!([]),
        "the sign-in is not an ordinary secret"
    );

    // Computers on the space's boat account work with the sign-in.
    let agent = app.create_agent().await;
    let (status, computer) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{agent}/computer"),
            Some(json!({"provider": "boat"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{computer}");
    let (status, computer) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{agent}/computer/wake"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{computer}");
    assert_eq!(computer["state"], "awake");

    // A key replaces the sign-in, which boat is told to end.
    let (status, _) = app
        .call(
            "PUT",
            &app.s("/computer-providers/boat/key"),
            Some(json!({"key": KEY})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(boat_info(&app).await["connection"], "api_key");
    assert_eq!(app.boat.oauth_log().last().unwrap(), "revoke");

    // Disconnecting forgets whichever is connected.
    sign_in(&app).await;
    let (status, providers) = app
        .call(
            "DELETE",
            &app.s("/computer-providers/boat/connection"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{providers}");
    assert_eq!(boat_info(&app).await["connection"], "missing");
    assert_eq!(app.boat.oauth_log().last().unwrap(), "revoke");
}

#[tokio::test]
async fn refuses_sign_ins_that_do_not_belong() {
    let app = test_app_with_boat_sign_in().await;
    let error = |location: &str| {
        assert!(
            location.starts_with("/settings/computers?")
                || location.contains("/settings/computers?"),
            "{location}"
        );
        error_of(location)
    };

    // A state Tuttofare never sent.
    let location = callback(&app, &[("state", "forged"), ("code", "x")]).await;
    assert!(error(&location).contains("expired"), "{location}");

    // An answer from another server.
    let (url, query) = start(&app).await;
    let code = app.boat.consent(&url, ALL_SCOPES);
    let location = callback(
        &app,
        &[
            ("state", &query["state"]),
            ("code", &code),
            ("iss", "https://evil.test"),
        ],
    )
    .await;
    assert!(error(&location).contains("another server"), "{location}");
    // A state works once.
    let location = callback(
        &app,
        &[
            ("state", &query["state"]),
            ("code", &code),
            ("iss", &app.boat.issuer),
        ],
    )
    .await;
    assert!(error(&location).contains("expired"), "{location}");

    // The person cancelled.
    let (_, query) = start(&app).await;
    let location = callback(
        &app,
        &[
            ("state", &query["state"]),
            ("error", "access_denied"),
            ("iss", &app.boat.issuer),
        ],
    )
    .await;
    assert!(error(&location).contains("cancelled"), "{location}");

    // The person unticked a scope Tuttofare needs.
    let (url, query) = start(&app).await;
    let code = app.boat.consent(&url, &ALL_SCOPES.replace(" exec", ""));
    let location = callback(
        &app,
        &[
            ("state", &query["state"]),
            ("code", &code),
            ("iss", &app.boat.issuer),
        ],
    )
    .await;
    assert!(error(&location).contains("exec"), "{location}");
    assert_eq!(app.boat.oauth_log().last().unwrap(), "revoke");
    assert_eq!(boat_info(&app).await["connection"], "missing");

    // A member cannot start one.
    let (_, invite) = app
        .call("POST", &app.s("/invites"), Some(json!({"role": "member"})))
        .await;
    let member = app
        .sign_up(invite["url"].as_str().unwrap(), "m@example.com")
        .await;
    let (status, _) = app
        .call_as(
            &member,
            "POST",
            &app.s("/computer-providers/boat/sign-in"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn renews_tokens_one_at_a_time() {
    let app = test_app_with_boat_sign_in().await;
    // Tokens that are always due for renewal: every use renews them.
    app.boat.set_expires_in(0);
    sign_in(&app).await;

    let lists = (0..8).map(|_| boat_info(&app));
    for boat in futures_util::future::join_all(lists).await {
        assert_eq!(boat["available"], true, "{boat}");
    }
    assert_eq!(
        app.boat.reused_refresh_tokens(),
        0,
        "{:?}",
        app.boat.oauth_log()
    );
    // Calls that waited for a renewal use its token rather than renewing again.
    assert!(app.boat.oauth_log().contains(&"refresh_token".to_owned()));

    // Once the person disconnects the app on boat, the space must connect again.
    app.boat.disconnect_app();
    let boat = boat_info(&app).await;
    assert_eq!(boat["available"], false, "{boat}");
    assert!(
        boat["detail"]
            .as_str()
            .unwrap()
            .contains("ended the sign-in"),
        "{boat}"
    );
    assert_eq!(boat_info(&app).await["connection"], "missing");
}

#[tokio::test]
async fn renews_a_refused_token() {
    let app = test_app_with_boat_sign_in().await;
    sign_in(&app).await;
    assert_eq!(boat_info(&app).await["available"], true);
    let renewals = |boat: &FakeBoat| {
        boat.oauth_log()
            .iter()
            .filter(|call| *call == "refresh_token")
            .count()
    };
    assert_eq!(renewals(&app.boat), 0, "fresh tokens are used as they are");

    // boat stops taking the access token before it expires: one renewal, then the call works.
    app.boat.drop_access_token();
    let boat = boat_info(&app).await;
    assert_eq!(boat["available"], true, "{boat}");
    assert_eq!(renewals(&app.boat), 1);
}

#[tokio::test]
async fn a_throttled_renewal_keeps_the_sign_in() {
    let app = test_app_with_boat_sign_in().await;
    app.boat.set_expires_in(0);
    sign_in(&app).await;

    app.boat
        .refuse_next_refresh(StatusCode::TOO_MANY_REQUESTS, Some(1));
    let boat = boat_info(&app).await;
    assert_eq!(boat["available"], false, "{boat}");
    assert_eq!(boat["connection"], "signed_in", "{boat}");
    // Within `Retry-After`, Tuttofare does not ask again.
    let renewals = app.boat.oauth_log().len();
    boat_info(&app).await;
    assert_eq!(app.boat.oauth_log().len(), renewals);

    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    let boat = boat_info(&app).await;
    assert_eq!(boat["available"], true, "{boat}");
    assert_eq!(boat["connection"], "signed_in");
}

#[tokio::test]
async fn a_lost_renewal_answer_is_recovered() {
    let app = test_app_with_boat_sign_in().await;
    app.boat.set_expires_in(0);
    sign_in(&app).await;

    // boat rotates the tokens but answers keep getting lost: resending the same refresh token
    // within boat's minute gets them, rather than reusing it later, which would end the connection.
    app.boat.lose_refreshes(3);
    let boat = boat_info(&app).await;
    assert_eq!(boat["available"], true, "{boat}");
    assert_eq!(app.boat.reused_refresh_tokens(), 0);
    let boat = boat_info(&app).await;
    assert_eq!(boat["available"], true, "{boat}");
    assert_eq!(app.boat.reused_refresh_tokens(), 0);
}

#[tokio::test]
async fn an_old_renewal_cannot_erase_a_new_sign_in() {
    let app = test_app_with_boat_sign_in().await;
    app.boat.set_expires_in(0);
    sign_in(&app).await;

    // A renewal of the first sign-in is on its way to boat when the space signs in again. boat
    // refuses it once the new sign-in replaced the old one; that must not remove the new one.
    app.boat
        .delay_refreshes(std::time::Duration::from_millis(500));
    let renewing = {
        let app_router = app.router.clone();
        let cookie = app.cookie.clone();
        let path = app.s("/computer-providers");
        tokio::spawn(async move {
            let request = Request::builder()
                .uri(path)
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .unwrap();
            app_router.oneshot(request).await.unwrap().status()
        })
    };
    while app.boat.refreshes_arrived() == 0 {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    sign_in(&app).await;
    assert_eq!(renewing.await.unwrap(), StatusCode::OK);

    app.boat.set_expires_in(3600);
    let boat = boat_info(&app).await;
    assert_eq!(boat["connection"], "signed_in", "{boat}");
}

#[tokio::test]
async fn a_cut_off_renewal_answer_is_recovered() {
    let app = test_app_with_boat_sign_in().await;
    app.boat.set_expires_in(0);
    sign_in(&app).await;

    // A 200 whose body is cut off: boat rotated the tokens, so resend at once.
    app.boat.truncate_next_refresh();
    let boat = boat_info(&app).await;
    assert_eq!(boat["available"], true, "{boat}");
    let boat = boat_info(&app).await;
    assert_eq!(boat["available"], true, "{boat}");
    assert_eq!(app.boat.reused_refresh_tokens(), 0);
}

#[tokio::test]
async fn a_key_and_a_sign_in_do_not_erase_each_other() {
    let app = test_app_with_boat_sign_in().await;
    app.boat.set_expires_in(0);
    sign_in(&app).await;

    // While a renewal holds the space's sign-in, a sign-in comes back and a key is pasted. Each
    // replaces the other in turn; neither may leave the space with nothing.
    app.boat
        .delay_refreshes(std::time::Duration::from_millis(500));
    let send = |method: &'static str, uri: String, body: Option<Value>| {
        let router = app.router.clone();
        let cookie = app.cookie.clone();
        tokio::spawn(async move {
            router
                .oneshot(common::json_request(method, &uri, body, &cookie))
                .await
                .unwrap()
                .status()
        })
    };
    let renewing = send("GET", app.s("/computer-providers"), None);
    while app.boat.refreshes_arrived() == 0 {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let (url, query) = start(&app).await;
    let code = app.boat.consent(&url, ALL_SCOPES);
    let mut callback_url =
        reqwest::Url::parse("http://x/api/v1/computer-providers/oauth/callback").unwrap();
    callback_url.query_pairs_mut().extend_pairs([
        ("state", query["state"].as_str()),
        ("code", &code),
        ("iss", &app.boat.issuer),
    ]);
    let signing_in = send(
        "GET",
        format!("{}?{}", callback_url.path(), callback_url.query().unwrap()),
        None,
    );
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let pasting = send(
        "PUT",
        app.s("/computer-providers/boat/key"),
        Some(json!({"key": KEY})),
    );
    assert_eq!(renewing.await.unwrap(), StatusCode::OK);
    assert_eq!(signing_in.await.unwrap(), StatusCode::SEE_OTHER);
    assert_eq!(pasting.await.unwrap(), StatusCode::OK);

    app.boat.set_expires_in(3600);
    let boat = boat_info(&app).await;
    assert_ne!(boat["connection"], "missing", "{boat}");
}

#[tokio::test]
async fn recovery_waits_out_a_throttle() {
    let app = test_app_with_boat_sign_in().await;
    app.boat.set_expires_in(0);
    sign_in(&app).await;

    // The answer is lost, then boat throttles the resend: keep resending after `Retry-After`,
    // still inside boat's minute.
    app.boat.lose_refreshes(1);
    app.boat.throttle_next_resend(1);
    let boat = boat_info(&app).await;
    assert_eq!(boat["available"], true, "{boat}");
    assert_eq!(app.boat.reused_refresh_tokens(), 0);
}

#[tokio::test]
async fn a_renewal_outlives_its_caller() {
    let app = test_app_with_boat_sign_in().await;
    app.boat.set_expires_in(0);
    sign_in(&app).await;

    // The request that started the renewal goes away after boat rotated the tokens and lost its
    // answer; the renewal still resends and saves the new tokens.
    app.boat.lose_refreshes(1);
    let request = {
        let router = app.router.clone();
        let cookie = app.cookie.clone();
        let path = app.s("/computer-providers");
        tokio::spawn(async move {
            router
                .oneshot(common::json_request("GET", &path, None, &cookie))
                .await
        })
    };
    while !app.boat.oauth_log().contains(&"refresh_token".to_owned()) {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    request.abort();
    let resent = || {
        app.boat
            .oauth_log()
            .iter()
            .filter(|call| *call == "refresh_token")
            .count()
            >= 2
    };
    for _ in 0..300 {
        if resent() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(resent(), "{:?}", app.boat.oauth_log());
}

#[tokio::test]
async fn the_last_sign_in_wins() {
    let app = test_app_with_boat_sign_in().await;
    // Two sign-ins of the space come back together. boat issues the first one's tokens, then the
    // second's (which replace them), but the first answer arrives last: it must not be kept.
    let (first_url, first) = start(&app).await;
    let (second_url, second) = start(&app).await;
    let first_code = app.boat.consent(&first_url, ALL_SCOPES);
    let second_code = app.boat.consent(&second_url, ALL_SCOPES);
    app.boat
        .hold_next_code_answer(std::time::Duration::from_millis(500));
    let finishing = {
        let app_router = app.router.clone();
        let cookie = app.cookie.clone();
        let mut url =
            reqwest::Url::parse("http://x/api/v1/computer-providers/oauth/callback").unwrap();
        url.query_pairs_mut().extend_pairs([
            ("state", first["state"].as_str()),
            ("code", &first_code),
            ("iss", &app.boat.issuer),
        ]);
        let uri = format!("{}?{}", url.path(), url.query().unwrap());
        tokio::spawn(async move {
            app_router
                .oneshot(common::json_request("GET", &uri, None, &cookie))
                .await
                .unwrap()
                .status()
        })
    };
    while !app
        .boat
        .oauth_log()
        .contains(&"authorization_code".to_owned())
    {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    callback(
        &app,
        &[
            ("state", &second["state"]),
            ("code", &second_code),
            ("iss", &app.boat.issuer),
        ],
    )
    .await;
    assert_eq!(finishing.await.unwrap(), StatusCode::SEE_OTHER);

    let boat = boat_info(&app).await;
    assert_eq!(boat["available"], true, "{boat}");
    assert_eq!(boat["connection"], "signed_in");
}

#[tokio::test]
async fn a_renewal_survives_a_failing_save() {
    let app = test_app_with_boat_sign_in().await;
    app.boat.set_expires_in(0);
    sign_in(&app).await;

    // The database refuses to store the renewed tokens for a moment: they are kept and saved once
    // it recovers, rather than lost with the refresh token they replaced.
    sqlx::query(
        "CREATE TRIGGER refuse_boat_sign_in BEFORE UPDATE ON secrets \
         WHEN NEW.name = 'BOAT_OAUTH' BEGIN SELECT RAISE(ABORT, 'disk full'); END",
    )
    .execute(app.db.pool())
    .await
    .unwrap();
    let db = app.db.clone();
    let recover = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        sqlx::query("DROP TRIGGER refuse_boat_sign_in")
            .execute(db.pool())
            .await
            .unwrap();
    });
    let boat = boat_info(&app).await;
    recover.await.unwrap();
    assert_eq!(boat["available"], true, "{boat}");
    let boat = boat_info(&app).await;
    assert_eq!(boat["available"], true, "{boat}");
    assert_eq!(app.boat.reused_refresh_tokens(), 0);
}

#[tokio::test]
async fn signed_in_computers_start_from_saved_snapshots() {
    let app = test_app_with_boat_sign_in().await;
    // The person allows exactly what Tuttofare asks for.
    let (url, query) = start(&app).await;
    let code = app.boat.consent(&url, &query["scope"]);
    callback(
        &app,
        &[
            ("state", &query["state"]),
            ("code", &code),
            ("iss", &app.boat.issuer),
        ],
    )
    .await;
    assert_eq!(boat_info(&app).await["connection"], "signed_in");

    let agent = app.create_agent().await;
    let (status, computer) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{agent}/computer"),
            Some(json!({"provider": "boat", "image": "my-template"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{computer}");
    let (status, computer) = app
        .call(
            "POST",
            &format!("/api/v1/agents/{agent}/computer/wake"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{computer}");
    assert_eq!(computer["state"], "awake");
}

#[tokio::test]
async fn a_sign_in_outlives_its_browser() {
    let app = test_app_with_boat_sign_in().await;
    sign_in(&app).await;

    // Signing in again: boat replaces the old tokens when it issues the new ones, then the browser
    // goes away before the answer arrives. The new tokens must still be saved.
    let (url, query) = start(&app).await;
    let code = app.boat.consent(&url, ALL_SCOPES);
    app.boat
        .hold_next_code_answer(std::time::Duration::from_millis(500));
    let mut callback_url =
        reqwest::Url::parse("http://x/api/v1/computer-providers/oauth/callback").unwrap();
    callback_url.query_pairs_mut().extend_pairs([
        ("state", query["state"].as_str()),
        ("code", &code),
        ("iss", &app.boat.issuer),
    ]);
    let uri = format!("{}?{}", callback_url.path(), callback_url.query().unwrap());
    let browser = {
        let router = app.router.clone();
        let cookie = app.cookie.clone();
        tokio::spawn(async move {
            router
                .oneshot(common::json_request("GET", &uri, None, &cookie))
                .await
        })
    };
    while app
        .boat
        .oauth_log()
        .iter()
        .filter(|call| *call == "authorization_code")
        .count()
        < 2
    {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    browser.abort();
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;

    let boat = boat_info(&app).await;
    assert_eq!(boat["available"], true, "{boat}");
    assert_eq!(boat["connection"], "signed_in");
}

#[tokio::test]
async fn a_demoted_owner_cannot_disturb_the_sign_in() {
    let app = test_app_with_boat_sign_in().await;
    sign_in(&app).await;

    // A second owner starts signing in, then is made a member before coming back.
    let (_, invite) = app
        .call("POST", &app.s("/invites"), Some(json!({"role": "owner"})))
        .await;
    let other = app
        .sign_up(invite["url"].as_str().unwrap(), "o@example.com")
        .await;
    let (_, me) = app.call_as(&other, "GET", "/api/v1/auth/me", None).await;
    let other_id = me
        .pointer("/user/id")
        .or_else(|| me.get("id"))
        .and_then(Value::as_str)
        .unwrap()
        .to_owned();
    let (status, started) = app
        .call_as(
            &other,
            "POST",
            &app.s("/computer-providers/boat/sign-in"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{started}");
    let url = started["authorization_url"].as_str().unwrap();
    let state = reqwest::Url::parse(url)
        .unwrap()
        .query_pairs()
        .find(|(name, _)| name == "state")
        .unwrap()
        .1
        .into_owned();
    let code = app.boat.consent(url, ALL_SCOPES);
    let (status, _) = app
        .call(
            "PATCH",
            &app.s(&format!("/members/{other_id}")),
            Some(json!({"role": "member"})),
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    let mut callback_url =
        reqwest::Url::parse("http://x/api/v1/computer-providers/oauth/callback").unwrap();
    callback_url.query_pairs_mut().extend_pairs([
        ("state", state.as_str()),
        ("code", &code),
        ("iss", &app.boat.issuer),
    ]);
    let request = Request::builder()
        .uri(format!(
            "{}?{}",
            callback_url.path(),
            callback_url.query().unwrap()
        ))
        .header(header::COOKIE, &other)
        .body(Body::empty())
        .unwrap();
    let response = app.router.clone().oneshot(request).await.unwrap();
    let location = response.headers()[header::LOCATION].to_str().unwrap();
    assert!(error_of(location).contains("Only owners"), "{location}");

    // Refused before boat was asked: the space's sign-in still works.
    let boat = boat_info(&app).await;
    assert_eq!(boat["available"], true, "{boat}");
    assert_eq!(boat["connection"], "signed_in");
}

#[tokio::test]
async fn signing_in_again_survives_a_failing_save() {
    let app = test_app_with_boat_sign_in().await;
    sign_in(&app).await;

    // The new tokens cannot be stored for a moment; the old ones are already gone at boat.
    sqlx::query(
        "CREATE TRIGGER refuse_boat_sign_in BEFORE UPDATE ON secrets \
         WHEN NEW.name = 'BOAT_OAUTH' BEGIN SELECT RAISE(ABORT, 'disk full'); END",
    )
    .execute(app.db.pool())
    .await
    .unwrap();
    let db = app.db.clone();
    let recover = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        sqlx::query("DROP TRIGGER refuse_boat_sign_in")
            .execute(db.pool())
            .await
            .unwrap();
    });
    sign_in(&app).await;
    recover.await.unwrap();
    let boat = boat_info(&app).await;
    assert_eq!(boat["available"], true, "{boat}");
}

#[tokio::test]
async fn disconnecting_beats_a_queued_key() {
    let app = test_app_with_boat_sign_in().await;
    app.boat.set_expires_in(0);
    sign_in(&app).await;

    // While a renewal holds the space, a key is pasted and then the space is disconnected. The
    // later disconnect must leave nothing behind.
    app.boat
        .delay_refreshes(std::time::Duration::from_millis(500));
    let send = |method: &'static str, uri: String, body: Option<Value>| {
        let router = app.router.clone();
        let cookie = app.cookie.clone();
        tokio::spawn(async move {
            router
                .oneshot(common::json_request(method, &uri, body, &cookie))
                .await
                .unwrap()
                .status()
        })
    };
    let renewing = send("GET", app.s("/computer-providers"), None);
    while app.boat.refreshes_arrived() == 0 {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let pasting = send(
        "PUT",
        app.s("/computer-providers/boat/key"),
        Some(json!({"key": KEY})),
    );
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let disconnecting = send("DELETE", app.s("/computer-providers/boat/connection"), None);
    assert_eq!(renewing.await.unwrap(), StatusCode::OK);
    assert_eq!(pasting.await.unwrap(), StatusCode::OK);
    assert_eq!(disconnecting.await.unwrap(), StatusCode::OK);

    assert_eq!(boat_info(&app).await["connection"], "missing");
}
