#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

mod common;

use std::time::{Duration, Instant};

use common::TestApp;
use reqwest::Method;
use serde_json::Value;

const PATH: &str = "/api/admin/simulation";

#[tokio::test(flavor = "multi_thread")]
async fn an_admin_runs_one_simulation_at_a_time() {
    let app = TestApp::spawn(|_| {}).await;
    let admin = app.admin_token();
    let actors = app.actors(1, 0, 0, 2).await;
    let start = |token: &str| app.send(app.request(Method::POST, PATH, Some(token)));

    let rider = &actors.riders[0].token;
    start(rider).await.expect_error(403, "FORBIDDEN");
    app.get(PATH, rider).await.expect_error(403, "FORBIDDEN");
    assert_eq!(app.get(PATH, &admin).await.expect(200)["run"], Value::Null);

    let started = start(&admin).await.expect(202);
    assert_eq!(started["run"]["status"], "running");
    assert_eq!(started["run"]["orders"], 200);
    start(&admin).await.expect_error(409, "SIMULATION_RUNNING");

    // It really plays: orders are placed, taken and delivered through the API.
    let patience = Instant::now() + Duration::from_secs(120);
    loop {
        let run = app.get(PATH, &admin).await.expect(200)["run"].take();
        assert_eq!(run["status"], "running", "{run}");
        assert_eq!(run["violations"], 0, "{run}");
        if run["delivered"].as_u64().unwrap() > 0 {
            assert_eq!(run["riders"].as_array().unwrap().len(), 100);
            break;
        }
        assert!(Instant::now() < patience, "nothing was delivered: {run}");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn simulations_need_the_test_hooks() {
    let app = TestApp::spawn(|settings| settings.eval.enabled = false).await;
    app.get(PATH, &app.admin_token())
        .await
        .expect_error(404, "NOT_FOUND");
}
