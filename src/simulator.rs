//! Drives a running service with riders, restaurants and customers, and referees the result.
//!
//! It talks to the service over HTTP only, whether started by the `simulator` binary or by an
//! admin through the API.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use clap::Parser;
use hmac::{Hmac, KeyInit, Mac};
use reqwest::{Client, Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    task::JoinSet,
    time::{MissedTickBehavior, interval, sleep, timeout},
};
use utoipa::ToSchema;
use uuid::Uuid;

use self::roads::Roads;
use crate::types::{LatLng, OfferId, OrderId};

pub mod roads;

const RESTAURANT_READY_AFTER: Duration = Duration::from_millis(300);
const TRANSPORT_RETRIES: u32 = 3;
const STREAM_TIMEOUT: Duration = Duration::from_secs(3600);

pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

#[derive(Clone, Parser)]
pub struct Args {
    #[arg(long, default_value = "http://localhost:8080")]
    pub base_url: String,
    #[arg(long, default_value_t = 200)]
    pub orders: usize,
    #[arg(long, default_value_t = 100)]
    pub riders: usize,
    #[arg(long, default_value_t = 10)]
    restaurants: usize,
    #[arg(long, default_value_t = 50)]
    customers: usize,
    #[arg(long, default_value_t = 2)]
    capacity: usize,
    /// Orders are spread evenly over this time.
    #[arg(long, default_value_t = 120)]
    pub duration_secs: u64,
    /// `lat,lng`
    #[arg(long, default_value = "12.9716,77.5946", value_parser = parse_point)]
    pub near: LatLng,
    /// The secret the service under test was started with.
    #[arg(
        long,
        env = "PANNIER__PAYMENTS__WEBHOOK_SECRET",
        hide_env_values = true
    )]
    webhook_secret: String,
    #[arg(long, default_value_t = 5000)]
    ping_ms: u64,
    #[arg(long, default_value_t = 1000)]
    poll_ms: u64,
    /// Chance that a rider accepts an offer; the others are left to time out.
    #[arg(long, default_value_t = 0.9)]
    accept_rate: f64,
    #[arg(long, default_value_t = 40.0)]
    speed_mps: f64,
    /// Time allowed after the last order for deliveries to finish.
    #[arg(long, default_value_t = 180)]
    drain_secs: u64,
    /// How many orders are also followed on their tracking stream.
    #[arg(long, default_value_t = 50)]
    pub streams: usize,
}

impl Args {
    /// The defaults of the command line.
    pub fn defaults(base_url: &str, webhook_secret: &str) -> Result<Self, clap::Error> {
        Self::try_parse_from([
            "simulator".to_owned(),
            format!("--base-url={base_url}"),
            format!("--webhook-secret={webhook_secret}"),
        ])
    }
}

fn parse_point(text: &str) -> Result<LatLng, String> {
    let (lat, lng) = text.split_once(',').ok_or("expected lat,lng")?;
    let number = |part: &str| {
        part.trim()
            .parse()
            .map_err(|_| format!("bad number {part}"))
    };
    Ok(LatLng::new(number(lat)?, number(lng)?))
}

#[derive(Clone, Deserialize)]
struct Actor {
    id: String,
    token: String,
}

#[derive(Deserialize)]
struct Actors {
    riders: Vec<Actor>,
    restaurants: Vec<Actor>,
    customers: Vec<Actor>,
}

#[derive(Default)]
struct Counters {
    created: AtomicU64,
    paid: AtomicU64,
    ready: AtomicU64,
    delivered: AtomicU64,
    accepted: AtomicU64,
    accept_conflicts: AtomicU64,
    ignored_offers: AtomicU64,
    server_errors: AtomicU64,
    transport_errors: AtomicU64,
    streams: AtomicU64,
    stream_events: AtomicU64,
}

/// What was timed along the way, in milliseconds.
#[derive(Default)]
struct Timings {
    /// Every request, from sending it to having read the reply.
    requests: Vec<f64>,
    /// From a rider sending a ping to a customer's stream showing that position.
    ping_to_stream: Vec<f64>,
    /// Each rider's latest ping and when it was sent.
    last_ping: HashMap<String, (LatLng, Instant)>,
}

fn bump(counter: &AtomicU64) {
    counter.fetch_add(1, Ordering::Relaxed);
}

/// What the simulator itself witnessed, independent of what the service claims.
#[derive(Default)]
struct Ledger {
    orders: Vec<(OrderId, Actor)>,
    riders_of: HashMap<OrderId, Vec<String>>,
    violations: Vec<String>,
    unexpected: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Doing {
    Waiting,
    ToRestaurant,
    ToCustomer,
}

/// A rider as somebody watching the city would see them.
#[derive(Clone, Serialize, ToSchema)]
pub struct SeenRider {
    pub id: String,
    pub location: LatLng,
    pub doing: Doing,
    /// The way to the restaurant or door they are riding to, which is the last point. Empty
    /// while they wait.
    pub ahead: Vec<LatLng>,
}

/// One simulation.
pub struct World {
    pub args: Args,
    /// Where the restaurants are.
    pub kitchens: Vec<LatLng>,
    /// The streets, when the simulation plays where they are known. Elsewhere riders head
    /// straight for their stops.
    roads: Option<Roads>,
    seen: Mutex<BTreeMap<String, SeenRider>>,
    http: Client,
    counters: Counters,
    ledger: Mutex<Ledger>,
    timings: Mutex<Timings>,
    finished: AtomicBool,
}

struct Reply {
    status: StatusCode,
    body: Value,
}

/// How far a simulation has come.
pub struct Progress {
    pub created: u64,
    pub paid: u64,
    pub ready: u64,
    pub accepted: u64,
    pub delivered: u64,
    pub server_errors: u64,
    /// Orders with two riders, riders over capacity, and disagreements with the service.
    pub violations: usize,
    pub riders: Vec<SeenRider>,
}

pub struct Outcome {
    /// No violation, and no 5xx.
    pub passed: bool,
    /// Seconds each order waited between `READY` and its rider, ascending.
    pub waits: Vec<f64>,
    /// Everything measured, as lines of text.
    pub report: String,
}

impl World {
    pub fn new(args: Args) -> Result<Arc<Self>, BoxError> {
        let roads = Roads::around(args.near)?;
        Ok(Arc::new(Self {
            kitchens: (0..args.restaurants)
                .map(|_| place(roads.as_ref(), args.near, RESTAURANT_SPREAD_M))
                .collect(),
            roads,
            seen: Mutex::default(),
            http: Client::builder().timeout(Duration::from_secs(20)).build()?,
            counters: Counters::default(),
            ledger: Mutex::default(),
            timings: Mutex::default(),
            finished: AtomicBool::new(false),
            args,
        }))
    }

    pub fn progress(&self) -> Progress {
        let read = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        let violations = self.ledger().violations.len();
        Progress {
            created: read(&self.counters.created),
            paid: read(&self.counters.paid),
            ready: read(&self.counters.ready),
            accepted: read(&self.counters.accepted),
            delivered: read(&self.counters.delivered),
            server_errors: read(&self.counters.server_errors),
            violations,
            riders: self.seen().values().cloned().collect(),
        }
    }

    fn seen(&self) -> MutexGuard<'_, BTreeMap<String, SeenRider>> {
        self.seen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes riders and streams wind down.
    pub fn stop(&self) {
        self.finished.store(true, Ordering::Relaxed);
    }

    fn ledger(&self) -> MutexGuard<'_, Ledger> {
        self.ledger.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn timings(&self) -> MutexGuard<'_, Timings> {
        self.timings.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn timed(&self, sent: Instant) {
        let took = sent.elapsed().as_secs_f64() * 1000.0;
        self.timings().requests.push(took);
    }

    /// Sends a request, retrying connection failures; every call made here is safe to repeat.
    async fn call(
        &self,
        method: Method,
        path: &str,
        token: &str,
        key: Option<&str>,
        body: Option<&Value>,
    ) -> Option<Reply> {
        for attempt in 1..=TRANSPORT_RETRIES {
            let url = format!("{}{path}", self.args.base_url);
            let mut request = self.http.request(method.clone(), url).bearer_auth(token);
            if let Some(key) = key {
                request = request.header("Idempotency-Key", key);
            }
            if let Some(body) = body {
                request = request.json(body);
            }
            let sent = Instant::now();
            match request.send().await {
                Ok(response) => {
                    let reply = self.read(path, response).await;
                    self.timed(sent);
                    return Some(reply);
                }
                Err(_) => {
                    bump(&self.counters.transport_errors);
                    sleep(Duration::from_millis(200) * attempt).await;
                }
            }
        }
        None
    }

    async fn read(&self, path: &str, response: reqwest::Response) -> Reply {
        let status = response.status();
        let body: Value = response.json().await.unwrap_or_default();
        if status.is_server_error() {
            bump(&self.counters.server_errors);
        }
        if !status.is_success() {
            let code = body
                .pointer("/error/code")
                .and_then(Value::as_str)
                .unwrap_or("?");
            let route: String = path
                .split('/')
                .map(|part| if part.contains('_') { "{id}" } else { part })
                .collect::<Vec<_>>()
                .join("/");
            *self
                .ledger()
                .unexpected
                .entry(format!("{} {code} {route}", status.as_u16()))
                .or_default() += 1;
        }
        Reply { status, body }
    }

    async fn pay(&self, order_id: OrderId, total: &Value) -> bool {
        let body = json!({
            "id": format!("evt_{}", Uuid::now_v7().simple()),
            "type": "payment.succeeded",
            "data": {"order_id": order_id, "amount": total},
        })
        .to_string();
        let t = chrono::Utc::now().timestamp();
        let Ok(mut mac) = Hmac::<sha2::Sha256>::new_from_slice(self.args.webhook_secret.as_bytes())
        else {
            return false;
        };
        mac.update(format!("{t}.{body}").as_bytes());
        let signature = hex::encode(mac.finalize().into_bytes());
        for _ in 0..TRANSPORT_RETRIES {
            let started = Instant::now();
            let sent = self
                .http
                .post(format!("{}/api/payments/webhook", self.args.base_url))
                .header("X-Signature", format!("t={t},v1={signature}"))
                .header("Content-Type", "application/json")
                .body(body.clone())
                .send()
                .await;
            match sent {
                Ok(response) => {
                    let reply = self.read("/api/payments/webhook", response).await;
                    self.timed(started);
                    // A 409 after a lost reply means the first attempt was applied.
                    return reply.status.is_success() || reply.status == StatusCode::CONFLICT;
                }
                Err(_) => bump(&self.counters.transport_errors),
            }
        }
        false
    }

    async fn set_status(&self, order: OrderId, token: &str, status: &str) -> bool {
        let path = format!("/api/orders/{order}/status");
        let body = json!({ "status": status });
        self.call(Method::POST, &path, token, None, Some(&body))
            .await
            .is_some_and(|reply| {
                // Refused because the order already has this status: an earlier attempt
                // whose reply was lost went through.
                let already = reply.body.pointer("/error/details/from");
                reply.status.is_success() || already.and_then(Value::as_str) == Some(status)
            })
    }
}

/// How far from the centre customers live, at most.
const CUSTOMER_SPREAD_M: f64 = 1_500.0;
const RESTAURANT_SPREAD_M: f64 = 1_200.0;
const RIDER_SPREAD_M: f64 = 1_000.0;
/// How far riders without orders stroll, and how fast compared to a delivery.
const STROLL_M: f64 = 300.0;
const STROLL_PACE: f64 = 0.2;

/// Uniform over the disc around `near`.
fn scatter(near: LatLng, spread_m: f64) -> LatLng {
    let distance = spread_m * rand::random::<f64>().sqrt();
    let (sin, cos) = (rand::random::<f64>() * std::f64::consts::TAU).sin_cos();
    near.offset_m(distance * cos, distance * sin)
}

/// Somewhere around `near`, beside a street if they are known.
fn place(roads: Option<&Roads>, near: LatLng, spread_m: f64) -> LatLng {
    let at = scatter(near, spread_m);
    roads.map_or(at, |roads| roads.snap(at))
}

/// One order, from the customer's tap until the restaurant has it ready.
async fn place_order(world: Arc<World>, customer: Actor, door: LatLng, restaurant: Actor) {
    let key = Uuid::now_v7().to_string();
    let body = json!({
        "restaurant_id": restaurant.id,
        "items": [{"name": "Paneer Roll", "qty": rand::random_range(1..=3), "price": 120}],
        "dropoff": door,
    });
    let Some(reply) = world
        .call(
            Method::POST,
            "/api/orders",
            &customer.token,
            Some(&key),
            Some(&body),
        )
        .await
        .filter(|reply| reply.status.is_success())
    else {
        return;
    };
    let id = reply.body.get("id").and_then(Value::as_str);
    let (Some(id), Some(total)) = (id.and_then(|id| id.parse().ok()), reply.body.get("total"))
    else {
        return;
    };
    let earlier = world.counters.created.fetch_add(1, Ordering::Relaxed);
    if usize::try_from(earlier).is_ok_and(|earlier| earlier < world.args.streams) {
        tokio::spawn(watch(Arc::clone(&world), id, customer.token.clone()));
    }
    world.ledger().orders.push((id, customer));

    if !world.pay(id, total).await {
        return;
    }
    bump(&world.counters.paid);
    sleep(RESTAURANT_READY_AFTER).await;
    if world.set_status(id, &restaurant.token, "READY").await {
        bump(&world.counters.ready);
    }
}

/// Follows one order's tracking stream as its customer would, until it closes.
async fn watch(world: Arc<World>, order: OrderId, token: String) {
    let url = format!("{}/api/orders/{order}/track", world.args.base_url);
    let request = world.http.get(url).bearer_auth(token);
    // The client's own timeout would cut a healthy stream.
    let Ok(mut response) = request.timeout(STREAM_TIMEOUT).send().await else {
        bump(&world.counters.transport_errors);
        return;
    };
    if !response.status().is_success() {
        world.read("/api/orders/{id}/track", response).await;
        return;
    }
    bump(&world.counters.streams);
    let mut unread = Vec::new();
    while !world.finished.load(Ordering::Relaxed) {
        let chunk = match timeout(Duration::from_secs(1), response.chunk()).await {
            Ok(Ok(Some(chunk))) => chunk,
            // Closed after the last status, or cut.
            Ok(Ok(None) | Err(_)) => return,
            Err(_) => continue,
        };
        unread.extend_from_slice(&chunk);
        while let Some(end) = unread.windows(2).position(|pair| pair == b"\n\n") {
            let block: Vec<u8> = unread.drain(..end + 2).collect();
            let text = String::from_utf8_lossy(&block);
            let data = text.lines().find_map(|line| line.strip_prefix("data:"));
            if let Some(event) = data.and_then(|data| serde_json::from_str(data).ok()) {
                world.saw(&event);
            }
        }
    }
}

#[derive(Deserialize)]
struct StreamEvent {
    #[serde(rename = "type")]
    kind: String,
    rider_id: Option<String>,
    location: Option<LatLng>,
}

impl World {
    fn saw(&self, event: &StreamEvent) {
        bump(&self.counters.stream_events);
        let (Some(rider), Some(shown)) = (&event.rider_id, event.location) else {
            return;
        };
        if event.kind != "location" {
            return;
        }
        let mut timings = self.timings();
        // An older position on the stream says nothing about the latest ping.
        if let Some(&(at, sent)) = timings.last_ping.get(rider)
            && at.haversine_m(shown) < 0.01
        {
            let took = sent.elapsed().as_secs_f64() * 1000.0;
            timings.ping_to_stream.push(took);
        }
    }
}

struct Job {
    order: OrderId,
    pickup: LatLng,
    dropoff: LatLng,
    picked_up: bool,
}

/// The way to one stop, and what happens there.
struct Leg {
    order: OrderId,
    is_pickup: bool,
    /// Every corner still ahead, ending at the stop. Empty once the rider is there.
    ahead: VecDeque<LatLng>,
}

/// The stops for `jobs` as the service plans them: always the nearest one next, where a door
/// becomes available once its food is picked up.
fn plan(roads: Option<&Roads>, start: LatLng, jobs: &[Job]) -> VecDeque<Leg> {
    let mut open: Vec<(OrderId, LatLng, Option<LatLng>)> = jobs
        .iter()
        .map(|job| {
            if job.picked_up {
                (job.order, job.dropoff, None)
            } else {
                (job.order, job.pickup, Some(job.dropoff))
            }
        })
        .collect();
    let mut legs = VecDeque::with_capacity(jobs.len() * 2);
    let mut here = start;
    while let Some(nearest) = (0..open.len()).min_by(|&a, &b| {
        let away = |index: usize| {
            open.get(index)
                .map_or(f64::MAX, |stop| here.haversine_m(stop.1))
        };
        away(a).total_cmp(&away(b))
    }) {
        let (order, at, then) = open.swap_remove(nearest);
        legs.push_back(Leg {
            order,
            is_pickup: then.is_some(),
            ahead: way(roads, here, at),
        });
        here = at;
        if let Some(door) = then {
            open.push((order, door, None));
        }
    }
    legs
}

fn way(roads: Option<&Roads>, from: LatLng, to: LatLng) -> VecDeque<LatLng> {
    roads
        .map_or_else(|| vec![to], |roads| roads.way(from, to))
        .into()
}

/// Travels `metres` from `at`, turning at every corner and dropping the ones passed.
fn advance(mut at: LatLng, ahead: &mut VecDeque<LatLng>, mut metres: f64) -> LatLng {
    while let Some(&corner) = ahead.front() {
        let left = at.haversine_m(corner);
        if left > metres {
            let share = metres / left;
            return LatLng::new(
                at.lat + (corner.lat - at.lat) * share,
                at.lng + (corner.lng - at.lng) * share,
            );
        }
        at = corner;
        metres -= left;
        ahead.pop_front();
    }
    at
}

struct Rider {
    world: Arc<World>,
    me: Actor,
    at: LatLng,
    jobs: Vec<Job>,
    legs: VecDeque<Leg>,
    /// Where a rider without orders is strolling.
    stroll: VecDeque<LatLng>,
    /// Offers this rider decided to let lapse.
    ignored: Vec<OfferId>,
}

impl Rider {
    async fn work(mut self) {
        let args = &self.world.args;
        let mut ping = interval(Duration::from_millis(args.ping_ms));
        let mut poll = interval(Duration::from_millis(args.poll_ms));
        let mut step = interval(Duration::from_millis(500));
        for ticks in [&mut ping, &mut poll, &mut step] {
            ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        }
        // Riders do not act in lockstep.
        sleep(Duration::from_millis(rand::random_range(
            0..args.poll_ms.max(1),
        )))
        .await;
        let mut moved_at = Instant::now();
        while !self.world.finished.load(Ordering::Relaxed) {
            tokio::select! {
                _ = ping.tick() => self.ping().await,
                _ = poll.tick() => self.answer_offers().await,
                _ = step.tick() => {
                    let elapsed = moved_at.elapsed().as_secs_f64();
                    moved_at = Instant::now();
                    self.ride(elapsed).await;
                    self.show();
                }
            }
        }
    }

    fn show(&self) {
        let (doing, ahead) = match self.legs.front() {
            None => (Doing::Waiting, Vec::new()),
            Some(leg) => (
                if leg.is_pickup {
                    Doing::ToRestaurant
                } else {
                    Doing::ToCustomer
                },
                leg.ahead.iter().copied().collect(),
            ),
        };
        let id = self.me.id.clone();
        let rider = SeenRider {
            id: id.clone(),
            location: self.at,
            doing,
            ahead,
        };
        self.world.seen().insert(id, rider);
    }

    async fn ping(&self) {
        let path = format!("/api/riders/{}/location", self.me.id);
        let body = json!({"lat": self.at.lat, "lng": self.at.lng});
        let sent = (self.at, Instant::now());
        self.world
            .timings()
            .last_ping
            .insert(self.me.id.clone(), sent);
        self.world
            .call(Method::POST, &path, &self.me.token, None, Some(&body))
            .await;
    }

    async fn answer_offers(&mut self) {
        let path = format!("/api/riders/{}/offers", self.me.id);
        let reply = self
            .world
            .call(Method::GET, &path, &self.me.token, None, None)
            .await;
        let Some(offers) = reply.and_then(|reply| {
            #[derive(Deserialize)]
            struct Offers {
                offers: Vec<Offer>,
            }
            serde_json::from_value::<Offers>(reply.body).ok()
        }) else {
            return;
        };
        for offer in offers.offers {
            if self.ignored.contains(&offer.offer_id) {
                continue;
            }
            if !rand::random_bool(self.world.args.accept_rate.clamp(0.0, 1.0)) {
                self.ignored.push(offer.offer_id);
                bump(&self.world.counters.ignored_offers);
                continue;
            }
            self.accept(offer).await;
        }
    }

    async fn accept(&mut self, offer: Offer) {
        let path = format!(
            "/api/riders/{}/offers/{}/accept",
            self.me.id, offer.offer_id
        );
        let Some(reply) = self
            .world
            .call(Method::POST, &path, &self.me.token, None, None)
            .await
        else {
            return;
        };
        if !reply.status.is_success() {
            if reply.status == StatusCode::CONFLICT {
                bump(&self.world.counters.accept_conflicts);
            }
            return;
        }
        bump(&self.world.counters.accepted);
        self.jobs.push(Job {
            order: offer.order_id,
            pickup: offer.pickup,
            dropoff: offer.dropoff,
            picked_up: false,
        });

        {
            let mut ledger = self.world.ledger();
            let riders = ledger.riders_of.entry(offer.order_id).or_default();
            riders.push(self.me.id.clone());
            if riders.len() > 1 {
                let problem = format!("order {} accepted by {riders:?}", offer.order_id);
                ledger.violations.push(problem);
            }
            if self.jobs.len() > self.world.args.capacity {
                let problem = format!("rider {} carries {} orders", self.me.id, self.jobs.len());
                ledger.violations.push(problem);
            }
        }
        self.legs = plan(self.world.roads.as_ref(), self.at, &self.jobs);
        self.stroll.clear();
    }

    /// Moves along the way to the next stop, or strolls.
    async fn ride(&mut self, elapsed: f64) {
        let reach = self.world.args.speed_mps * elapsed;
        let Some(leg) = self.legs.front_mut() else {
            if self.stroll.is_empty() {
                let roads = self.world.roads.as_ref();
                let to = place(roads, self.at, STROLL_M);
                self.stroll = way(roads, self.at, to);
            }
            self.at = advance(self.at, &mut self.stroll, reach * STROLL_PACE);
            return;
        };
        self.at = advance(self.at, &mut leg.ahead, reach);
        if !leg.ahead.is_empty() {
            return;
        }
        let (order, is_pickup) = (leg.order, leg.is_pickup);
        let status = if is_pickup { "PICKED_UP" } else { "DELIVERED" };
        // Reports being at the stop, from where the next stretch was already routed.
        self.ping().await;
        if !self.world.set_status(order, &self.me.token, status).await {
            return;
        }
        self.legs.pop_front();
        if is_pickup {
            for job in self.jobs.iter_mut().filter(|job| job.order == order) {
                job.picked_up = true;
            }
        } else {
            self.jobs.retain(|job| job.order != order);
            bump(&self.world.counters.delivered);
        }
    }
}

#[derive(Deserialize)]
struct Offer {
    offer_id: OfferId,
    order_id: OrderId,
    pickup: LatLng,
    dropoff: LatLng,
}

/// Compares the service's final word on every order with what the riders saw. Returns the
/// seconds each order waited between `READY` and its rider.
async fn audit(world: &World) -> Vec<f64> {
    let orders = world.ledger().orders.clone();
    let mut waits = Vec::with_capacity(orders.len());
    for (id, customer) in orders {
        let path = format!("/api/orders/{id}");
        let Some(reply) = world
            .call(Method::GET, &path, &customer.token, None, None)
            .await
            .filter(|reply| reply.status.is_success())
        else {
            continue;
        };
        let field = |name: &str| reply.body.get(name).and_then(Value::as_str);
        let claimed: Option<String> = field("rider_id").map(str::to_owned);
        let mut ledger = world.ledger();
        let witnessed = ledger.riders_of.get(&id).and_then(|r| r.last()).cloned();
        if claimed != witnessed {
            let problem = format!("order {id}: service says {claimed:?}, riders say {witnessed:?}");
            ledger.violations.push(problem);
        }
        drop(ledger);
        let time =
            |name: &str| field(name).and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok());
        if let (Some(ready), Some(assigned)) = (time("ready_at"), time("assigned_at")) {
            waits.push((assigned - ready).as_seconds_f64());
        }
    }
    waits.sort_by(f64::total_cmp);
    waits
}

pub fn percentile(sorted: &[f64], percent: usize) -> f64 {
    let rank = (sorted.len() * percent).div_ceil(100).max(1) - 1;
    sorted.get(rank).copied().unwrap_or(f64::NAN)
}

fn conclude(world: &World, waits: Vec<f64>) -> Outcome {
    let counters = &world.counters;
    let read = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
    let mut lines = vec![
        format!("orders created      {}", read(&counters.created)),
        format!("orders paid         {}", read(&counters.paid)),
        format!("orders ready        {}", read(&counters.ready)),
        format!("orders assigned     {}", waits.len()),
        format!("orders delivered    {}", read(&counters.delivered)),
        format!("accepts 200         {}", read(&counters.accepted)),
        format!("accepts 409         {}", read(&counters.accept_conflicts)),
        format!("offers ignored      {}", read(&counters.ignored_offers)),
        format!(
            "ready -> assigned   p50 {:.2}s  p95 {:.2}s  p99 {:.2}s  max {:.2}s",
            percentile(&waits, 50),
            percentile(&waits, 95),
            percentile(&waits, 99),
            percentile(&waits, 100)
        ),
    ];
    let mut timings = world.timings();
    let timings = &mut *timings;
    for (what, millis) in [
        ("request latency ", &mut timings.requests),
        ("ping -> stream  ", &mut timings.ping_to_stream),
    ] {
        millis.sort_by(f64::total_cmp);
        lines.push(format!(
            "{what}    p50 {:.0}ms  p95 {:.0}ms  p99 {:.0}ms  ({} samples)",
            percentile(millis, 50),
            percentile(millis, 95),
            percentile(millis, 99),
            millis.len()
        ));
    }
    lines.push(format!(
        "tracking streams    {} opened, {} events",
        read(&counters.streams),
        read(&counters.stream_events)
    ));
    lines.push(format!(
        "transport errors    {}",
        read(&counters.transport_errors)
    ));
    lines.push(format!(
        "http 5xx            {}",
        read(&counters.server_errors)
    ));
    let ledger = world.ledger();
    for (what, count) in &ledger.unexpected {
        lines.push(format!("  {count:>6} x {what}"));
    }
    lines.push(format!("violations={}", ledger.violations.len()));
    for violation in &ledger.violations {
        lines.push(format!("  {violation}"));
    }
    Outcome {
        passed: ledger.violations.is_empty() && read(&counters.server_errors) == 0,
        waits,
        report: lines.join("\n"),
    }
}

/// Plays the whole simulation. Dropping the future stops it, once [`World::stop`] was called.
pub async fn simulate(world: Arc<World>) -> Result<Outcome, BoxError> {
    let args = &world.args;
    let hire = async |riders: usize, restaurants: usize, customers: usize, near: LatLng| {
        world
            .http
            .post(format!("{}/api/eval/actors", args.base_url))
            .json(&json!({
                "riders": riders, "restaurants": restaurants, "customers": customers,
                "near": near, "rider_capacity": args.capacity,
            }))
            .send()
            .await?
            .error_for_status()?
            .json::<Actors>()
            .await
    };
    let mut actors = hire(args.riders, 0, args.customers, args.near).await?;
    // A restaurant is created exactly at the point asked about, so each gets its own request.
    for &kitchen in &world.kitchens {
        let created = hire(0, 1, 0, kitchen).await?;
        actors.restaurants.extend(created.restaurants);
    }
    if actors.customers.is_empty() || actors.restaurants.is_empty() {
        return Err("need at least one customer and one restaurant".into());
    }

    let mut riders = JoinSet::new();
    for me in actors.riders {
        let rider = Rider {
            world: Arc::clone(&world),
            at: place(world.roads.as_ref(), args.near, RIDER_SPREAD_M),
            me,
            jobs: Vec::new(),
            legs: VecDeque::new(),
            stroll: VecDeque::new(),
            ignored: Vec::new(),
        };
        riders.spawn(rider.work());
    }

    let mut placing = JoinSet::new();
    let orders = u32::try_from(args.orders)?.max(1);
    let mut next_order =
        interval((Duration::from_secs(args.duration_secs) / orders).max(Duration::from_millis(1)));
    let homes: Vec<(Actor, LatLng)> = actors
        .customers
        .into_iter()
        .map(|customer| {
            (
                customer,
                place(world.roads.as_ref(), args.near, CUSTOMER_SPREAD_M),
            )
        })
        .collect();
    let restaurants = actors.restaurants.iter().cycle();
    for ((customer, door), restaurant) in homes.iter().cycle().zip(restaurants).take(args.orders) {
        next_order.tick().await;
        placing.spawn(place_order(
            Arc::clone(&world),
            customer.clone(),
            *door,
            restaurant.clone(),
        ));
    }
    while placing.join_next().await.is_some() {}

    let drain_until = Instant::now() + Duration::from_secs(args.drain_secs);
    let ready = world.counters.ready.load(Ordering::Relaxed);
    while world.counters.delivered.load(Ordering::Relaxed) < ready && Instant::now() < drain_until {
        sleep(Duration::from_millis(250)).await;
    }
    world.stop();
    while riders.join_next().await.is_some() {}

    let waits = audit(&world).await;
    Ok(conclude(&world, waits))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rider_turns_at_corners_and_stops_at_the_stop() {
        let start = LatLng::new(12.0, 77.0);
        let (corner, stop) = (start.offset_m(100.0, 0.0), start.offset_m(100.0, 100.0));
        let mut ahead = VecDeque::from([corner, stop]);
        let at = advance(start, &mut ahead, 150.0);
        assert!(at.haversine_m(start.offset_m(100.0, 50.0)) < 1.0, "{at:?}");
        assert_eq!(ahead, [stop], "the corner behind the rider is dropped");
        assert_eq!(advance(at, &mut ahead, 1e6), stop);
        assert!(ahead.is_empty());
    }
}
