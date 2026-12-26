#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use std::time::Duration;

use chrono::{TimeDelta, Utc};
use common::{NEAR, TestApp, eventually};
use pannier::types::{LatLng, RiderId};
use serde_json::json;

const HERE: LatLng = LatLng::new(NEAR.0, NEAR.1);
const ONLINE_FOR: Duration = Duration::from_secs(60);

#[tokio::test(flavor = "multi_thread")]
async fn a_silent_rider_goes_offline_and_a_ping_brings_them_back() {
    let app = TestApp::spawn(|s| {
        s.location.offline_after_secs = 1;
        s.location.sweep_interval_ms = 200;
    })
    .await;
    let rider = &app.actors(1, 0, 0, 2).await.riders[0];

    let reply = app.ping(rider, (12.98, 77.60)).await;
    assert_eq!(reply["status"], "online");
    let online = app.rider(rider).await;
    assert_eq!(online["status"], "online");
    assert!((online["location"]["lat"].as_f64().unwrap() - 12.98).abs() < 1e-4);
    assert!((online["location"]["lng"].as_f64().unwrap() - 77.60).abs() < 1e-4);

    eventually(
        "the sweeper drops the rider",
        Duration::from_secs(5),
        || async {
            let rider = app.rider(rider).await;
            (rider["status"] == "offline" && rider["location"].is_null()).then_some(())
        },
    )
    .await;

    app.ping(rider, NEAR).await;
    assert_eq!(app.rider(rider).await["status"], "online");
}

#[tokio::test(flavor = "multi_thread")]
async fn pings_sent_at_once_are_all_written_before_they_are_answered() {
    let app = TestApp::spawn(|_| {}).await;
    let redis = &app.state.redis;
    let riders: Vec<RiderId> = (0..300).map(|_| RiderId::new()).collect();
    let now = Utc::now();
    // Each rider pings twice at once; the batch writer must keep the later position.
    let pings = riders.iter().enumerate().map(|(index, &id)| async move {
        #[allow(clippy::cast_precision_loss)]
        let north = index as f64;
        redis
            .record_ping(id, HERE.offset_m(4000.0, 0.0), now)
            .await?;
        redis.record_ping(id, HERE.offset_m(north, 0.0), now).await
    });
    for written in futures::future::join_all(pings).await {
        written.unwrap();
    }

    // No waiting: an answered ping is already searchable.
    let found = redis
        .nearby_online(HERE, 1000.0, 1000, now, ONLINE_FOR)
        .await
        .unwrap();
    let ids: Vec<_> = found.riders.iter().map(|(id, _)| *id).collect();
    assert_eq!(
        ids, riders,
        "nearest first, which is the order they were made in"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn riders_report_only_their_own_valid_position() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(2, 0, 1, 2).await;
    let path = format!("/api/riders/{}/location", actors.riders[0].id);
    let body = json!({"lat": 1, "lng": 1});
    for other in [&actors.riders[1], &actors.customers[0]] {
        app.post(&path, &other.token, body.clone())
            .await
            .expect_error(403, "FORBIDDEN");
    }
    let error = app
        .post(&path, &actors.riders[0].token, json!({"lat": 91, "lng": 0}))
        .await
        .expect_error(400, "VALIDATION_FAILED");
    assert!(error["details"]["fields"]["lat"].is_array());
}

#[tokio::test(flavor = "multi_thread")]
async fn nearby_search_is_sorted_and_skips_stale_riders_without_the_sweeper() {
    let app = TestApp::spawn(|s| s.location.sweep_interval_ms = 3_600_000).await;
    let redis = &app.state.redis;
    let now = Utc::now();
    let [near, far, outside, stale] = [(); 4].map(|()| RiderId::new());
    let at = |north| HERE.offset_m(north, 0.0);
    redis
        .record_positions(
            &[(far, at(900.0)), (near, at(300.0)), (outside, at(6000.0))],
            now,
        )
        .await
        .unwrap();
    redis
        .record_positions(&[(stale, at(10.0))], now - TimeDelta::seconds(61))
        .await
        .unwrap();

    let found = redis
        .nearby_online(HERE, 5000.0, 50, now, ONLINE_FOR)
        .await
        .unwrap();
    let ids: Vec<_> = found.riders.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, [near, far]);
    assert!((found.riders[0].1 - 300.0).abs() < 5.0, "{found:?}");
}
