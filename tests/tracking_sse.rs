#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use std::time::Duration;

use common::{TestApp, offset};
use reqwest::Method;
use serde_json::Value;

const SOON: Duration = Duration::from_secs(5);

#[tokio::test(flavor = "multi_thread")]
async fn a_delivery_is_followed_from_payment_to_the_door() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(1, 1, 1, 2).await;
    let (customer, restaurant, rider) = (
        &actors.customers[0],
        &actors.restaurants[0],
        &actors.riders[0],
    );
    let kitchen = app.kitchen(restaurant).await;
    let order = app
        .create_order_to(customer, restaurant, Some(offset(kitchen, 3000.0, 0.0)))
        .await;
    let id = order["id"].as_str().unwrap();

    let mut events = app.track(id, &customer.token).await;
    let first = events.next().await.unwrap();
    assert_eq!(first["type"], "snapshot");
    assert_eq!(first["status"], "PLACED");
    assert_eq!(first["order_id"], id);
    assert_eq!(first["location"], Value::Null);

    app.pay(&order).await;
    assert_eq!(events.until("status").await["status"], "ACCEPTED");
    app.set_status(id, &restaurant.token, "READY")
        .await
        .expect(200);
    assert_eq!(events.until("status").await["status"], "READY");

    let offer = app.offer_for(rider, id, SOON).await;
    app.accept(rider, &offer).await.expect(200);
    let assigned = events.until("rider_assigned").await;
    assert_eq!(assigned["rider_id"], rider.id.as_str());
    assert!(assigned["location"].is_object());

    app.set_status(id, &rider.token, "PICKED_UP")
        .await
        .expect(200);
    assert_eq!(events.until("status").await["status"], "PICKED_UP");
    let mut last_eta = i64::MAX;
    for north in [0.0, 1000.0, 2000.0] {
        app.ping(rider, offset(kitchen, north, 0.0)).await;
        let event = events.until("location").await;
        let eta = event["eta_seconds"].as_i64().unwrap();
        assert!(eta < last_eta, "{eta} should be below {last_eta}");
        last_eta = eta;
    }

    app.set_status(id, &rider.token, "DELIVERED")
        .await
        .expect(200);
    let end = events.until("status").await;
    assert_eq!(end["status"], "DELIVERED");
    assert_eq!(end["eta_seconds"], 0);
    assert!(events.next().await.is_none(), "the stream must close");
}

#[tokio::test(flavor = "multi_thread")]
async fn only_parties_can_track_and_the_token_may_be_in_the_query() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(0, 1, 2, 2).await;
    let order = app
        .create_order(&actors.customers[0], &actors.restaurants[0])
        .await;
    let path = format!("/api/orders/{}/track", order["id"].as_str().unwrap());

    app.get(&path, &actors.customers[1].token)
        .await
        .expect_error(404, "ORDER_NOT_FOUND");
    app.send(app.request(Method::GET, &path, None))
        .await
        .expect_error(401, "UNAUTHENTICATED");
    for parameter in ["token", "access_token"] {
        let url = format!("{path}?{parameter}={}", actors.customers[0].token);
        let response = app.request(Method::GET, &url, None).send().await.unwrap();
        assert_eq!(response.status(), 200);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rider_going_silent_is_reported() {
    let app = TestApp::spawn(|s| {
        s.location.offline_after_secs = 2;
        s.location.sweep_interval_ms = 100;
    })
    .await;
    let actors = app.actors(1, 1, 1, 2).await;
    let id = app
        .ready_order(&actors.customers[0], &actors.restaurants[0], None)
        .await;
    let offer = app.offer_for(&actors.riders[0], &id, SOON).await;
    app.accept(&actors.riders[0], &offer).await.expect(200);
    app.set_status(&id, &actors.riders[0].token, "PICKED_UP")
        .await
        .expect(200);

    let mut events = app.track(&id, &actors.customers[0].token).await;
    assert!(events.next().await.unwrap()["eta_seconds"].is_number());
    let lost = events.until("rider_offline").await;
    assert!(lost["eta_seconds"].is_null() && lost["eta_at"].is_null());
    assert!(
        lost["location"].is_object(),
        "the last known position stays"
    );
    let path = format!("/api/orders/{id}");
    let order = app.get(&path, &actors.customers[0].token).await.expect(200);
    assert!(order["eta_seconds"].is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn tracking_a_finished_order_sends_one_snapshot() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(0, 1, 1, 2).await;
    let customer = &actors.customers[0];
    let order = app.create_order(customer, &actors.restaurants[0]).await;
    let id = order["id"].as_str().unwrap();
    app.set_status(id, &customer.token, "CANCELLED")
        .await
        .expect(200);
    let mut events = app.track(id, &customer.token).await;
    let only = events.next().await.unwrap();
    assert_eq!(only["type"], "snapshot");
    assert_eq!(only["status"], "CANCELLED");
    assert!(events.next().await.is_none());
}
