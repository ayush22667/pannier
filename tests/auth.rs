#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use common::TestApp;
use reqwest::Method;
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn register_login_and_me() {
    let app = TestApp::spawn(|_| {}).await;
    let account = json!({
        "email": "Asha@Example.com", "password": "correct-horse", "name": "Asha", "role": "customer"
    });
    let register = || {
        app.request(Method::POST, "/api/auth/register", None)
            .json(&account)
    };
    let created = app.send(register()).await.expect(201);
    assert_eq!(created["user"]["email"], "asha@example.com");
    app.send(register()).await.expect_error(409, "EMAIL_TAKEN");

    let login = |password: &str| {
        app.request(Method::POST, "/api/auth/login", None)
            .json(&json!({"email": "asha@example.com", "password": password}))
    };
    app.send(login("wrong-password"))
        .await
        .expect_error(401, "INVALID_CREDENTIALS");
    let session = app.send(login("correct-horse")).await.expect(200);

    let me = app
        .get("/api/auth/me", session["token"].as_str().unwrap())
        .await
        .expect(200);
    assert_eq!(me["user"]["id"], created["user"]["id"]);
    assert_eq!(me["user"]["role"], "customer");
}

#[tokio::test(flavor = "multi_thread")]
async fn registration_rules() {
    let app = TestApp::spawn(|_| {}).await;
    let register = |body| {
        app.send(
            app.request(Method::POST, "/api/auth/register", None)
                .json(&body),
        )
    };
    let error = register(json!({"email": "x", "password": "short", "name": "R", "role": "admin"}))
        .await
        .expect_error(400, "VALIDATION_FAILED");
    for field in ["email", "password", "role"] {
        assert!(error["details"]["fields"][field].is_array(), "{error}");
    }

    let restaurant = json!({
        "email": "r@example.com", "password": "correct-horse", "name": "R", "role": "restaurant"
    });
    let error = register(restaurant.clone())
        .await
        .expect_error(400, "VALIDATION_FAILED");
    assert!(error["details"]["fields"]["location"].is_array());

    let mut bad_location = restaurant;
    bad_location["location"] = json!({"lat": 91, "lng": 0});
    let error = register(bad_location)
        .await
        .expect_error(400, "VALIDATION_FAILED");
    assert!(
        error["details"]["fields"]["location.lat"].is_array(),
        "{error}"
    );

    // A rider says how many orders they carry; no number is assumed.
    let rider = json!({
        "email": "d@example.com", "password": "correct-horse", "name": "D", "role": "rider"
    });
    let error = register(rider.clone())
        .await
        .expect_error(400, "VALIDATION_FAILED");
    assert!(error["details"]["fields"]["capacity"].is_array());
    let mut with_capacity = rider;
    with_capacity["capacity"] = json!(3);
    register(with_capacity).await.expect(201);
}

#[tokio::test(flavor = "multi_thread")]
async fn every_failure_uses_the_error_envelope() {
    let app = TestApp::spawn(|s| s.server.body_limit_bytes = 1024).await;
    let send = |method, path, token, body: &'static str| {
        app.send(app.request(method, path, token).body(body))
    };
    send(Method::GET, "/api/auth/me", None, "")
        .await
        .expect_error(401, "UNAUTHENTICATED");
    send(Method::GET, "/api/auth/me", Some("junk"), "")
        .await
        .expect_error(401, "INVALID_TOKEN");
    send(Method::GET, "/nope", None, "")
        .await
        .expect_error(404, "NOT_FOUND");
    send(Method::DELETE, "/api/auth/login", None, "")
        .await
        .expect_error(405, "METHOD_NOT_ALLOWED");
    send(Method::POST, "/api/auth/login", None, "{oops")
        .await
        .expect_error(400, "INVALID_JSON");
    let huge = app
        .request(Method::POST, "/api/auth/login", None)
        .body("x".repeat(2048));
    app.send(huge).await.expect_error(413, "PAYLOAD_TOO_LARGE");
}

#[tokio::test(flavor = "multi_thread")]
async fn eval_actors_have_the_contract_shape_and_working_tokens() {
    let app = TestApp::spawn(|_| {}).await;
    let body = app
        .send(
            app.request(Method::POST, "/api/eval/actors", None)
                .json(&json!({
                    "riders": 2, "restaurants": 1, "customers": 1,
                    "near": {"lat": 12.9716, "lng": 77.5946}, "rider_capacity": 3
                })),
        )
        .await
        .expect(200);

    // Sorted: the order of the keys in a JSON object means nothing.
    let keys = |v: &serde_json::Value| {
        let mut keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    };
    assert_eq!(keys(&body), ["customers", "restaurants", "riders"]);
    assert_eq!(body["riders"].as_array().unwrap().len(), 2);
    assert_eq!(keys(&body["riders"][0]), ["capacity", "id", "token"]);
    assert_eq!(keys(&body["customers"][0]), ["id", "token"]);
    assert_eq!(body["riders"][0]["capacity"], 3);

    // Nothing is assumed: not the place, not the capacity, not a count.
    for incomplete in [
        json!({"riders": 1, "restaurants": 1, "near": {"lat": 12.9716, "lng": 77.5946}, "rider_capacity": 2}),
        json!({"riders": 1, "restaurants": 1, "customers": 1, "rider_capacity": 2}),
        json!({"riders": 1, "restaurants": 1, "customers": 1, "near": {"lat": 12.9716, "lng": 77.5946}}),
    ] {
        let request = app
            .request(Method::POST, "/api/eval/actors", None)
            .json(&incomplete);
        app.send(request).await.expect_error(400, "INVALID_JSON");
    }

    for (list, role) in [
        ("riders", "rider"),
        ("restaurants", "restaurant"),
        ("customers", "customer"),
    ] {
        let actor = &body[list][0];
        let id = actor["id"].as_str().unwrap();
        assert!(id.starts_with(&format!("{role}_")), "{id}");
        let me = app
            .get("/api/auth/me", actor["token"].as_str().unwrap())
            .await
            .expect(200);
        assert_eq!(me["user"]["id"], actor["id"]);
        assert_eq!(me["user"]["role"], role);
    }

    // Every field is required, and so is the body.
    app.send(app.request(Method::POST, "/api/eval/actors", None))
        .await
        .expect_error(400, "INVALID_JSON");
    let nobody = app
        .request(Method::POST, "/api/eval/actors", None)
        .json(&json!({
            "riders": 0, "restaurants": 0, "customers": 0,
            "near": {"lat": 12.9716, "lng": 77.5946}, "rider_capacity": 2
        }));
    assert_eq!(
        app.send(nobody).await.expect(200),
        json!({"riders": [], "restaurants": [], "customers": []})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn request_ids_are_echoed_up_to_a_limit() {
    let app = TestApp::spawn(|_| {}).await;
    for (length, kept) in [(128, true), (129, false), (5000, false)] {
        let sent = "x".repeat(length);
        let request = app
            .request(Method::GET, "/nope", None)
            .header("X-Request-Id", &sent);
        let reply = app.send(request).await;
        let echoed = reply.headers["x-request-id"].to_str().unwrap().to_owned();
        assert_eq!(echoed == sent, kept);
        assert!(echoed.len() <= 128);
        assert_eq!(reply.body["error"]["request_id"], echoed);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn eval_route_is_absent_when_disabled() {
    let app = TestApp::spawn(|s| s.eval.enabled = false).await;
    app.send(app.request(Method::POST, "/api/eval/actors", None))
        .await
        .expect_error(404, "NOT_FOUND");
}

#[tokio::test(flavor = "multi_thread")]
async fn docs_and_health_are_public() {
    let app = TestApp::spawn(|_| {}).await;
    for path in ["/health", "/health/ready"] {
        let body = app
            .send(app.request(Method::GET, path, None))
            .await
            .expect(200);
        assert_eq!(body, json!({"status": "ok"}));
    }
    let spec = |path| app.send(app.request(Method::GET, path, None));
    let spec_a = spec("/openapi.json").await.expect(200);
    let spec_b = spec("/docs/openapi.json").await.expect(200);
    assert_eq!(spec_a, spec_b);
    let mut names = std::collections::HashSet::new();
    for (path, methods) in spec_a["paths"].as_object().unwrap() {
        for (method, operation) in methods.as_object().unwrap() {
            let name = operation["operationId"].as_str().unwrap();
            assert!(names.insert(name), "{method} {path} reuses the name {name}");
            for (status, response) in operation["responses"].as_object().unwrap() {
                let said = response["description"].as_str().unwrap_or_default();
                assert!(!said.is_empty(), "{method} {path} {status}: no description");
            }
        }
    }
    assert!(names.contains("register"));
    let page = spec("/docs").await;
    assert_eq!(page.status, 200);
    assert!(page.body.as_str().unwrap().contains("swagger-ui"));
}
