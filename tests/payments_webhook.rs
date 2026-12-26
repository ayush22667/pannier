#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use common::{TestApp, WEBHOOK_SECRET, sign_webhook};
use diesel::prelude::*;
use diesel_async::RunQueryDsl;
use futures::future::join_all;
use pannier::db::schema::webhook_events;
use serde_json::{Value, json};

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn succeeded(event: &str, order: &Value, amount: Value) -> String {
    json!({"id": event, "type": "payment.succeeded", "data": {"order_id": order["id"], "amount": amount}})
        .to_string()
}

async fn placed() -> (TestApp, common::Actors, Value) {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(0, 1, 1, 2).await;
    let order = app
        .create_order(&actors.customers[0], &actors.restaurants[0])
        .await;
    (app, actors, order)
}

async fn reload(app: &TestApp, actors: &common::Actors, order: &Value) -> Value {
    let path = format!("/api/orders/{}", order["id"].as_str().unwrap());
    app.get(&path, &actors.customers[0].token).await.expect(200)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_signed_payment_accepts_the_order_once() {
    let (app, actors, order) = placed().await;
    let body = succeeded("evt_1", &order, order["total"].clone());
    let deliver = || async {
        app.webhook(&body, &sign_webhook(WEBHOOK_SECRET, &body, now()))
            .await
    };
    assert_eq!(
        deliver().await.expect(200),
        json!({"received": true, "duplicate": false})
    );
    // The same event again, however freshly signed, is refused.
    for _ in 0..2 {
        deliver().await.expect_error(409, "WEBHOOK_EVENT_REPLAYED");
    }

    let paid = reload(&app, &actors, &order).await;
    assert_eq!(paid["status"], "ACCEPTED");
    assert_eq!(paid["payment_status"], "PAID");
    assert_eq!(app.count_payments().await, 1);
    let changes = app.count_events("STATUS_CHANGED").await;
    assert_eq!(changes, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn unauthentic_deliveries_change_nothing() {
    let (app, actors, order) = placed().await;
    let body = succeeded("evt_1", &order, order["total"].clone());
    let good = sign_webhook(WEBHOOK_SECRET, &body, now());

    app.webhook(&body, &sign_webhook("wrong", &body, now()))
        .await
        .expect_error(401, "WEBHOOK_SIGNATURE_INVALID");
    app.webhook(&format!("{body} "), &good)
        .await
        .expect_error(401, "WEBHOOK_SIGNATURE_INVALID");
    for unreadable in ["", "t=1,v1=not-hex", "v1=abcd"] {
        app.webhook(&body, unreadable)
            .await
            .expect_error(401, "WEBHOOK_SIGNATURE_HEADER_INVALID");
    }
    let unsigned = app.request(reqwest::Method::POST, "/api/payments/webhook", None);
    app.send(unsigned.body(body.clone()))
        .await
        .expect_error(401, "WEBHOOK_SIGNATURE_HEADER_INVALID");

    let unpaid = reload(&app, &actors, &order).await;
    assert_eq!(unpaid["status"], "PLACED");
    assert_eq!(unpaid["payment_status"], "UNPAID");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_delivery_can_be_corrected_under_the_same_event_id() {
    let (app, actors, order) = placed().await;
    let send = |body: String| {
        let signature = sign_webhook(WEBHOOK_SECRET, &body, now());
        let app = &app;
        async move { app.webhook(&body, &signature).await }
    };
    send(succeeded("evt_1", &order, json!(1)))
        .await
        .expect_error(422, "PAYMENT_AMOUNT_MISMATCH");
    assert_eq!(
        reload(&app, &actors, &order).await["payment_status"],
        "UNPAID"
    );
    send(succeeded("evt_x", &json!({"id": "nope"}), json!(1)))
        .await
        .expect_error(404, "ORDER_NOT_FOUND");

    let fixed = send(succeeded("evt_1", &order, order["total"].clone())).await;
    assert_eq!(fixed.expect(200)["duplicate"], false);
    assert_eq!(reload(&app, &actors, &order).await["status"], "ACCEPTED");
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_duplicates_apply_once() {
    let (app, _, order) = placed().await;
    let body = succeeded("evt_1", &order, order["total"].clone());
    let signature = sign_webhook(WEBHOOK_SECRET, &body, now());
    let replies = join_all((0..10).map(|_| app.webhook(&body, &signature))).await;
    let statuses: Vec<u16> = replies.iter().map(|reply| reply.status.as_u16()).collect();
    let count = |status: u16| statuses.iter().filter(|s| **s == status).count();
    assert_eq!((count(200), count(409)), (1, 9), "{statuses:?}");
    assert_eq!(app.count_payments().await, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_that_retries_can_be_told_ok_instead() {
    let app = TestApp::spawn(|s| s.payments.reject_replays = false).await;
    let actors = app.actors(0, 1, 1, 2).await;
    let order = app
        .create_order(&actors.customers[0], &actors.restaurants[0])
        .await;
    let body = succeeded("evt_1", &order, order["total"].clone());
    let signature = sign_webhook(WEBHOOK_SECRET, &body, now());
    for duplicate in [false, true] {
        assert_eq!(
            app.webhook(&body, &signature).await.expect(200),
            json!({"received": true, "duplicate": duplicate})
        );
    }
    assert_eq!(app.count_payments().await, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_payment_can_be_retried_and_unknown_events_are_ignored() {
    let (app, actors, order) = placed().await;
    let send = |body: String| {
        let signature = sign_webhook(WEBHOOK_SECRET, &body, now());
        let app = &app;
        async move { app.webhook(&body, &signature).await.expect(200) }
    };
    send(json!({"id": "evt_0", "type": "customer.updated"}).to_string()).await;
    send(
        json!({
            "id": "evt_1", "type": "payment.failed",
            "data": {"order_id": order["id"], "amount": order["total"]}
        })
        .to_string(),
    )
    .await;
    let failed = reload(&app, &actors, &order).await;
    assert_eq!(failed["payment_status"], "FAILED");
    assert_eq!(failed["status"], "PLACED");

    send(succeeded("evt_2", &order, order["total"].clone())).await;
    assert_eq!(reload(&app, &actors, &order).await["status"], "ACCEPTED");
    let outcomes: Vec<String> = webhook_events::table
        .order(webhook_events::id)
        .select(webhook_events::outcome)
        .load(&mut *app.db().await)
        .await
        .unwrap();
    assert_eq!(outcomes, ["IGNORED", "PROCESSED", "PROCESSED"]);
}
