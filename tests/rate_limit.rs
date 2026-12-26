#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use common::TestApp;
use reqwest::Method;
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn a_drained_bucket_refuses_one_user_on_one_class() {
    let app = TestApp::spawn(|s| {
        s.rate_limit.enabled = true;
        s.rate_limit.support.burst = 2;
    })
    .await;
    let actors = app.actors(0, 0, 2, 2).await;
    let ask = |n: usize| {
        let body = json!({"question": "where?"});
        app.post("/api/support/ask", &actors.customers[n].token, body)
    };
    let first = ask(0).await;
    assert_eq!(first.headers["x-ratelimit-limit"], "2");
    assert_eq!(first.headers["x-ratelimit-remaining"], "1");
    first.expect(200);
    ask(0).await.expect(200);

    let refused = ask(0).await;
    let wait: u64 = refused.headers["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=2).contains(&wait), "{wait}");
    refused.expect_error(429, "RATE_LIMITED");

    ask(1).await.expect(200);
    app.get("/api/auth/me", &actors.customers[0].token)
        .await
        .expect(200);
}

#[tokio::test(flavor = "multi_thread")]
async fn logins_are_limited_by_client_address() {
    let app = TestApp::spawn(|s| {
        s.rate_limit.enabled = true;
        s.rate_limit.auth.burst = 1;
        s.rate_limit.auth.per_sec = 0.1;
        s.server.client_ip_header = "x-real-ip".into();
    })
    .await;
    let login = |ip: &'static str| {
        app.send(
            app.request(Method::POST, "/api/auth/login", None)
                .header("X-Real-IP", ip)
                .json(&json!({"email": "a@example.com", "password": "wrong-password"})),
        )
    };
    login("203.0.113.1")
        .await
        .expect_error(401, "INVALID_CREDENTIALS");
    login("203.0.113.1").await.expect_error(429, "RATE_LIMITED");
    login("203.0.113.2")
        .await
        .expect_error(401, "INVALID_CREDENTIALS");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_burst_of_pings_is_not_refused() {
    let app = TestApp::spawn(|s| s.rate_limit.enabled = true).await;
    let rider = &app.actors(1, 0, 0, 2).await.riders[0];
    // `ping` expects a 200.
    futures::future::join_all((0..100).map(|_| app.ping(rider, common::NEAR))).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn made_up_addresses_do_not_get_around_the_login_limit() {
    let app = TestApp::spawn(|s| {
        s.rate_limit.enabled = true;
        s.rate_limit.auth.burst = 20;
        s.rate_limit.auth.per_sec = 0.01;
    })
    .await;
    let mut refused = 0;
    for n in 0..40 {
        let ip = format!("203.0.113.{n}");
        let login = app
            .request(Method::POST, "/api/auth/login", None)
            .header("X-Forwarded-For", &ip)
            .header("X-Real-IP", &ip)
            .json(&json!({"email": "a@example.com", "password": "wrong-password"}));
        refused += usize::from(app.send(login).await.status == 429);
    }
    assert_eq!(refused, 20);
}
