# Architecture

This is a guide to how Pannier is put together, written for someone who is about to change it. To run the service or call its API, read the [README](README.md) instead.

Files and functions are named here but not linked, because links break the first time somebody moves a file. Your editor's symbol search will find them.

## The problem

Food comes out of a kitchen and we have a few seconds to find someone to carry it. The obvious approach (look up the nearest free rider, assign them) works right up until two orders become ready at the same moment next door to each other, both lookups return the same rider, and that rider ends up with more food than fits on the bike. Most of the design is there to stop that from happening while still being quick about it.

We do it by letting Postgres have the last word on anything that must not go wrong, which means orders, offers, payments and how much each rider is carrying. Redis does the fast, forgettable work: rider positions, the dispatch queue, pub/sub, rate limits and a couple of caches.

You can wipe Redis while the service is running. Dispatch will stumble for a minute or so, but no order gets lost or handed to two people.

```mermaid
flowchart LR
  C[Clients] --> API[API handlers]
  API -->|orders, payments, accepts| PG[(Postgres)]
  API -->|pings, events| R[(Redis)]
  RELAY[Relay] -->|lease due orders| PG
  RELAY -->|dispatch stream| R
  R -->|consumer group| W[Dispatch consumers]
  W -->|lock and offer| PG
  R -->|pub/sub| HUB[Hub]
  HUB --> SSE[Tracking streams]
  SWEEP[Presence sweeper] --> R
  SWEEP -->|release stranded orders| PG
```

Everything in that picture ships as one binary. By default a process does all of it, and `PANNIER__SERVER__ROLE` can narrow it down to `api` or `worker` if you'd like to scale the two separately.

## Following an order through the code

The quickest way to learn the codebase is to follow one order from start to finish.

A customer posts to `/api/orders`, and `orders::place` inserts a row with status `PLACED`. The insert carries the idempotency key, so if the customer's phone retries on a bad connection, a unique index turns the second attempt into a lookup of the first order.

The payment provider then calls the webhook. `payments::handle_event` records the event id and marks the order paid in the same transaction, so a repeat of that event finds its id already taken and changes nothing. A paid order moves to `ACCEPTED` by itself unless you've turned `auto_accept` off.

When the restaurant marks the food `READY`, the handler does something that's easy to miss: it sets `next_dispatch_at` on the order, in the same transaction as the status. That column is our outbox. No handler ever goes looking for a rider, it only leaves a note saying that somebody should.

The relay (`workers/relay.rs`) checks for those notes every 200 ms, and when it finds one it pushes `next_dispatch_at` ten seconds into the future and adds the order to a Redis stream, where a consumer picks it up and calls `dispatch::handle`. If the consumer crashes, or Redis drops the entry, nobody has to notice. Ten seconds later the order is due again.

Dispatch makes an offer, the rider accepts it through `offers::accept`, and `announce` publishes the change so that anyone tracking the order sees it.

## Code map

Calls go downwards: `routes/` and `workers/` call `core/`, which calls `db/` and `redis/`. Paths are relative to `src/`.

| Where | What's there |
|---|---|
| `routes/` | HTTP handlers, extractors, middleware. `build` in `mod.rs` lists every endpoint |
| `workers/` | background loops: `relay.rs`, `consumer.rs` and `presence.rs` |
| `core/` | the rules: order lifecycle, dispatch, scoring, payments, tracking, ETA, support |
| `db/` | every Postgres query |
| `redis/` | positions, the dispatch stream, pub/sub, Lua scripts |
| `auth/` | tokens, passwords and the `AuthUser` extractor |
| `types/` | ids, money, coordinates and the status enums |
| `settings.rs` | configuration |
| `simulator.rs` | the load generator, which only uses the public API |

The web app is a separate program in `web/` (React and TypeScript). Like the simulator, it only uses the public API, and the service's one concession to it is `routes/web.rs`, which serves its built files.

| Where in `web/src/` | What's there |
|---|---|
| `api/` | the only code that talks HTTP: `http.ts` sends requests and turns failures into `ApiError`, `endpoints.ts` has one function per API call, `types.ts` mirrors the JSON |
| `session/` | who this tab is acting as. Accounts are shared between tabs, the active one is per tab |
| `realtime/` | `useOrderTracking`, the one place that opens a tracking stream |
| `features/` | one folder per role (`customer`, `restaurant`, `rider`, `admin`), plus `auth` and `support` |
| `ui/` | pieces every role uses: the frame, the map, buttons and form fields |
| `demo/` | the autopilot, which plays a test city's restaurants and riders through the same API calls a kitchen screen or a rider's phone would make |
| `lib/` | pure helpers: formatting, distances, webhook signing |
| `styles/` | `tokens.css` holds every colour, size and font; `app.css` uses them |

Imports go one way there too: `features/` uses `api/`, `session/`, `realtime/`, `ui/` and `lib/`, and none of those reach back into a feature. Pages never build a URL or read a token from storage themselves.

Some rules hold everywhere, and new code should keep to them:

- Request handlers never dispatch. They only mark an order as due.
- `core/` has no HTTP types and builds no queries. A few read-only handlers, such as the admin reports, skip it and call `db/` directly.
- Only `redis/` touches a Redis client, and only `settings.rs` reads our configuration from the environment.
- `eta.rs`, `scoring.rs` and `delay.rs` in `core/` do no I/O, so they can be tested without a database.
- Every worker can run in any number of copies. They share the work through row locks and the consumer group.
- Transactions lock the order first, then the offer, then the rider. Any other order risks a deadlock.

And these are the usual places to start:

| Change | Start in |
|---|---|
| A new order status, or who may set it | `types/enums.rs`, then `core/state_machine.rs` |
| Who gets asked first | `core/scoring.rs` |
| Search radius, offer time, retries | `[dispatch]` in `config/default.toml` |
| A new endpoint | a handler in `routes/`, then `build` |
| Another thing support can look up | `core/support/tools.rs`, then `answer.rs` |
| A new tracking event | `TrackKind` and `Tracker::apply` in `core/tracking.rs` |
| The database schema | a new directory in `migrations/`, then `db/schema.rs` |

## Data model

The tables are created by `migrations/`. This diagram has the columns that matter for the design and leaves out the rest.

```mermaid
erDiagram
  accounts ||--o| customers : "is a"
  accounts ||--o| restaurants : "is a"
  accounts ||--o| riders : "is a"
  accounts ||--o{ orders : places
  restaurants ||--o{ orders : prepares
  riders |o--o{ orders : carries
  orders ||--o{ offers : "is offered in"
  riders ||--o{ offers : receives
  orders ||--o| payments : "is paid by"
  orders ||--o{ order_events : logs

  accounts {
    uuid id PK
    text role
    text email UK
    text password_hash
  }
  customers {
    uuid id PK, FK
    double lat
    double lng
  }
  restaurants {
    uuid id PK, FK
    text name
    double lat
    double lng
  }
  riders {
    uuid id PK, FK
    int capacity
    int active_load
  }
  orders {
    uuid id PK
    uuid customer_id FK
    uuid restaurant_id FK
    uuid rider_id FK "null until accepted"
    text status
    text payment_status
    jsonb items
    bigint total_cents
    text idempotency_key
    timestamptz next_dispatch_at "dispatch outbox"
    int version
  }
  offers {
    uuid id PK
    uuid order_id FK
    uuid rider_id FK
    text status
    int round
    timestamptz expires_at
  }
  payments {
    uuid order_id PK, FK
    text status
    bigint amount_cents
    text provider_event_id
  }
  order_events {
    bigint id PK
    uuid order_id FK
    text kind
    text from_status
    text to_status
    jsonb data
  }
  webhook_events {
    text id PK "the provider's event id"
    uuid order_id "no foreign key"
    jsonb payload
    text outcome
  }
```

- Everyone who can log in has a row in `accounts`. What only one role needs is in that role's table, under the same id. Admins have no table of their own.
- An order keeps its own copy of the items, the total and both locations, so a restaurant that moves later doesn't change old orders.
- Money is stored in cents, as an integer.
- `active_load` counts the orders a rider has accepted and not finished. Open offers aren't in it, so dispatch counts those separately.
- Allowed statuses are checked by the application, not by the database.

Redis holds only what we can afford to lose:

| Key | What's in it |
|---|---|
| `riders:geo` | the latest position of each rider, as a GEO set |
| `riders:seen` | when each rider last pinged, as a sorted set |
| `dispatch` | the stream of orders waiting for a dispatch attempt |
| `offers:{rider}` | the marker that says an offer may be waiting |
| `route:…`, `shape:…`, `surge:…` | caches for routes, map lines and surge |
| `rl:…` | rate limit buckets |

Tracking updates go over the pub/sub channels `order:{id}` and `rider:{id}`, which store nothing.

## Dispatch

If you only read two functions, make them `dispatch::handle` and `offers::accept`.

An order can come off the queue more than once, so `handle` never trusts what the queue implied. It locks the order row, looks at what is true now, and moves things along by one step: it may expire an offer that ran out, make a new one, or decide to try again later. Running it ten times at once for the same order is fine, and there's a test that does exactly that.

Candidates come from a Redis radius search that runs before the transaction opens, since we don't want to sit on row locks while waiting for the network, and that means the list is already a little out of date by the time we use it. It only tells us who to consider. `lock_riders` then locks whichever of those riders nobody else is holding and counts what they're carrying, open offers included.

It takes two queries to do that. Don't merge them. A single statement takes its snapshot before it gets the locks, so it can miss an offer that another worker committed a moment earlier, and then we'd think the rider was free, make them one more offer, and promise them more food than they can carry.

Sometimes the nearest rider is locked by a neighbouring dispatch that will let go in a few milliseconds. The worker waits for them, for 300 ms at most, and after that it asks the best rider it could get.

`scoring::score` decides who is best. Mostly that means nearest, but a rider who is already on the way to collect from the same place gets a head start if the two dropoffs are close together, and a rider busy with some other trip is pushed down the list. When orders outnumber riders in an area, the surge multiplier widens the search and softens that penalty.

An open offer uses up a slot of the rider's capacity until it's accepted or its 30 seconds are over. If every rider nearby has been asked and nobody took it, a new round begins and they can all be asked again.

This is what enforces each guarantee:

| Guarantee | Enforced by |
|---|---|
| One rider per order | order row lock, a `rider_id IS NULL` guard, and a unique index on accepted offers |
| One open offer per order | unique partial index on pending offers |
| No overloaded riders | load counted under the rider's lock, plus an `UPDATE` that only succeeds while `active_load < capacity` |
| A payment event counts once | event id inserted in the same transaction as its effects |
| A retried request makes one order | unique index on customer and idempotency key |

## Rider locations

Pings are by far the most frequent request, and they never reach Postgres. `PingWriter` in `redis/geo.rs` collects whatever arrived while the previous batch was being written and sends it as one pipeline, so under load the batches get bigger and the number of round trips barely changes. A lone ping goes out immediately.

The rider gets their 200 only after the batch is written, so from then on a search will find them.

Someone who hasn't pinged for 60 seconds counts as offline, and every search checks this for itself instead of relying on the sweeper to have cleaned up. The sweeper (`workers/presence.rs`) also takes back orders that a silent rider had accepted but not yet collected. Once they have the food we leave the order with them, since nobody else can deliver it.

Riders also poll for offers about once a second, and the answer is nearly always "nothing". To keep that away from Postgres, dispatch leaves a small marker in Redis when it makes an offer, and a poll only goes to the database if the marker is there. Accepting ignores the marker completely.

## Tracking

Each API process opens a single subscription to Redis, and the `Hub` passes messages on to whichever streams care about them.

A new stream subscribes first and reads the order afterwards. Done the other way round, a change that landed between the two would never be seen. This way it might be seen twice, so every order carries a `version` and `Tracker` skips anything it already has.

Publishing is allowed to fail, because by then the change is safely in Postgres. A stream that falls behind, or whose subscription had to reconnect, reads the order again and sends a new `snapshot`.

ETAs come from `core/eta.rs`, which works out the stops that are left and the time spent waiting at each. How long the driving takes is a separate question that `core/routing.rs` answers, using Mapbox if there's a token and straight-line distance if there isn't.

## Support

`/api/support/ask` uses Claude for one thing, which is working out what the customer wants to know. The model gets the question and a list of tools, and all we take from its reply is which tools it named. We run those with the caller's own permissions, and `support/answer.rs` writes the reply from what they returned.

So the model can misunderstand a question, but it has no way of telling a customer that their food was delivered when it wasn't. A new tool has to keep that true.

## When something is down

If Redis is unreachable, pings return 503 and no new offers go out. Orders can still be read (without the rider's position), polls for offers fall back to Postgres, and the rate limiter lets everyone through, because we'd rather serve a few requests too many than turn everybody away.

If Redis comes back empty, positions reappear as riders ping. Offers that were open at that moment won't be seen, so they time out and go to the next rider. We also give riders a full minute to show up again before taking any orders away from them.

Losing Postgres is worse. Pings keep working, since the token already says who the rider is, but anything that needs an order fails until it's back.

Mapbox and Claude are both optional. When Mapbox fails we use straight-line estimates for two minutes before trying it again, and when Claude fails we match keywords in the question.

## Cross-cutting concerns

Every error a client can see is a variant of `ApiError` in `errors.rs`. Internally they travel as `error_stack` reports, so the log has the whole story while the client of a 5xx is only told that something went wrong.

Clippy warns about `unwrap`, `expect`, `panic!` and slice indexing outside tests, and CI treats warnings as errors. `unsafe` is forbidden outright.

Offer deadlines use the Postgres clock and rate limits use the Redis clock, so application hosts don't have to agree on the time for either. Rider presence is the exception, as it compares timestamps from those hosts. Keep their clocks in sync.

Every status change, offer, assignment and payment is also written to `order_events`, in the same transaction as the change itself. If an order did something you can't explain, look there first.

Nearly all the tests in `tests/` start the real service with its own database and talk to it over HTTP. `dispatch_race.rs` is the one to run whenever you change anything about offers or locking. For the bigger picture there's the simulator, which behaves like a crowd of ordinary clients and then checks the results from the outside.

## Trade-offs

| We chose | Instead of | What it costs |
|---|---|---|
| Row locks and unique indexes in Postgres to stop double assignment | a lock in Redis | every dispatch and accept needs a Postgres transaction, and dispatches in the same area wait for each other |
| An outbox column, polled every 200 ms | adding to the queue from the request | up to 200 ms of delay and a steady trickle of queries |
| Offering an order to one rider at a time | asking several riders at once | each ignored offer costs the order 30 seconds |
| Rider positions only in Redis | storing every ping in Postgres | no history of where a rider has been, and positions are gone until the next ping if Redis is wiped |
| Server-Sent Events | WebSockets | updates go one way, so riders send their position as ordinary requests |
| Support replies written by our code | letting the model write them | replies sound plainer, and only the questions we have a tool for get an answer |
| One binary for everything | separate services | the parts are released together, though `api` and `worker` can still be scaled separately |

## Known limits

At 50,000 orders a day the average is under one order a second, which this design handles comfortably. These are the parts that would need work first as it grows:

- Each dispatch locks up to 50 riders (more during a surge) in order to pick one, so orders from the same few streets are handled almost one at a time. Locking a handful of the nearest first would help a lot.
- Every API process receives every rider's pings, even for riders nobody is watching.
- `orders` and `order_events` grow forever, and the admin delay report has no index to use.
- With Mapbox on, a tracked rider needs a new route every 11 metres or so, and each one is billed.
- The time we promise at checkout leaves out finding a rider and their trip to the restaurant, so it's optimistic. The live ETA only starts counting them once the food is ready.
- There are no metrics or traces, only logs.
