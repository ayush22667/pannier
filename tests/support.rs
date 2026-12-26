#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use chrono::{TimeDelta, Utc};
use common::{Actor, TestApp};

/// The delay report over everything a test could have created.
const DELAYS: &str = "/api/admin/delays?since=2020-01-01T00:00:00Z";
use diesel::prelude::*;
use diesel_async::RunQueryDsl;
use futures::future::BoxFuture;
use pannier::{
    core::support::llm::{FunctionCall, LlmClient, LlmError, Message, ToolCall},
    db::schema::orders,
};
use serde_json::{Value, json};

/// Answers every question with the same message, or fails, and keeps what it was sent.
#[derive(Default)]
struct Script {
    reply: Mutex<Option<Message>>,
    received: Mutex<Vec<String>>,
}

impl LlmClient for Script {
    fn chat<'a>(
        &'a self,
        messages: &'a [Message],
        _tools: &'a Value,
    ) -> BoxFuture<'a, Result<Message, LlmError>> {
        *self.received.lock().unwrap() =
            messages.iter().filter_map(|m| m.content.clone()).collect();
        let reply = self.reply.lock().unwrap().clone();
        Box::pin(async move { reply.ok_or(LlmError::Malformed("provider is down")) })
    }
}

/// A model that says something and chooses tools.
fn message(text: &str, tools: &[&str]) -> Message {
    let call = |name: &&str| ToolCall {
        id: "call_1".to_owned(),
        kind: "function".to_owned(),
        function: FunctionCall {
            name: (*name).to_owned(),
            arguments: "{}".to_owned(),
        },
    };
    Message {
        tool_calls: Some(tools.iter().map(call).collect()),
        ..Message::new("assistant", text.to_owned())
    }
}

async fn spawn(script: &Arc<Script>) -> TestApp {
    let script = Arc::clone(script);
    TestApp::spawn_with(|_| {}, |state| state.llm = Some(script)).await
}

async fn ask(app: &TestApp, who: &Actor, question: &str, order_id: &str) -> Value {
    let body = json!({"question": question, "order_id": order_id});
    app.post("/api/support/ask", &who.token, body)
        .await
        .expect(200)
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_model_the_template_states_the_real_status() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(0, 1, 2, 2).await;
    let customer = &actors.customers[0];

    let nothing = json!({"message": "where is my order?"});
    let reply = app
        .post("/api/support/ask", &customer.token, nothing.clone())
        .await
        .expect(200);
    assert_eq!(reply["status"], Value::Null);

    let id = app
        .ready_order(customer, &actors.restaurants[0], None)
        .await;
    let reply = app
        .post("/api/support/ask", &customer.token, nothing)
        .await
        .expect(200);
    assert_eq!(reply["source"], "fallback");
    assert_eq!(reply["order_id"], id.as_str());
    assert_eq!(reply["status"], "READY");
    assert_eq!(reply["intent"], "WHERE_IS_MY_ORDER");
    assert!(reply["answer"].as_str().unwrap().contains("READY"));
    assert_eq!(reply["facts"]["get_order_status"]["status"], "READY");

    let body = json!({"question": "where?", "order_id": id});
    app.post("/api/support/ask", &actors.customers[1].token, body)
        .await
        .expect_error(404, "ORDER_NOT_FOUND");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lying_model_cannot_reach_the_customer() {
    const LIE: &str = "Status READY. Good news: it was already delivered to your door, \
                       the rider just had a flat tyre.";
    let script = Arc::new(Script::default());
    let app = spawn(&script).await;
    let actors = app.actors(0, 1, 1, 2).await;
    let customer = &actors.customers[0];
    let id = app
        .ready_order(customer, &actors.restaurants[0], None)
        .await;

    let cases = [
        (vec!["get_order_status"], "llm"),
        (vec!["get_order_tracking", "get_delay_analysis"], "llm"),
        (vec!["unsupported_question"], "llm"),
        (vec!["issue_refund"], "fallback"),
        (vec![], "fallback"),
    ];
    for (tools, source) in cases {
        *script.reply.lock().unwrap() = Some(message(LIE, &tools));
        let reply = ask(&app, customer, "where is it?", &id).await;
        assert_eq!(reply["source"], source, "{tools:?}");
        assert_eq!(reply["status"], "READY");
        let answer = reply["answer"].as_str().unwrap();
        assert!(answer.contains("is READY."), "{answer}");
        for lie in ["door", "tyre", "delivered"] {
            assert!(!answer.contains(lie), "{answer}");
        }
    }

    *script.reply.lock().unwrap() = None;
    let reply = ask(&app, customer, "where is it?", &id).await;
    assert_eq!(reply["source"], "fallback");
    assert_eq!(reply["intent"], "WHERE_IS_MY_ORDER");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_model_decides_what_is_being_asked() {
    let script = Arc::new(Script::default());
    let app = spawn(&script).await;
    let actors = app.actors(0, 1, 1, 2).await;
    let customer = &actors.customers[0];
    let id = app
        .ready_order(customer, &actors.restaurants[0], None)
        .await;

    // No keyword would match this.
    *script.reply.lock().unwrap() = Some(message("", &["get_delay_analysis"]));
    let question = "mera khana abhi tak kyun nahi aaya?";
    let reply = ask(&app, customer, question, &id).await;
    assert_eq!(reply["intent"], "WHY_IS_IT_LATE");
    assert!(reply["answer"].as_str().unwrap().contains("promised"));
    let received = script.received.lock().unwrap().clone();
    assert_eq!(received.last().unwrap(), question);

    // What ran, and what is reported, is what the model called: nothing more.
    let called = |reply: &Value| -> Vec<String> {
        let calls = reply["tool_calls"].as_array().unwrap();
        calls.iter().map(|call| call["name"].to_string()).collect()
    };
    assert_eq!(called(&reply), [r#""get_delay_analysis""#]);
    assert!(reply["facts"]["get_delay_analysis"].is_object());
    assert!(reply["facts"]["get_order_tracking"].is_null());
    assert!(reply["delay"].is_object() && reply["eta_seconds"].is_null());

    let both = ["get_order_tracking", "get_order_tracking", "issue_refund"];
    *script.reply.lock().unwrap() = Some(message("", &both));
    let reply = ask(&app, customer, question, &id).await;
    assert_eq!(called(&reply), [r#""get_order_tracking""#]);
    assert_eq!(reply["intent"], "WHERE_IS_MY_ORDER");
    assert!(reply["facts"]["get_order_tracking"].is_object());
    assert!(reply["facts"]["get_delay_analysis"].is_null());
    assert!(reply["eta_seconds"].is_number() && reply["delay"].is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_order_is_explained_to_the_customer_and_to_operations() {
    let app = TestApp::spawn(|s| s.delay.assign_sla_secs = 0).await;
    let actors = app.actors(0, 1, 1, 2).await;
    let customer = &actors.customers[0];
    let id = app
        .ready_order(customer, &actors.restaurants[0], None)
        .await;
    diesel::update(orders::table)
        .set(orders::promised_at.eq(Utc::now() - TimeDelta::minutes(5)))
        .execute(&mut *app.db().await)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(1100)).await;

    let reply = ask(&app, customer, "why is it late?", &id).await;
    assert_eq!(reply["intent"], "WHY_IS_IT_LATE");
    assert_eq!(reply["delay"]["is_late"], true);
    assert_eq!(reply["delay"]["reason"], "NO_RIDER_AVAILABLE");
    assert!(reply["delay"]["late_minutes"].as_i64().unwrap() >= 5);
    assert!(reply["answer"].as_str().unwrap().contains("no rider"));

    let report = app.get(DELAYS, &app.admin_token()).await.expect(200);
    assert_eq!(report["late_active"][0]["order_id"], id.as_str());
    assert_eq!(report["late_active"][0]["reason"], "NO_RIDER_AVAILABLE");
    app.get(DELAYS, &customer.token)
        .await
        .expect_error(403, "FORBIDDEN");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_delivery_keeps_its_reason() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(1, 1, 2, 2).await;
    let (customer, rider) = (&actors.customers[0], &actors.riders[0]);
    let mut delivered = Vec::new();
    for late in [true, false] {
        let id = app
            .ready_order(customer, &actors.restaurants[0], None)
            .await;
        let offer = app.offer_for(rider, &id, Duration::from_secs(5)).await;
        app.accept(rider, &offer).await.expect(200);
        app.set_status(&id, &rider.token, "PICKED_UP")
            .await
            .expect(200);
        if late {
            // The rider took the food an hour ago.
            diesel::update(orders::table)
                .set((
                    orders::promised_at.eq(Utc::now() - TimeDelta::minutes(30)),
                    orders::picked_up_at.eq(Utc::now() - TimeDelta::hours(1)),
                ))
                .execute(&mut *app.db().await)
                .await
                .unwrap();
        }
        let done = app
            .set_status(&id, &rider.token, "DELIVERED")
            .await
            .expect(200);
        delivered.push(done["delay_reason"].clone());
    }
    assert_eq!(delivered, [json!("RIDER_TRANSIT_DELAY"), Value::Null]);

    let report = app.get(DELAYS, &app.admin_token()).await.expect(200);
    assert_eq!(
        report["by_reason"],
        json!({"NONE": 1, "RIDER_TRANSIT_DELAY": 1})
    );
    for query in ["?since=yesterday", ""] {
        let path = format!("/api/admin/delays{query}");
        app.get(&path, &app.admin_token())
            .await
            .expect_error(400, "VALIDATION_FAILED");
    }
}
