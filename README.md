# Pannier

A food delivery service: it takes orders, finds a rider for each one, and shows customers where their food is. This repo has the backend and a web app that runs on it.

**Running live:**

| | URL |
|---|---|
| Web app | <https://pannier-staging.up.railway.app> |
| Backend API | <https://pannier-staging.up.railway.app/api> |
| API docs | <https://pannier-staging.up.railway.app/docs> |

[Quick start](#quick-start) | [Try out the API](#try-out-the-api) | [Web app](#web-app) | [Test logins](#test-logins) | [Feature status](#feature-status) | [API](#api) | [Configuration](#configuration) | [Deployment](#deployment) | [AI usage](#ai-usage-log) | [Architecture](ARCHITECTURE.md)

![License: MIT](https://img.shields.io/badge/license-MIT-informational)
![Rust 1.94.1+](https://img.shields.io/badge/rust-1.94.1%2B-orange)

When a restaurant marks an order ready, a background worker offers it to the nearest rider who has room for it. They get 30 seconds to accept before the next rider is asked. From then on the customer can follow the rider on a live stream, and the ETA is worked out again every time the rider's phone reports a position.

An order never ends up with two riders, and a rider is never given more than they can carry, even with many workers dispatching at once. [ARCHITECTURE.md](ARCHITECTURE.md) explains how.

It's one Rust binary (axum, Diesel, fred) that needs Postgres and Redis. The same binary serves the web app (React and TypeScript, in [`web/`](web)), so one address has both.

## Feature status

| Feature | Status |
|---|---|
| JWT auth with four roles, validation, one error format | done |
| Order lifecycle and idempotent order creation | done |
| Rider locations in Redis GEO, offline after 60 seconds | done |
| Queue-driven dispatch with 30-second offers | done |
| Live status, position and ETA over Server-Sent Events | done |
| Signed payment webhook | done, with a mock provider |
| AI support and delay reasons | done; needs an Anthropic key, otherwise it matches keywords |
| Dispatch race tests and simulator | done |
| Batching, surge-aware assignment, rate limiting | done |
| Road-based ETAs and map lines | done; needs a Mapbox token, otherwise straight lines |
| Web app for customers, restaurants, riders and admins | done, see [web app](#web-app) |
| Restaurant-managed menus, refunds, declining an offer | not built |

## Quick start

Pick one of the two setups. Either way, the API ends up on <http://localhost:8080> and the interactive docs at <http://localhost:8080/docs>. The first build takes a few minutes.

### With Docker

```sh
docker compose up -d --build
```

This starts Postgres, Redis and the service.

### Without Docker

You need [Rust](https://rustup.rs) 1.94.1 or newer, Postgres 14 or newer, and Redis 6.2 or newer.

1. Install and start Postgres and Redis.

   On macOS:

   ```sh
   brew install postgresql@17 redis
   brew services start postgresql@17
   brew services start redis
   export PATH="$(brew --prefix postgresql@17)/bin:$PATH"
   ```

   On Ubuntu or Debian:

   ```sh
   sudo apt install build-essential postgresql redis-server
   ```

2. Create the database. On Ubuntu or Debian, use `sudo -u postgres psql` in place of `psql postgres`.

   ```sh
   psql postgres -c "CREATE ROLE pannier LOGIN CREATEDB PASSWORD 'pannier'"
   psql postgres -c "CREATE DATABASE pannier OWNER pannier"
   ```

3. Load the settings, and point them at the default ports:

   ```sh
   set -a; . ./.env.example; set +a
   export PANNIER__DATABASE__URL=postgres://pannier:pannier@localhost:5432/pannier
   export PANNIER__REDIS__URL=redis://localhost:6379
   ```

4. Run the service, which creates its own tables:

   ```sh
   cargo run --release
   ```

## Try out the API

These steps take one order from checkout to the door. Replace the values in `<ANGLE_BRACKETS>` with the ones you get back. Responses are shortened.

The commands call the live deployment, at `https://pannier-staging.up.railway.app`. To run them against a service on your own machine, replace that address with `http://localhost:8080`.

An email address can be registered once, so on the live deployment use addresses of your own in step 1.

### 1. Create the accounts

Register a customer:

```sh
curl --request POST https://pannier-staging.up.railway.app/api/auth/register \
  --header 'Content-Type: application/json' \
  --data '{
    "email": "customer@example.com",
    "password": "customer-password",
    "name": "Asha",
    "role": "customer"
  }'
```

```json
{
  "user": { "id": "customer_01a2b12c95c270b798700b7fa7354cb5", "role": "customer", "name": "Asha", "email": "customer@example.com" },
  "token": "eyJ0eXAiOiJKV1QiLCJhbGciOiJIUzI1NiJ9…"
}
```

Use the `token` for that user's requests. A restaurant also needs a location:

```sh
curl --request POST https://pannier-staging.up.railway.app/api/auth/register \
  --header 'Content-Type: application/json' \
  --data '{
    "email": "restaurant@example.com",
    "password": "restaurant-password",
    "name": "Roll House",
    "role": "restaurant",
    "location": { "lat": 12.9716, "lng": 77.5946 }
  }'
```

And a rider needs a capacity, which is how many orders they can carry at once:

```sh
curl --request POST https://pannier-staging.up.railway.app/api/auth/register \
  --header 'Content-Type: application/json' \
  --data '{
    "email": "rider@example.com",
    "password": "rider-password",
    "name": "Ravi",
    "role": "rider",
    "capacity": 2
  }'
```

### 2. Bring the rider online

A real rider app sends this every 5 seconds, and a rider who is silent for 60 seconds goes offline. Send it again if you pause between steps, until the food is picked up.

```sh
curl --request POST https://pannier-staging.up.railway.app/api/riders/<RIDER_ID>/location \
  --header 'Authorization: Bearer <RIDER_TOKEN>' \
  --header 'Content-Type: application/json' \
  --data '{ "lat": 12.9730, "lng": 77.5950 }'
```

### 3. Place an order

```sh
curl --request POST https://pannier-staging.up.railway.app/api/orders \
  --header 'Authorization: Bearer <CUSTOMER_TOKEN>' \
  --header 'Idempotency-Key: first-order' \
  --header 'Content-Type: application/json' \
  --data '{
    "restaurant_id": "<RESTAURANT_ID>",
    "items": [{ "name": "Paneer Roll", "qty": 2, "price": 120 }],
    "dropoff": { "lat": 12.98, "lng": 77.60 }
  }'
```

```json
{
  "id": "order_01a2b12c95e675a1a308210b1f29aa5d",
  "status": "PLACED",
  "total": 240,
  "payment_status": "UNPAID",
  "eta_seconds": 927
}
```

To watch it live, open the tracking stream in a second terminal:

```sh
curl --no-buffer https://pannier-staging.up.railway.app/api/orders/<ORDER_ID>/track \
  --header 'Authorization: Bearer <CUSTOMER_TOKEN>'
```

### 4. Pay for it

In production the payment provider sends this webhook. Here you sign it yourself, with the test secret. Each event needs its own `id`, so this one uses the order's:

```sh
BODY='{"id":"evt_<ORDER_ID>","type":"payment.succeeded","data":{"order_id":"<ORDER_ID>","amount":240}}'
TIMESTAMP=$(date +%s)
SIGNATURE=$(printf '%s.%s' "$TIMESTAMP" "$BODY" | openssl dgst -sha256 -hmac 'whsec_aiopen_r2_test' -hex | awk '{print $NF}')

curl --request POST https://pannier-staging.up.railway.app/api/payments/webhook \
  --header "X-Signature: t=$TIMESTAMP,v1=$SIGNATURE" \
  --data-raw "$BODY"
```

```json
{ "received": true, "duplicate": false }
```

The order is now `ACCEPTED`.

### 5. Mark the food ready

```sh
curl --request POST https://pannier-staging.up.railway.app/api/orders/<ORDER_ID>/status \
  --header 'Authorization: Bearer <RESTAURANT_TOKEN>' \
  --header 'Content-Type: application/json' \
  --data '{ "status": "READY" }'
```

This queues the order for dispatch.

### 6. Accept the offer

The rider is offered the order within a second or so:

```sh
curl https://pannier-staging.up.railway.app/api/riders/<RIDER_ID>/offers \
  --header 'Authorization: Bearer <RIDER_TOKEN>'
```

```json
{
  "offers": [
    { "offer_id": "offer_01a2b12c96c3762b90bdc2c75e0eacf8", "order_id": "order_01a2b12c95e675a1a308210b1f29aa5d", "distance_m": 162 }
  ]
}
```

They have 30 seconds to accept it:

```sh
curl --request POST https://pannier-staging.up.railway.app/api/riders/<RIDER_ID>/offers/<OFFER_ID>/accept \
  --header 'Authorization: Bearer <RIDER_TOKEN>'
```

### 7. Deliver it

Set `PICKED_UP`, and then send the same request with `DELIVERED`:

```sh
curl --request POST https://pannier-staging.up.railway.app/api/orders/<ORDER_ID>/status \
  --header 'Authorization: Bearer <RIDER_TOKEN>' \
  --header 'Content-Type: application/json' \
  --data '{ "status": "PICKED_UP" }'
```

The tracking stream shows each step, and closes after the last one:

```
data: {"type":"status","status":"ACCEPTED", …}
data: {"type":"status","status":"READY", …}
data: {"type":"rider_assigned","status":"READY", …}
data: {"type":"status","status":"PICKED_UP", …}
data: {"type":"status","status":"DELIVERED", …}
```

## Web app

There's a web app in [`web/`](web) for all four roles. Open it at <https://pannier-staging.up.railway.app>, or at <http://localhost:8080> if you started it with Docker.

The quickest way in is **Set up test city** on the first page. It creates a customer, two restaurants and three riders, and signs you in as the customer:

1. Pick a restaurant, add dishes from its menu and place the order. Your door is already on the map; click the map to move it.
2. Pay. An order is paid only when the payment provider's signed webhook arrives, and until then the page says it's waiting for payment. To play the provider, click **Send the payment webhook** there. It signs with the secret in `web/.env` (copy [`web/.env.example`](web/.env.example) before building the app); without one it asks for the secret the first time. Sending it by hand works too, as in [step 4 of the API walkthrough](#4-pay-for-it).
3. Watch. An autopilot plays the restaurant and the riders: the food is ready after a few seconds, the nearest rider takes it, and the map, the route and the arrival time follow the ride to your door. It takes about two minutes.

To play a part yourself, turn **Autopilot** off in the top bar and pick the restaurant or a rider from the list next to it. One tab per account lets you see both sides at once.

The sign-in page lists these accounts under **Continue as**, so you can go back to any of them for 24 hours without a password. **Sign out** removes only the account in use.

The line on the map follows the streets when the service has a Mapbox token (`PANNIER__ROUTING__MAPBOX_TOKEN`), and the riders ride along it. Without one the line is dotted and only joins the stops.

The menu is the app's own sample: the service has no menus, and an order carries its dishes and prices.

Without Docker, build it once and tell the service where it is:

```sh
(cd web && npm ci && npm run build)
export PANNIER__SERVER__STATIC_DIR=$PWD/web/dist
cargo run --release
```

To work on the app itself, run `npm run dev` in `web/`. It serves the app on port 5173 with live reload and passes API calls on to the service on port 8080.

## Test logins

To log in on the [live app](https://pannier-staging.up.railway.app), use:

| Role | Email | Password |
|---|---|---|
| admin | `admin@example.com` | `admin-dev-password` |

The same login works for `POST /api/auth/login`. Register customers, restaurants and riders as shown above. To create many at once for a test, use `POST /api/eval/actors`, which returns a token for each:

```sh
curl --request POST https://pannier-staging.up.railway.app/api/eval/actors \
  --header 'Content-Type: application/json' \
  --data '{
    "riders": 5, "restaurants": 1, "customers": 2,
    "near": { "lat": 12.9716, "lng": 77.5946 },
    "rider_capacity": 2
  }'
```

## Simulator

The simulator moves 100 riders around a city and places 200 orders over two minutes. It then checks the results, and exits with status 1 if an order had two riders, a rider was overloaded, or the service answered with a 5xx.

You can run it from the [live app](https://pannier-staging.up.railway.app): sign in with the [admin login](#test-logins) and click **Run simulation**. The map shows riders fetching food from the restaurants and taking it to customers, and the report appears at the end.

To run it from the command line:

```sh
export PANNIER__PAYMENTS__WEBHOOK_SECRET=whsec_aiopen_r2_test   # whatever the service uses
cargo run --release --bin simulator -- --base-url http://localhost:8080
```

Results with `--orders 300` against a release build on a laptop, with Postgres and Redis in Docker and riders who ignore one offer in ten:

| Measure | Result |
|---|---|
| Orders assigned and delivered | 300 of 300 |
| Orders with two riders, riders over capacity | 0 |
| `READY` to assigned | p50 0.7s, p95 31s, p99 61s |
| Request latency, 33,000 requests | p50 1ms, p95 5ms, p99 9ms |
| Rider ping to the customer's stream | p50 1ms, p99 1ms |

The p95 is high because of the ignored offers: each one costs the order 30 seconds before the next rider is asked.

## API

The full reference is served at `/docs`, and the OpenAPI document at `/openapi.json`. Tokens go in the `Authorization: Bearer <token>` header.

| Route | Caller | What it does |
|---|---|---|
| `POST /api/auth/register`, `POST /api/auth/login` | anyone | returns `{user, token}` |
| `GET /api/auth/me` | any user | own account |
| `POST /api/orders` | customer | places an order |
| `GET /api/orders` | any user | own orders, unfinished first, at most 30 |
| `GET /api/restaurants?lat=&lng=` | any user | up to 50 restaurants within 10 km of a place, nearest first |
| `GET /api/orders/{id}` | parties to the order | order with a fresh ETA |
| `POST /api/orders/{id}/status` | restaurant, rider, customer | `{"status": "READY"}` |
| `GET /api/orders/{id}/track` | parties to the order | live event stream |
| `GET /api/orders/{id}/route` | parties to the order | the line still to be driven, for drawing on a map |
| `POST /api/riders/{id}/location` | that rider | `{"lat", "lng"}` |
| `GET /api/riders/{id}` | that rider | presence, load, route |
| `GET /api/riders/{id}/offers` | that rider | open offers |
| `POST /api/riders/{id}/offers/{offerId}/accept` | that rider | takes the order |
| `POST /api/payments/webhook` | payment provider | signed event |
| `POST /api/support/ask` | any user | `{"question", "order_id"?}` |
| `GET /api/admin/delays?since=` | admin | late orders and their causes |
| `GET /api/admin/surge?lat=&lng=` | admin | demand against supply around a point |
| `POST /api/admin/simulation` | admin, when test accounts are enabled | starts the simulator |
| `GET /api/admin/simulation` | admin, when test accounts are enabled | its progress and result |
| `POST /api/eval/actors` | anyone, when enabled | test users with tokens |
| `GET /health`, `GET /health/ready` | anyone | liveness, readiness |

Admins can call any of these. If you ask for an order that isn't yours you'll get a 404, exactly as if it didn't exist.

### Errors

Errors always look like this, and `code` is the field to check in your client:

```json
{"error": {"type": "conflict", "code": "ORDER_INVALID_TRANSITION", "message": "cannot move order from PLACED to DELIVERED", "details": {"from": "PLACED", "to": "DELIVERED"}, "request_id": "0193f1a0-…"}}
```

### Order lifecycle

```mermaid
stateDiagram-v2
  [*] --> PLACED
  PLACED --> ACCEPTED: payment succeeds
  ACCEPTED --> READY: restaurant
  READY --> PICKED_UP: assigned rider
  PICKED_UP --> DELIVERED: assigned rider
  PLACED --> CANCELLED
  ACCEPTED --> CANCELLED
  READY --> CANCELLED: admin only
```

Customers and restaurants can cancel until the food is `READY`. A move that isn't in the diagram is a 409, and one that belongs to somebody else's role is a 403.

Setting the same status twice is a 409 too, except for `ACCEPTED`, because the payment usually gets there before the restaurant does.

### Placing an order

You have to send an `Idempotency-Key` header. If you're not sure a request went through, send it again with the same key and you'll get the original order back, marked with `Idempotent-Replayed: true`. Reusing a key for a different order is a 422.

<details>
<summary><b>Body fields and accepted names</b></summary>

| Field | Also accepted as | Required |
|---|---|---|
| `restaurant_id` | `restaurantId` | yes |
| `items[].name` | `item`, `item_id`, `id` | yes |
| `items[].qty` | `quantity` | yes |
| `items[].price` | `unit_price` | unless a `total` is sent |
| `total` | `amount` | unless every item has a price; then it's their sum |
| `dropoff` | `delivery_location`, `delivery`, `drop_location`, `location` | yes, as `{"lat", "lng"}` |

You can leave out `items` if you send a `total`. We store the total as you sent it, even if the items add up to something else, since it may include a delivery fee or a discount.

A missing field gets a 400, while fields we don't know are ignored.

Ids look like `order_0193f1a07c1e7a529d0e3a5a0b6f2c11`, which is a prefix and a UUIDv7 without the dashes. You can also send a plain UUID.

</details>

### Tracking stream

`GET /api/orders/{id}/track` is a Server-Sent Events stream. `EventSource` in the browser has no way to set headers, so you can pass the token as `?token=` instead.

```js
const stream = new EventSource(`${base}/api/orders/${orderId}/track?token=${token}`);
stream.onmessage = ({ data }) => render(JSON.parse(data));
```

```
data: {"type":"location","order_id":"…","status":"PICKED_UP","rider_id":"…","location":{"lat":12.97,"lng":77.59,"updated_at":"…"},"eta_seconds":540,"eta_at":"…","eta_source":"road","ts":"…"}
```

| `type` | Sent when |
|---|---|
| `snapshot` | the stream opens, or updates were missed |
| `status` | the order's status changed |
| `rider_assigned` | a rider accepted |
| `rider_released` | the rider went silent before pickup, and another is being found |
| `location` | the rider moved |
| `rider_offline` | the rider has been silent for 60 seconds |

Every event has the complete state, so you can draw the latest one and throw the rest away. Anything we don't know yet (the rider before one is assigned, for example) is `null`. The stream ends when the order is delivered or cancelled.

### Payment webhook

The provider signs each event with `X-Signature: t=<unix seconds>,v1=<hex>`, where `v1` is the HMAC-SHA256 of `{t}.{raw body}`. The `amount` has to match the order's `total`. Anything else is refused:

| Delivery | Status | `code` |
|---|---|---|
| Signature missing or unreadable | 401 | `WEBHOOK_SIGNATURE_HEADER_INVALID` |
| Forged or altered | 401 | `WEBHOOK_SIGNATURE_INVALID` |
| Replayed (event id already applied) | 409 | `WEBHOOK_EVENT_REPLAYED` |
| Amount differs from the total | 422 | `PAYMENT_AMOUNT_MISMATCH` |
| Unknown order | 404 | `ORDER_NOT_FOUND` |

A replayed event is never applied twice. Some providers keep retrying until they get a 2xx, and for those you can set `PANNIER__PAYMENTS__REJECT_REPLAYS=false`, which answers a replay with 200 and `"duplicate": true`. We don't check how old `t` is.

### Support

```sh
curl --request POST https://pannier-staging.up.railway.app/api/support/ask \
  --header 'Authorization: Bearer <CUSTOMER_TOKEN>' \
  --header 'Content-Type: application/json' \
  --data '{ "question": "Why is my order late?" }'
```

You get back an `answer` to show the customer, along with the `facts` it was based on and the lookups that ran (`tool_calls`). If you don't say which order you mean, it picks your latest unfinished one.

## Configuration

Copy the sample file and fill in your values:

```sh
cp .env.example .env
```

All settings and their defaults are in [`config/default.toml`](config/default.toml). Override any of them with `PANNIER__SECTION__KEY`:

| Variable | Required | Notes |
|---|---|---|
| `PANNIER__DATABASE__URL` | yes | Postgres |
| `PANNIER__REDIS__URL` | yes | Redis |
| `PANNIER__AUTH__JWT_SECRET` | yes | at least 32 bytes |
| `PANNIER__PAYMENTS__WEBHOOK_SECRET` | yes | shared with the payment provider, who signs events with it |
| `PANNIER__EVAL__ENABLED` | no | `true` gives test accounts to anyone; keep it off in production |
| `PANNIER__AUTH__ADMIN_EMAIL`, `PANNIER__AUTH__ADMIN_PASSWORD` | no | creates an admin at startup |
| `PANNIER__LLM__API_KEY`, `PANNIER__LLM__MODEL` | no | an Anthropic key and a Claude model such as `claude-haiku-5-5` |
| `PANNIER__ROUTING__MAPBOX_TOKEN` | no | ETAs and map lines along real roads with traffic, instead of straight lines |
| `PANNIER__PAYMENTS__AUTO_ACCEPT` | no | `false` makes restaurants accept paid orders by hand |
| `PANNIER__SERVER__ROLE` | no | `all`, `api` or `worker` |
| `PANNIER__SERVER__CLIENT_IP_HEADER` | no | header your proxy overwrites with the client's IP |
| `PANNIER__SERVER__STATIC_DIR` | no | folder with the built web app, served at `/`; the Docker image sets it |
| `PANNIER__LOG__FORMAT` | no | `pretty` or `json`; `RUST_LOG` sets the level |

## Deployment

The live copy runs on [Railway](https://railway.com) as three services: this app, Postgres and Redis. Railway builds the `Dockerfile` from the `main` branch, so a push to `main` is a deploy. The image holds the service and the built web app, and the service runs its database migrations when it starts.

That deployment is set up for testing:

| Setting | On the live deployment |
|---|---|
| `PANNIER__EVAL__ENABLED` | `true`, so `POST /api/eval/actors` hands out test accounts |
| `PANNIER__PAYMENTS__WEBHOOK_SECRET` | `whsec_aiopen_r2_test`, the test secret webhooks are signed with |
| `PANNIER__LLM__API_KEY`, `PANNIER__LLM__MODEL` | set, so Claude reads support questions |
| `PANNIER__ROUTING__MAPBOX_TOKEN` | set, so ETAs and map lines follow roads |

To deploy it anywhere else, build the `Dockerfile`, point it at a Postgres and a Redis, and set the required variables from the table above. The health check is `/health/ready`.

To make the "Send the payment webhook" button work in one click, pass the test secret as the build argument `VITE_WEBHOOK_SECRET`. Without it, the button asks for the secret the first time.

## Development

The tests need Postgres and Redis running, since most of them start a real copy of the service. With the ones from Docker Compose:

```sh
export DATABASE_URL=postgres://pannier:pannier@localhost:5433/pannier
export TEST_REDIS_URL=redis://localhost:6380
cargo test
```

Without Docker, use ports 5432 and 6379 instead.

CI also runs `cargo fmt --check` and `cargo clippy --all-targets --locked -- -D warnings`, and type-checks and builds the web app.

## AI usage log

We made the architecture decisions ourselves and talked the trade-offs through with Claude before coding. AI agents then wrote most of the code, tests and docs from those decisions. For coding we used Claude Opus 5.6 and GPT-6.1 Sol, in Oh My Pi.

### Architecture decisions

| Decision | Why |
|---|---|
| Postgres has the final say on who gets an order | Row locks and unique indexes prevent double assignment even if Redis fails or loses its data |
| Dispatch runs from a queue, fed by a due time saved with the order | A crashed worker can't lose an order, because it becomes due again |
| Rider locations stay in Redis GEO | Pings are the most frequent write and only the latest one matters |
| Riders' offer polls check Redis before Postgres | Nearly every poll finds nothing, so the database is spared |
| Tracking uses Server-Sent Events | Updates only go one way, and browsers support it without a library |
| The support model picks lookups but never writes the answer | It can't tell a customer something that isn't true |
| ETAs use a routing service, with straight lines as a fallback | Road times are better, but an outage shouldn't remove the ETA |

### How we used AI

| Stage | What AI did |
|---|---|
| Design | Compared options and questioned our choices |
| Coding | Wrote the service, the simulator and the tests |
| Review | Checked the code against the requirements; we chose which findings to fix, such as orders stuck with silent riders and free riders being skipped |
| Docs | Drafted this README and `ARCHITECTURE.md`, which we then cut down and corrected |

The running service also uses Claude, but only to work out what a support question is asking.

## License

[MIT](LICENSE). The simulator's street map, [`src/simulator/roads.json`](src/simulator/roads.json), is © [OpenStreetMap contributors](https://www.openstreetmap.org/copyright) under the ODbL.
