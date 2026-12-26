//! A whole service per test: fresh database, private Redis prefix, real HTTP.
#![allow(dead_code)] // each test binary uses a different part
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::time::{Duration, Instant};

use diesel::prelude::*;
use diesel_async::{AsyncConnection, RunQueryDsl, SimpleAsyncConnection};
use pannier::{
    db::{Db, PgConn, schema},
    serve,
    settings::Settings,
    state::AppState,
};
use reqwest::{Client, Method, RequestBuilder, StatusCode};
use serde_json::{Value, json};
use tokio::net::TcpListener;

pub const NEAR: (f64, f64) = (12.9716, 77.5946);
/// A customer's door about a kilometre north of [`NEAR`], for orders whose place is beside
/// the point.
pub const DOOR: (f64, f64) = (12.9806, 77.5946);

/// [`DOOR`] as a request's `dropoff`.
pub fn door() -> Value {
    json!({"lat": DOOR.0, "lng": DOOR.1})
}

/// A database of its own for one test, removed when the test ends, passed or failed.
struct Database {
    server: String,
    name: String,
}

impl Database {
    async fn create() -> Self {
        let server = std::env::var("DATABASE_URL")
            .expect("DATABASE_URL must point at a server where databases can be created");
        let name = format!("test_{}", uuid::Uuid::now_v7().simple());
        let database = Self { server, name };
        database
            .run(format!("CREATE DATABASE {}", database.name))
            .await;
        database
    }

    /// Database-level statements, which the query builder does not cover.
    async fn run(&self, statement: String) {
        let mut conn = PgConn::establish(&self.server).await.unwrap();
        conn.batch_execute(&statement).await.unwrap();
    }

    fn url(&self) -> String {
        let (server, _) = self.server.rsplit_once('/').unwrap();
        format!("{server}/{}", self.name)
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        let drop = format!("DROP DATABASE {} WITH (FORCE)", self.name);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(self.run(drop));
            });
        });
    }
}

pub struct TestApp {
    pub base_url: String,
    pub http: Client,
    pub state: AppState,
    /// Dropped after the service has been told to stop.
    _database: Database,
}

impl Drop for TestApp {
    fn drop(&mut self) {
        self.state.cancel.cancel();
    }
}

#[derive(Debug, Clone)]
pub struct Actor {
    pub id: String,
    pub token: String,
}

pub struct Actors {
    pub riders: Vec<Actor>,
    pub restaurants: Vec<Actor>,
    pub customers: Vec<Actor>,
}

pub struct Reply {
    pub status: StatusCode,
    pub headers: reqwest::header::HeaderMap,
    pub body: Value,
}

impl Reply {
    #[track_caller]
    pub fn expect(self, status: u16) -> Value {
        assert_eq!(self.status.as_u16(), status, "{}", self.body);
        self.body
    }

    /// Asserts the status, the code, and that the body is exactly the public error shape.
    #[track_caller]
    pub fn expect_error(self, status: u16, code: &str) -> Value {
        assert_eq!(self.status.as_u16(), status, "{}", self.body);
        assert_eq!(self.body.as_object().unwrap().len(), 1, "{}", self.body);
        let error = self.body["error"].as_object().unwrap();
        assert_eq!(error["code"], code, "{error:?}");
        for key in ["type", "message", "request_id"] {
            let text = error[key].as_str().unwrap_or_default();
            assert!(!text.is_empty(), "missing {key} in {error:?}");
        }
        assert!(
            error
                .keys()
                .all(|k| ["type", "code", "message", "details", "request_id"]
                    .contains(&k.as_str()))
        );
        self.body["error"].clone()
    }
}

pub fn test_settings() -> Settings {
    let mut settings = Settings::defaults().unwrap();
    settings.redis.url = std::env::var("TEST_REDIS_URL")
        .expect("TEST_REDIS_URL must point at a Redis server")
        .into();
    settings.redis.pool_size = 2;
    settings.redis.key_prefix = format!("t{}:", uuid::Uuid::now_v7().simple());
    settings.auth.jwt_secret = "test-secret-test-secret-test-secret".into();
    settings.payments.webhook_secret = WEBHOOK_SECRET.into();
    settings.eval.enabled = true;
    settings.rate_limit.enabled = false;
    settings
}

impl TestApp {
    pub async fn spawn(tweak: impl FnOnce(&mut Settings)) -> Self {
        Self::spawn_with(tweak, |_| {}).await
    }

    /// `patch` may replace parts of the state before the server starts.
    pub async fn spawn_with(
        tweak: impl FnOnce(&mut Settings),
        patch: impl FnOnce(&mut AppState),
    ) -> Self {
        let mut settings = test_settings();
        tweak(&mut settings);
        let database = Database::create().await;
        settings.database.url = database.url().into();
        settings.database.max_connections = 10;
        settings.database.min_connections = 0;
        let db = Db::connect(&settings.database).await.unwrap();
        db.migrate().await.unwrap();
        let mut state = AppState::new(settings, db).await.unwrap();
        patch(&mut state);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(serve(state.clone(), listener));
        Self {
            base_url,
            http: Client::new(),
            state,
            _database: database,
        }
    }

    pub fn request(&self, method: Method, path: &str, token: Option<&str>) -> RequestBuilder {
        let request = self
            .http
            .request(method, format!("{}{path}", self.base_url));
        match token {
            Some(token) => request.bearer_auth(token),
            None => request,
        }
    }

    pub async fn send(&self, request: RequestBuilder) -> Reply {
        let response = request.send().await.unwrap();
        let (status, headers) = (response.status(), response.headers().clone());
        let text = response.text().await.unwrap();
        let body = serde_json::from_str(&text).unwrap_or(Value::String(text));
        Reply {
            status,
            headers,
            body,
        }
    }

    pub async fn get(&self, path: &str, token: &str) -> Reply {
        self.send(self.request(Method::GET, path, Some(token)))
            .await
    }

    pub async fn post(&self, path: &str, token: &str, body: Value) -> Reply {
        self.send(self.request(Method::POST, path, Some(token)).json(&body))
            .await
    }

    pub async fn actors(
        &self,
        riders: usize,
        restaurants: usize,
        customers: usize,
        capacity: i32,
    ) -> Actors {
        let request = self
            .request(Method::POST, "/api/eval/actors", None)
            .json(&json!({
                "riders": riders, "restaurants": restaurants, "customers": customers,
                "near": {"lat": NEAR.0, "lng": NEAR.1}, "rider_capacity": capacity,
            }));
        let body = self.send(request).await.expect(200);
        let list = |key: &str| {
            body[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| Actor {
                    id: a["id"].as_str().unwrap().to_owned(),
                    token: a["token"].as_str().unwrap().to_owned(),
                })
                .collect()
        };
        Actors {
            riders: list("riders"),
            restaurants: list("restaurants"),
            customers: list("customers"),
        }
    }
}

/// Polls until `check` returns a value; fails the test at the deadline.
pub async fn eventually<T, F: Future<Output = Option<T>>>(
    what: &str,
    within: Duration,
    mut check: impl FnMut() -> F,
) -> T {
    let deadline = Instant::now() + within;
    loop {
        if let Some(value) = check().await {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// `X-Signature` for a body, computed independently of the service's own code path.
pub fn sign_webhook(secret: &str, body: &str, t: i64) -> String {
    use hmac::{Hmac, KeyInit, Mac};
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(format!("{t}.{body}").as_bytes());
    format!("t={t},v1={}", hex::encode(mac.finalize().into_bytes()))
}

pub const WEBHOOK_SECRET: &str = "whsec_integration_test";

impl TestApp {
    pub async fn create_order(&self, customer: &Actor, restaurant: &Actor) -> Value {
        self.create_order_to(customer, restaurant, None).await
    }

    pub async fn create_order_to(
        &self,
        customer: &Actor,
        restaurant: &Actor,
        dropoff: Option<(f64, f64)>,
    ) -> Value {
        let (lat, lng) = dropoff.unwrap_or(DOOR);
        let body = json!({
            "restaurant_id": restaurant.id,
            "items": [{"name": "Roll", "qty": 2, "price": 120}],
            "dropoff": {"lat": lat, "lng": lng},
        });
        self.place(customer, body).await.expect(201)
    }

    /// Posts an order under a key of its own.
    pub async fn place(&self, customer: &Actor, body: Value) -> Reply {
        self.send(
            self.request(Method::POST, "/api/orders", Some(&customer.token))
                .header("Idempotency-Key", uuid::Uuid::now_v7().to_string())
                .json(&body),
        )
        .await
    }

    pub async fn webhook(&self, body: &str, signature: &str) -> Reply {
        self.send(
            self.request(Method::POST, "/api/payments/webhook", None)
                .header("X-Signature", signature)
                .body(body.to_owned()),
        )
        .await
    }

    /// Pays an order in full.
    pub async fn pay(&self, order: &Value) -> Value {
        let body = json!({
            "id": format!("evt_{}", uuid::Uuid::now_v7().simple()),
            "type": "payment.succeeded",
            "data": {"order_id": order["id"], "amount": order["total"]},
        })
        .to_string();
        let now = chrono::Utc::now().timestamp();
        self.webhook(&body, &sign_webhook(WEBHOOK_SECRET, &body, now))
            .await
            .expect(200)
    }

    pub async fn set_status(&self, order_id: &str, token: &str, status: &str) -> Reply {
        let path = format!("/api/orders/{order_id}/status");
        self.post(&path, token, json!({ "status": status })).await
    }

    /// Creates, pays and marks an order `READY`; returns its id.
    pub async fn ready_order(
        &self,
        customer: &Actor,
        restaurant: &Actor,
        dropoff: Option<(f64, f64)>,
    ) -> String {
        let order = self.create_order_to(customer, restaurant, dropoff).await;
        self.pay(&order).await;
        let id = order["id"].as_str().unwrap().to_owned();
        self.set_status(&id, &restaurant.token, "READY")
            .await
            .expect(200);
        id
    }

    pub async fn ping(&self, rider: &Actor, (lat, lng): (f64, f64)) -> Value {
        let path = format!("/api/riders/{}/location", rider.id);
        self.post(&path, &rider.token, json!({"lat": lat, "lng": lng}))
            .await
            .expect(200)
    }

    pub async fn rider(&self, rider: &Actor) -> Value {
        self.get(&format!("/api/riders/{}", rider.id), &rider.token)
            .await
            .expect(200)
    }

    /// A connection to the test's database, to look behind the API.
    pub async fn db(&self) -> impl std::ops::DerefMut<Target = PgConn> {
        self.state.db.conn().await.unwrap()
    }

    pub async fn count_events(&self, kind: &str) -> i64 {
        schema::order_events::table
            .filter(schema::order_events::kind.eq(kind))
            .count()
            .get_result(&mut *self.db().await)
            .await
            .unwrap()
    }

    pub async fn count_orders(&self) -> i64 {
        schema::orders::table
            .count()
            .get_result(&mut *self.db().await)
            .await
            .unwrap()
    }

    pub async fn count_payments(&self) -> i64 {
        schema::payments::table
            .count()
            .get_result(&mut *self.db().await)
            .await
            .unwrap()
    }
}

pub fn offset((lat, lng): (f64, f64), north: f64, east: f64) -> (f64, f64) {
    let moved = pannier::types::LatLng::new(lat, lng).offset_m(north, east);
    (moved.lat, moved.lng)
}

pub fn point(value: &Value) -> (f64, f64) {
    (
        value["lat"].as_f64().unwrap(),
        value["lng"].as_f64().unwrap(),
    )
}

impl TestApp {
    /// Where a restaurant hands out its orders.
    pub async fn kitchen(&self, restaurant: &Actor) -> (f64, f64) {
        let id: pannier::types::RestaurantId = restaurant.id.parse().unwrap();
        schema::restaurants::table
            .find(id)
            .select((schema::restaurants::lat, schema::restaurants::lng))
            .first(&mut *self.db().await)
            .await
            .unwrap()
    }

    pub async fn offers(&self, rider: &Actor) -> Vec<Value> {
        let path = format!("/api/riders/{}/offers", rider.id);
        let body = self.get(&path, &rider.token).await.expect(200);
        body["offers"].as_array().unwrap().clone()
    }

    pub async fn accept(&self, rider: &Actor, offer: &Value) -> Reply {
        let offer_id = offer["offer_id"].as_str().unwrap();
        let path = format!("/api/riders/{}/offers/{offer_id}/accept", rider.id);
        self.send(self.request(Method::POST, &path, Some(&rider.token)))
            .await
    }

    /// Waits until the rider holds an offer for this order.
    pub async fn offer_for(&self, rider: &Actor, order_id: &str, within: Duration) -> Value {
        eventually("an offer for the rider", within, || async {
            let offers = self.offers(rider).await;
            offers.into_iter().find(|o| o["order_id"] == order_id)
        })
        .await
    }
}

/// Reads `data:` payloads off a tracking stream.
pub struct Events {
    stream:
        std::pin::Pin<Box<dyn futures::Stream<Item = reqwest::Result<axum::body::Bytes>> + Send>>,
    buffer: String,
}

impl Events {
    /// The next event, or `None` when the server closed the stream.
    pub async fn next(&mut self) -> Option<Value> {
        use futures::StreamExt;
        loop {
            while let Some(end) = self.buffer.find("\n\n") {
                let block: String = self.buffer.drain(..end + 2).collect();
                assert!(!block.contains("event:"), "events must be unnamed: {block}");
                if let Some(data) = block.trim().strip_prefix("data:") {
                    return Some(serde_json::from_str(data).unwrap());
                }
            }
            let chunk = tokio::time::timeout(Duration::from_secs(5), self.stream.next())
                .await
                .expect("no event within 5 seconds")?;
            self.buffer
                .push_str(std::str::from_utf8(&chunk.unwrap()).unwrap());
        }
    }

    /// Skips to the next event of a type.
    pub async fn until(&mut self, kind: &str) -> Value {
        loop {
            let event = self.next().await.expect("the stream ended early");
            if event["type"] == kind {
                return event;
            }
        }
    }
}

impl TestApp {
    pub async fn track(&self, order_id: &str, token: &str) -> Events {
        let path = format!("/api/orders/{order_id}/track");
        let response = self
            .request(Method::GET, &path, Some(token))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        assert_eq!(response.headers()["x-accel-buffering"], "no");
        Events {
            stream: Box::pin(response.bytes_stream()),
            buffer: String::new(),
        }
    }

    pub fn admin_token(&self) -> String {
        use pannier::types::{AccountId, Role};
        self.state.jwt.issue(AccountId::new(), Role::Admin).unwrap()
    }
}
