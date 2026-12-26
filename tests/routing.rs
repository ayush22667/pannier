#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use std::sync::{Arc, Mutex};

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, Uri, header::USER_AGENT},
};
use common::{Actors, TestApp, offset};
use serde_json::{Value, json};
use tokio::net::TcpListener;

/// Every leg takes this long, whatever the distance.
const LEG_SECS: i64 = 1_000;

/// The road every route follows, as GeoJSON has it: longitude first. It bends, so it cannot
/// be mistaken for the straight line between two stops.
const ROAD: [[f64; 2]; 3] = [[77.5946, 12.9716], [77.5990, 12.9720], [77.5992, 12.9760]];

/// A routing engine that answers as told and remembers what it was asked.
#[derive(Clone)]
struct Engine {
    answer: Arc<Mutex<Answer>>,
    asked: Arc<Mutex<Vec<String>>>,
    url: String,
}

#[derive(Clone, Copy)]
enum Answer {
    Legs,
    NoSegment,
    Broken,
}

impl Engine {
    async fn start(answer: Answer) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let engine = Self {
            answer: Arc::new(Mutex::new(answer)),
            asked: Arc::default(),
            url: format!("http://{}", listener.local_addr().unwrap()),
        };
        let router = Router::new().fallback(route).with_state(engine.clone());
        tokio::spawn(async move { axum::serve(listener, router).await });
        engine
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

async fn route(
    State(engine): State<Engine>,
    headers: HeaderMap,
    uri: Uri,
) -> (StatusCode, Json<Value>) {
    if !headers.contains_key(USER_AGENT) {
        return (StatusCode::FORBIDDEN, Json(json!("who are you?")));
    }
    if !uri
        .query()
        .is_some_and(|q| q.contains("access_token=pk.test"))
    {
        let refusal = json!({"code": "Not Authorized - Invalid Token"});
        return (StatusCode::UNAUTHORIZED, Json(refusal));
    }
    engine.asked.lock().unwrap().push(uri.to_string());
    let answer = *engine.answer.lock().unwrap();
    match answer {
        Answer::Legs => {
            let legs = uri.path().matches(';').count();
            let legs = vec![json!({"duration": LEG_SECS, "distance": 1}); legs];
            let mut route = json!({"legs": legs});
            // The road's shape comes only when it is asked for, as with the real engine.
            if uri.query().is_some_and(|q| q.contains("overview=full")) {
                route["geometry"] = json!({"type": "LineString", "coordinates": ROAD});
            }
            (
                StatusCode::OK,
                Json(json!({"code": "Ok", "routes": [route]})),
            )
        }
        Answer::NoSegment => {
            let refusal = json!({"code": "NoSegment", "message": "no road near"});
            (StatusCode::BAD_REQUEST, Json(refusal))
        }
        Answer::Broken => (StatusCode::BAD_GATEWAY, Json(json!("down"))),
    }
}

async fn spawn(engine: &Engine) -> (TestApp, Actors) {
    let url = engine.url.clone();
    let app = TestApp::spawn(|s| {
        s.routing.base_url = url;
        s.routing.mapbox_token = "pk.test".into();
    })
    .await;
    let actors = app.actors(1, 1, 1, 2).await;
    (app, actors)
}

async fn place(app: &TestApp, actors: &Actors, metres_away: f64) -> Value {
    let restaurant = &actors.restaurants[0];
    let door = offset(app.kitchen(restaurant).await, metres_away, 0.0);
    app.create_order_to(&actors.customers[0], restaurant, Some(door))
        .await
}

#[tokio::test(flavor = "multi_thread")]
async fn road_times_drive_the_eta_and_the_promise_and_are_cached() {
    let engine = Engine::start(Answer::Legs).await;
    let (app, actors) = spawn(&engine).await;
    let order = place(&app, &actors, 500.0).await;

    let eta = &app.state.settings.eta;
    let fixed = i64::from(eta.prep_secs + eta.pickup_dwell_secs);
    assert_eq!(order["eta_seconds"], fixed + LEG_SECS);
    assert_eq!(order["eta_source"], "road");
    let time = |key: &str| {
        let text = order[key].as_str().unwrap();
        chrono::DateTime::parse_from_rfc3339(text).unwrap()
    };
    let promised = (time("promised_at") - time("placed_at")).num_seconds();
    assert!((promised - fixed - LEG_SECS).abs() <= 2, "{promised}");

    let path = format!("/api/orders/{}", order["id"].as_str().unwrap());
    app.get(&path, &actors.customers[0].token).await.expect(200);
    let asked = engine.asked();
    assert_eq!(asked.len(), 1, "the same ride is asked once: {asked:?}");
    let expected = "/directions/v5/mapbox/driving-traffic/77.";
    assert!(asked[0].starts_with(expected), "{asked:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failing_engine_is_left_alone_and_orders_still_get_an_eta() {
    let engine = Engine::start(Answer::Broken).await;
    let (app, actors) = spawn(&engine).await;
    for metres in [500.0, 900.0] {
        let order = place(&app, &actors, metres).await;
        assert!(order["eta_seconds"].is_number());
        assert_eq!(order["eta_source"], "straight_line");
    }
    assert_eq!(engine.asked().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn points_off_the_map_do_not_switch_the_engine_off() {
    let engine = Engine::start(Answer::NoSegment).await;
    let (app, actors) = spawn(&engine).await;
    let order = place(&app, &actors, 500.0).await;
    assert_eq!(order["eta_source"], "straight_line");

    *engine.answer.lock().unwrap() = Answer::Legs;
    let order = place(&app, &actors, 900.0).await;
    assert_eq!(order["eta_source"], "road");
}

#[tokio::test(flavor = "multi_thread")]
async fn without_an_engine_the_straight_line_is_used() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(0, 1, 1, 2).await;
    let order = place(&app, &actors, 500.0).await;
    assert_eq!(order["eta_source"], "straight_line");

    // The line to draw then only joins the restaurant and the door.
    let path = format!("/api/orders/{}/route", order["id"].as_str().unwrap());
    let line = app.get(&path, &actors.customers[0].token).await.expect(200);
    assert_eq!(line["source"], "straight_line");
    assert_eq!(line["points"], json!([order["pickup"], order["dropoff"]]));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_line_to_draw_follows_the_road_and_is_cached() {
    let engine = Engine::start(Answer::Legs).await;
    let (app, actors) = spawn(&engine).await;
    let order = place(&app, &actors, 500.0).await;
    let customer = &actors.customers[0].token;
    let path = format!("/api/orders/{}/route", order["id"].as_str().unwrap());
    let asked_for_times = engine.asked().len();

    let line = app.get(&path, customer).await.expect(200);
    assert_eq!(line["source"], "road");
    let road: Vec<Value> = ROAD
        .iter()
        .map(|[lng, lat]| json!({"lat": lat, "lng": lng}))
        .collect();
    assert_eq!(line["points"], json!(road));

    // Asked once for the shape, however often the map is drawn.
    assert_eq!(app.get(&path, customer).await.expect(200), line);
    let asked = engine.asked();
    assert_eq!(asked.len(), asked_for_times + 1, "{asked:?}");
    assert!(asked[asked_for_times].contains("geometries=geojson"));

    // Only the order's parties get its route.
    app.get(&path, &actors.riders[0].token)
        .await
        .expect_error(404, "ORDER_NOT_FOUND");

    // A cancelled order has nothing left to drive.
    let cancel = json!({"status": "CANCELLED"});
    let status = format!("/api/orders/{}/status", order["id"].as_str().unwrap());
    app.post(&status, customer, cancel).await.expect(200);
    let line = app.get(&path, customer).await.expect(200);
    assert_eq!(line["points"], json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failing_engine_still_gives_a_line_to_draw() {
    let engine = Engine::start(Answer::Broken).await;
    let (app, actors) = spawn(&engine).await;
    let order = place(&app, &actors, 500.0).await;
    let path = format!("/api/orders/{}/route", order["id"].as_str().unwrap());
    let line = app.get(&path, &actors.customers[0].token).await.expect(200);
    assert_eq!(line["source"], "straight_line");
    assert_eq!(line["points"].as_array().unwrap().len(), 2);
}
