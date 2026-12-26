#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use common::{Actor, TestApp, door};
use diesel::prelude::*;
use diesel_async::RunQueryDsl;
use futures::future::join_all;
use pannier::db::schema::order_events;
use reqwest::Method;
use serde_json::{Value, json};

async fn post_with_key(app: &TestApp, customer: &Actor, key: &str, body: &Value) -> common::Reply {
    app.send(
        app.request(Method::POST, "/api/orders", Some(&customer.token))
            .header("Idempotency-Key", key)
            .json(body),
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn placing_an_order() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(1, 1, 2, 2).await;
    let (customer, restaurant) = (&actors.customers[0], &actors.restaurants[0]);

    let order = app.create_order(customer, restaurant).await;
    assert_eq!(order["status"], "PLACED");
    assert_eq!(order["payment_status"], "UNPAID");
    assert_eq!(order["total"].to_string(), "240");
    assert!(order["eta_seconds"].as_i64().unwrap() >= 720);

    assert!(order["id"].as_str().unwrap().starts_with("order_"));
    let path = format!("/api/orders/{}", order["id"].as_str().unwrap());
    for reader in [customer, restaurant] {
        assert_eq!(
            app.get(&path, &reader.token).await.expect(200)["id"],
            order["id"]
        );
    }
    for stranger in [&actors.customers[1], &actors.riders[0]] {
        app.get(&path, &stranger.token)
            .await
            .expect_error(404, "ORDER_NOT_FOUND");
    }
    for missing in ["not-a-uuid", "0193f1a0-7c1e-7a52-9d0e-3a5a0b6f2c11"] {
        app.get(&format!("/api/orders/{missing}"), &customer.token)
            .await
            .expect_error(404, "ORDER_NOT_FOUND");
    }

    let body = json!({"restaurant_id": restaurant.id, "total": 10, "dropoff": door()});
    app.place(&actors.riders[0], body)
        .await
        .expect_error(403, "FORBIDDEN");
    let body = json!({"restaurant_id": customer.id, "total": 10, "dropoff": door()});
    app.place(customer, body)
        .await
        .expect_error(400, "INVALID_JSON");
    let unknown = "restaurant_0193f1a07c1e7a529d0e3a5a0b6f2c11";
    let body = json!({"restaurant_id": unknown, "total": 10, "dropoff": door()});
    app.place(customer, body)
        .await
        .expect_error(404, "RESTAURANT_NOT_FOUND");
}

#[tokio::test(flavor = "multi_thread")]
async fn unfamiliar_request_shapes_are_understood() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(0, 1, 1, 2).await;
    let restaurant = &actors.restaurants[0].id;
    let cases = [
        // Both an id and a name, quantity spelled out, unknown fields.
        (
            json!({"items": [{"id": 7, "name": "Roll", "quantity": 3, "unit_price": "19.50"}], "notes": "x"}),
            json!(58.5),
        ),
        (
            json!({"items": [{"item_id": "roll", "qty": 2, "price": 100}]}),
            json!(200),
        ),
        // Items without prices, under a total.
        (
            json!({"items": [{"name": "Roll", "qty": 1}], "total": 75}),
            json!(75),
        ),
        (json!({"amount": 199.5}), json!(199.5)),
    ];
    for (mut body, total) in cases {
        body["restaurant_id"] = json!(restaurant);
        body["delivery_location"] = json!({"latitude": 12.98, "longitude": 77.6});
        let order = app.place(&actors.customers[0], body).await.expect(201);
        assert_eq!(order["total"], total);
        assert_eq!(order["dropoff"], json!({"lat": 12.98, "lng": 77.6}));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_total_with_fees_is_accepted_and_an_address_in_words_is_not_a_place() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(0, 1, 1, 2).await;
    let (customer, restaurant) = (&actors.customers[0], &actors.restaurants[0]);
    let order_to = |place: Value| {
        let mut body = place;
        body["restaurant_id"] = json!(restaurant.id);
        body["items"] = json!([{"name": "Roll", "qty": 1, "price": 100}]);
        body["total"] = json!(140);
        body
    };

    let order = app
        .place(customer, order_to(json!({"dropoff": door()})))
        .await
        .expect(201);
    assert_eq!(order["total"], 140);
    assert_eq!(order["dropoff"], door());
    // What is paid is the total that was sent.
    app.pay(&order).await;

    // No place is assumed: neither the customer's saved address nor the restaurant.
    let no_place = [
        json!({}),
        json!({"dropoff": "12 MG Road"}),
        json!({"location": "MG Road"}),
        json!({"delivery": {"address": "12 MG Road", "city": "Bengaluru"}}),
        json!({"dropoff": null}),
    ];
    for place in no_place {
        let body = order_to(place);
        let error = app
            .place(customer, body.clone())
            .await
            .expect_error(400, "VALIDATION_FAILED");
        assert!(error["details"]["fields"]["dropoff"].is_array(), "{body}");
    }
    assert_eq!(app.count_orders().await, 1);

    let spaced = app
        .request(Method::POST, "/api/orders", Some(&customer.token))
        .header("Idempotency-Key", "order 42 from the app")
        .json(&json!({"restaurant_id": restaurant.id, "total": 10, "dropoff": door()}));
    app.send(spaced).await.expect(201);
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_orders_are_rejected() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(0, 1, 1, 2).await;
    let cases = [
        (json!({}), "VALIDATION_FAILED"),
        (json!({"items": []}), "VALIDATION_FAILED"),
        (
            json!({"items": [{"name": "Roll", "qty": 0, "price": 10}]}),
            "VALIDATION_FAILED",
        ),
        (
            json!({"total": 5, "dropoff": {"lat": 91, "lng": 0}}),
            "VALIDATION_FAILED",
        ),
        (json!({"total": -5}), "INVALID_JSON"),
        (json!({"items": [{"name": "nul\u{0}"}]}), "INVALID_JSON"),
        (
            json!({"total": 5, "delivery": {"lat": "north", "lng": 0}}),
            "INVALID_JSON",
        ),
    ];
    for (mut body, code) in cases {
        body["restaurant_id"] = json!(actors.restaurants[0].id);
        if body.get("dropoff").is_none() && body.get("delivery").is_none() {
            body["dropoff"] = door();
        }
        app.place(&actors.customers[0], body)
            .await
            .expect_error(400, code);
    }

    // Nothing is filled in for a field that was left out.
    let left_out = [
        (json!([{"qty": 1, "price": 10}]), "items[0].name"),
        (json!([{"name": "Roll", "price": 10}]), "items[0].qty"),
        (json!([{"name": "Roll", "qty": 1}]), "items[0].price"),
    ];
    for (items, field) in left_out {
        let body = json!({
            "restaurant_id": actors.restaurants[0].id, "items": items, "dropoff": door()
        });
        let error = app
            .place(&actors.customers[0], body)
            .await
            .expect_error(400, "VALIDATION_FAILED");
        assert!(error["details"]["fields"][field].is_array(), "{error}");
    }

    let body = json!({"restaurant_id": actors.restaurants[0].id, "total": 5, "dropoff": door()});
    let error = app
        .post("/api/orders", &actors.customers[0].token, body.clone())
        .await
        .expect_error(400, "VALIDATION_FAILED");
    assert!(error["details"]["fields"]["Idempotency-Key"].is_array());
    post_with_key(&app, &actors.customers[0], "", &body)
        .await
        .expect_error(400, "VALIDATION_FAILED");
    assert_eq!(app.count_orders().await, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn idempotency_key_returns_the_first_order() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(0, 1, 2, 2).await;
    let customer = &actors.customers[0];
    let body = json!({
        "restaurant_id": actors.restaurants[0].id,
        "items": [{"name": "Roll", "qty": 1, "price": 120}],
        "dropoff": door(),
    });

    let first = post_with_key(&app, customer, "k1", &body).await;
    assert!(first.headers.get("Idempotent-Replayed").is_none());
    let first = first.expect(201);
    // The same request, spelled differently.
    let respelled = json!({
        "delivery_location": {"longitude": common::DOOR.1, "latitude": common::DOOR.0},
        "items": [{"price": 120.0, "quantity": 1, "name": "Roll"}],
        "restaurant_id": actors.restaurants[0].id,
    });
    let again = post_with_key(&app, customer, "k1", &respelled).await;
    assert_eq!(again.headers["Idempotent-Replayed"], "true");
    assert_eq!(again.expect(201)["id"], first["id"]);

    let mut other = body.clone();
    other["items"][0]["price"] = json!(130);
    post_with_key(&app, customer, "k1", &other)
        .await
        .expect_error(422, "IDEMPOTENCY_KEY_REUSED");
    post_with_key(&app, customer, &"k".repeat(256), &body)
        .await
        .expect_error(400, "VALIDATION_FAILED");

    // Keys belong to a customer.
    let theirs = post_with_key(&app, &actors.customers[1], "k1", &body)
        .await
        .expect(201);
    assert_ne!(theirs["id"], first["id"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_retries_create_one_order() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(0, 1, 1, 2).await;
    let body = json!({"restaurant_id": actors.restaurants[0].id, "total": 50, "dropoff": door()});
    let replies =
        join_all((0..20).map(|_| post_with_key(&app, &actors.customers[0], "same", &body))).await;
    let ids: std::collections::HashSet<String> = replies
        .into_iter()
        .map(|reply| reply.expect(201)["id"].to_string())
        .collect();
    assert_eq!(ids.len(), 1);
    assert_eq!(app.count_orders().await, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn illegal_moves_conflict_and_strangers_are_refused() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(1, 2, 1, 2).await;
    let (customer, restaurant) = (&actors.customers[0], &actors.restaurants[0]);
    let rider = &actors.riders[0];
    let order = app.create_order(customer, restaurant).await;
    let id = order["id"].as_str().unwrap();

    for actor in [customer, restaurant, rider] {
        let error = app
            .set_status(id, &actor.token, "DELIVERED")
            .await
            .expect_error(409, "ORDER_INVALID_TRANSITION");
        assert_eq!(
            error["details"],
            json!({"from": "PLACED", "to": "DELIVERED"})
        );
    }
    app.set_status(id, &restaurant.token, "ACCEPTED")
        .await
        .expect_error(409, "ORDER_PAYMENT_REQUIRED");
    app.set_status(id, &customer.token, "ACCEPTED")
        .await
        .expect_error(403, "FORBIDDEN");
    app.set_status(id, &actors.restaurants[1].token, "ACCEPTED")
        .await
        .expect_error(404, "ORDER_NOT_FOUND");

    app.pay(&order).await;
    // Payment already accepted the order, so the restaurant's own accept changes nothing.
    let accepted = app
        .set_status(id, &restaurant.token, "accepted")
        .await
        .expect(200);
    assert_eq!(accepted["status"], "ACCEPTED");
    app.set_status(id, &restaurant.token, "READY")
        .await
        .expect(200);
    app.set_status(id, &rider.token, "PICKED_UP")
        .await
        .expect_error(409, "ORDER_NO_RIDER_ASSIGNED");
    app.set_status(id, &customer.token, "CANCELLED")
        .await
        .expect_error(403, "FORBIDDEN");
    let changes = app.count_events("STATUS_CHANGED").await;
    assert_eq!(changes, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_order_stays_cancelled() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(0, 1, 1, 2).await;
    let (customer, restaurant) = (&actors.customers[0], &actors.restaurants[0]);
    let order = app.create_order(customer, restaurant).await;
    let id = order["id"].as_str().unwrap();
    app.pay(&order).await;
    let cancelled = app
        .set_status(id, &customer.token, "CANCELLED")
        .await
        .expect(200);
    assert_eq!(cancelled["eta_seconds"], Value::Null);
    app.set_status(id, &restaurant.token, "READY")
        .await
        .expect_error(409, "ORDER_INVALID_TRANSITION");
    let data: Value = order_events::table
        .filter(order_events::to_status.eq("CANCELLED"))
        .select(order_events::data)
        .first(&mut *app.db().await)
        .await
        .unwrap();
    assert_eq!(data["refund_required"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_status_cannot_be_set_twice() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(1, 1, 1, 2).await;
    let (customer, restaurant) = (&actors.customers[0], &actors.restaurants[0]);
    let rider = &actors.riders[0];

    // The payment accepted the order. The restaurant may still say so; nobody else may.
    let order = app.create_order(customer, restaurant).await;
    let id = order["id"].as_str().unwrap().to_owned();
    app.pay(&order).await;
    let accepted = app.set_status(&id, &restaurant.token, "ACCEPTED").await;
    assert_eq!(accepted.expect(200)["status"], "ACCEPTED");
    app.set_status(&id, &customer.token, "ACCEPTED")
        .await
        .expect_error(409, "ORDER_INVALID_TRANSITION");

    let again = |token: &'static str, status: &'static str| {
        let (app, id) = (&app, &id);
        async move {
            let token = match token {
                "restaurant" => &restaurant.token,
                _ => &rider.token,
            };
            let error = app
                .set_status(id, token, status)
                .await
                .expect_error(409, "ORDER_INVALID_TRANSITION");
            assert_eq!(error["details"]["from"], status);
            assert_eq!(error["details"]["to"], status);
        }
    };
    app.set_status(&id, &restaurant.token, "READY")
        .await
        .expect(200);
    again("restaurant", "READY").await;
    let offer = app
        .offer_for(rider, &id, std::time::Duration::from_secs(5))
        .await;
    app.accept(rider, &offer).await.expect(200);
    for status in ["PICKED_UP", "DELIVERED"] {
        app.set_status(&id, &rider.token, status).await.expect(200);
        again("rider", status).await;
    }
    assert_eq!(app.rider(rider).await["active_load"], 0);

    let order = app.create_order(customer, restaurant).await;
    let cancelled = order["id"].as_str().unwrap();
    app.set_status(cancelled, &customer.token, "CANCELLED")
        .await
        .expect(200);
    app.set_status(cancelled, &customer.token, "CANCELLED")
        .await
        .expect_error(409, "ORDER_INVALID_TRANSITION");

    // ACCEPTED, READY, PICKED_UP, DELIVERED and CANCELLED, once each.
    assert_eq!(app.count_events("STATUS_CHANGED").await, 5);
}

#[tokio::test(flavor = "multi_thread")]
async fn of_many_identical_status_changes_one_succeeds() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(0, 1, 1, 2).await;
    let restaurant = &actors.restaurants[0];
    let order = app.create_order(&actors.customers[0], restaurant).await;
    let id = order["id"].as_str().unwrap();
    app.pay(&order).await;

    let all = (0..20).map(|_| app.set_status(id, &restaurant.token, "READY"));
    let replies = join_all(all).await;
    let ok = replies.iter().filter(|reply| reply.status == 200).count();
    let refused = replies.iter().filter(|reply| reply.status == 409).count();
    assert_eq!((ok, refused), (1, 19));
}
