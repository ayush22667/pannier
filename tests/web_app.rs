#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

//! What the web app relies on beyond the brief's contract: the two listings and the page itself.

mod common;

use common::TestApp;
use reqwest::{Method, header};
use serde_json::{Value, json};

#[tokio::test(flavor = "multi_thread")]
async fn each_party_lists_its_own_orders() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(1, 2, 2, 2).await;
    let (customer, restaurant) = (&actors.customers[0], &actors.restaurants[0]);
    let first = app.create_order(customer, restaurant).await;
    let second = app.create_order(customer, restaurant).await;
    app.create_order(&actors.customers[1], &actors.restaurants[1])
        .await;

    let ids = |listing: &Value| -> Vec<Value> {
        let orders = listing["orders"].as_array().unwrap();
        orders.iter().map(|order| order["id"].clone()).collect()
    };
    for party in [customer, restaurant] {
        let mine = app.get("/api/orders", &party.token).await.expect(200);
        // Newest first.
        assert_eq!(ids(&mine), [second["id"].clone(), first["id"].clone()]);
        assert_eq!(mine["orders"][0]["total"], second["total"]);
    }
    // A rider sees only what is assigned to them, which is nothing yet.
    let rider = app.get("/api/orders", &actors.riders[0].token).await;
    assert_eq!(rider.expect(200), json!({"orders": []}));

    app.send(app.request(Method::GET, "/api/orders", None))
        .await
        .expect_error(401, "UNAUTHENTICATED");
}

#[tokio::test(flavor = "multi_thread")]
async fn restaurants_are_listed_nearest_first() {
    let app = TestApp::spawn(|_| {}).await;
    let token = app.actors(0, 0, 1, 2).await.customers.remove(0).token;
    let register = |name: &'static str, lat: f64, lng: f64| {
        let account = json!({
            "email": format!("{name}@example.com"), "password": "correct-horse", "name": name,
            "role": "restaurant", "location": {"lat": lat, "lng": lng},
        });
        app.send(
            app.request(Method::POST, "/api/auth/register", None)
                .json(&account),
        )
    };
    register("another-city", 13.2, 77.6).await.expect(201);
    // Under 10 km north and under 10 km east, but 12 km away.
    register("too-far", 13.06, 77.68).await.expect(201);
    register("edge", 13.06, 77.6).await.expect(201);
    register("near", 12.99, 77.6).await.expect(201);
    register("nearest", 12.981, 77.6).await.expect(201);

    let listed = app
        .get("/api/restaurants?lat=12.98&lng=77.6", &token)
        .await
        .expect(200);
    let names: Vec<&str> = listed["restaurants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|restaurant| restaurant["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["nearest", "near", "edge"]);
    let metres = listed["restaurants"][0]["distance_m"].as_i64().unwrap();
    assert!((100..125).contains(&metres), "{metres}");

    let nowhere = app
        .get("/api/restaurants?lat=28.61&lng=77.2", &token)
        .await
        .expect(200);
    assert_eq!(nowhere["restaurants"], serde_json::json!([]));

    // The place is required: nothing is assumed about where the caller is.
    for query in ["", "?lat=12.98", "?lat=91&lng=0"] {
        app.get(&format!("/api/restaurants{query}"), &token)
            .await
            .expect_error(400, "VALIDATION_FAILED");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_built_app_is_served_beside_the_api() {
    // A stand-in for `web/dist`, in a directory of this test's own.
    let site = std::env::temp_dir().join(format!("pannier-web-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(site.join("assets")).unwrap();
    std::fs::write(site.join("index.html"), "<title>app</title>").unwrap();
    std::fs::write(site.join("assets/app-1a2b.js"), "console.log(1)").unwrap();
    let dir = site.to_str().unwrap().to_owned();
    let app = TestApp::spawn(move |settings| settings.server.static_dir = dir).await;

    let fetch = async |method: Method, path: &str| {
        let reply = app.request(method, path, None).send().await.unwrap();
        let cache = reply.headers().get(header::CACHE_CONTROL).cloned();
        let cache = cache.map(|value| value.to_str().unwrap().to_owned());
        (reply.status().as_u16(), cache, reply.text().await.unwrap())
    };

    // The page answers every path the app routes in the browser, and is never cached.
    for path in ["/", "/orders/new", "/ride"] {
        let (status, cache, body) = fetch(Method::GET, path).await;
        assert_eq!(
            (status, body.as_str()),
            (200, "<title>app</title>"),
            "{path}"
        );
        assert_eq!(cache.as_deref(), Some("no-cache"), "{path}");
    }
    // Hashed assets are kept for good; a missing one is a 404, not the page.
    let (status, cache, body) = fetch(Method::GET, "/assets/app-1a2b.js").await;
    assert_eq!((status, body.as_str()), (200, "console.log(1)"));
    assert!(cache.unwrap().contains("immutable"));
    assert_eq!(fetch(Method::GET, "/assets/gone.js").await.0, 404);

    // The API keeps its own 404, and only reads get the page.
    app.send(app.request(Method::GET, "/api/nope", None))
        .await
        .expect_error(404, "NOT_FOUND");
    app.send(app.request(Method::POST, "/orders/new", None))
        .await
        .expect_error(404, "NOT_FOUND");
    std::fs::remove_dir_all(&site).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_built_app_the_service_is_api_only() {
    let app = TestApp::spawn(|_| {}).await;
    for path in ["/", "/orders/new"] {
        app.send(app.request(Method::GET, path, None))
            .await
            .expect_error(404, "NOT_FOUND");
    }
}
