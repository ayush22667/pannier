//! One rider per order and never more than a rider can carry, under real concurrency.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

mod common;

use std::{
    collections::HashSet,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use common::{Actor, TestApp, eventually, offset};
use diesel::{
    prelude::*,
    result::{DatabaseErrorKind, Error},
};
use diesel_async::{AsyncConnection, RunQueryDsl};
use futures::future::join_all;
use pannier::{
    core::dispatch,
    db::schema::{offers, orders, riders},
    types::{OrderId, RiderId},
};
use uuid::Uuid;

const SOON: Duration = Duration::from_secs(5);

/// For every rider: orders carried plus open offers, and how many they can carry.
async fn commitments(app: &TestApp) -> Vec<(i64, i64)> {
    // One statement, so both numbers come from the same snapshot.
    let open = offers::rider_id
        .eq(riders::id)
        .and(offers::status.eq("PENDING"))
        .and(offers::expires_at.gt(chrono::Utc::now()));
    let rows: Vec<(i32, i32, i64)> = riders::table
        .left_join(offers::table.on(open))
        .group_by(riders::id)
        .select((
            riders::active_load,
            riders::capacity,
            diesel::dsl::count(offers::id.nullable()),
        ))
        .load(&mut *app.db().await)
        .await
        .unwrap();
    rows.into_iter()
        .map(|(load, capacity, open)| (i64::from(load) + open, i64::from(capacity)))
        .collect()
}

/// Riders at the given distances north of the first restaurant.
async fn riders_at(app: &TestApp, actors: &common::Actors, metres: &[f64]) {
    let kitchen = app.kitchen(&actors.restaurants[0]).await;
    for (rider, north) in actors.riders.iter().zip(metres) {
        app.ping(rider, offset(kitchen, *north, 0.0)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn nearest_rider_is_offered_first() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(2, 1, 1, 2).await;
    riders_at(&app, &actors, &[1500.0, 300.0]).await;
    let (far, near) = (&actors.riders[0], &actors.riders[1]);

    let order = app
        .ready_order(&actors.customers[0], &actors.restaurants[0], None)
        .await;
    let offer = app.offer_for(near, &order, SOON).await;
    let distance = offer["distance_m"].as_i64().unwrap();
    assert!((290..=310).contains(&distance), "{distance}");
    assert!(app.offers(far).await.is_empty());

    // The rider may look at the order before deciding; the other rider may not.
    let path = format!("/api/orders/{order}");
    app.get(&path, &near.token).await.expect(200);
    app.get(&path, &far.token)
        .await
        .expect_error(404, "ORDER_NOT_FOUND");
    // Offers are private to the rider they were made to.
    let theirs = Actor {
        id: far.id.clone(),
        token: far.token.clone(),
    };
    app.accept(&theirs, &offer)
        .await
        .expect_error(404, "OFFER_NOT_FOUND");
}

#[tokio::test(flavor = "multi_thread")]
async fn offer_times_out_and_moves_to_next_rider() {
    let app = TestApp::spawn(|s| s.dispatch.offer_ttl_secs = 1).await;
    let actors = app.actors(2, 1, 1, 2).await;
    riders_at(&app, &actors, &[300.0, 1500.0]).await;
    let (near, far) = (&actors.riders[0], &actors.riders[1]);

    let order = app
        .ready_order(&actors.customers[0], &actors.restaurants[0], None)
        .await;
    let ignored = app.offer_for(near, &order, SOON).await;
    let second = app.offer_for(far, &order, Duration::from_secs(3)).await;

    app.accept(near, &ignored)
        .await
        .expect_error(409, "OFFER_NOT_PENDING");
    let accepted = app.accept(far, &second).await.expect(200);
    assert_eq!(accepted["order"]["rider_id"], far.id.as_str());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_free_rider_is_asked_again_while_another_nearby_is_full() {
    let app = TestApp::spawn(|s| {
        s.dispatch.offer_ttl_secs = 1;
        s.dispatch.retry_delay_ms = 200;
    })
    .await;
    let actors = app.actors(2, 1, 1, 1).await;
    riders_at(&app, &actors, &[300.0, 600.0]).await;
    let (full, free) = (&actors.riders[0], &actors.riders[1]);
    let (customer, restaurant) = (&actors.customers[0], &actors.restaurants[0]);

    let carried = app.ready_order(customer, restaurant, None).await;
    let offer = app.offer_for(full, &carried, SOON).await;
    app.accept(full, &offer).await.expect(200);

    let waiting = app.ready_order(customer, restaurant, None).await;
    let missed = app.offer_for(free, &waiting, SOON).await;
    let again = eventually("a second offer to the free rider", SOON, || async {
        let offers = app.offers(free).await;
        offers
            .into_iter()
            .find(|o| o["order_id"] == waiting.as_str() && o["offer_id"] != missed["offer_id"])
    })
    .await;
    let accepted = app.accept(free, &again).await.expect(200);
    assert_eq!(accepted["order"]["rider_id"], free.id.as_str());
}

#[tokio::test(flavor = "multi_thread")]
async fn same_offer_accepted_concurrently_assigns_once() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(1, 1, 1, 2).await;
    let rider = &actors.riders[0];
    let order = app
        .ready_order(&actors.customers[0], &actors.restaurants[0], None)
        .await;
    let offer = app.offer_for(rider, &order, SOON).await;

    for reply in join_all((0..32).map(|_| app.accept(rider, &offer))).await {
        assert_eq!(reply.expect(200)["order"]["rider_id"], rider.id.as_str());
    }
    assert_eq!(app.rider(rider).await["active_load"], 1);
    let accepted: i64 = offers::table
        .filter(offers::status.eq("ACCEPTED"))
        .count()
        .get_result(&mut *app.db().await)
        .await
        .unwrap();
    assert_eq!(accepted, 1);
    let assignments = app.count_events("RIDER_ASSIGNED").await;
    assert_eq!(assignments, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn parallel_dispatch_never_exceeds_capacity() {
    let app = TestApp::spawn(|s| s.dispatch.retry_delay_ms = 200).await;
    let actors = app.actors(1, 1, 1, 2).await;
    let rider = &actors.riders[0];
    join_all((0..12).map(|_| app.ready_order(&actors.customers[0], &actors.restaurants[0], None)))
        .await;

    // Offers count against capacity from the moment they are made.
    let committed = || async {
        let committed = commitments(&app).await[0].0;
        assert!(
            committed <= 2,
            "{committed} orders for a rider who can carry 2"
        );
        committed
    };
    let deliver_after = eventually("two assignments", SOON, || async {
        committed().await;
        for offer in app.offers(rider).await {
            app.accept(rider, &offer).await.expect(200);
        }
        let profile = app.rider(rider).await;
        (profile["active_load"] == 2).then(|| profile["active_orders"][0].clone())
    })
    .await;
    // Give an overbooking dispatcher every chance to show itself.
    for _ in 0..20 {
        assert_eq!(committed().await, 2);
        assert!(app.offers(rider).await.is_empty());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(app.count_events("RIDER_ASSIGNED").await, 2);

    let done = deliver_after.as_str().unwrap();
    for status in ["PICKED_UP", "DELIVERED"] {
        app.set_status(done, &rider.token, status).await.expect(200);
    }
    let third = eventually("an offer once there is room", SOON, || async {
        app.offers(rider).await.into_iter().next()
    })
    .await;
    app.accept(rider, &third).await.expect(200);
    assert_eq!(app.rider(rider).await["active_load"], 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn many_riders_many_orders_no_double_assignment() {
    const ORDERS: usize = 60;
    let app = TestApp::spawn(|s| s.dispatch.retry_delay_ms = 200).await;
    let actors = app.actors(20, 3, 5, 2).await;
    let finished = AtomicBool::new(false);

    let orders =
        async {
            join_all((0..ORDERS).map(|n| {
                app.ready_order(&actors.customers[n % 5], &actors.restaurants[n % 3], None)
            }))
            .await;
        };
    let riders = join_all(actors.riders.iter().map(|rider| {
        let (app, finished) = (&app, &finished);
        async move {
            while !finished.load(Ordering::Relaxed) {
                for offer in app.offers(rider).await {
                    app.accept(rider, &offer).await.expect(200);
                    let order = offer["order_id"].as_str().unwrap();
                    for status in ["PICKED_UP", "DELIVERED"] {
                        app.set_status(order, &rider.token, status)
                            .await
                            .expect(200);
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    }));
    let referee = async {
        eventually("every order delivered", Duration::from_secs(40), || async {
            for (committed, capacity) in commitments(&app).await {
                assert!(committed <= capacity, "{committed} > {capacity}");
            }
            let delivered: i64 = orders::table
                .filter(orders::status.eq("DELIVERED"))
                .count()
                .get_result(&mut *app.db().await)
                .await
                .unwrap();
            (delivered == 60).then_some(())
        })
        .await;
        finished.store(true, Ordering::Relaxed);
    };
    tokio::join!(orders, riders, referee);

    // One row per accepted offer: exactly one per order, naming the order's rider.
    let accepted: Vec<(Uuid, Uuid, Option<Uuid>)> = offers::table
        .inner_join(orders::table)
        .filter(offers::status.eq("ACCEPTED"))
        .select((offers::order_id, offers::rider_id, orders::rider_id))
        .load(&mut *app.db().await)
        .await
        .unwrap();
    let distinct: HashSet<Uuid> = accepted.iter().map(|(order, ..)| *order).collect();
    assert_eq!((accepted.len(), distinct.len()), (ORDERS, ORDERS));
    assert!(accepted.iter().all(|(_, by, rider)| Some(*by) == *rider));
    let loads: Vec<i32> = riders::table
        .select(riders::active_load)
        .load(&mut *app.db().await)
        .await
        .unwrap();
    assert!(loads.iter().all(|load| *load == 0), "{loads:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn second_pending_offer_for_order_violates_unique_index() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(2, 1, 1, 2).await;
    riders_at(&app, &actors, &[300.0, 1500.0]).await;
    let order = app
        .ready_order(&actors.customers[0], &actors.restaurants[0], None)
        .await;
    app.offer_for(&actors.riders[0], &order, SOON).await;

    let error = diesel::insert_into(offers::table)
        .values((
            offers::id.eq(Uuid::now_v7()),
            offers::order_id.eq(order.parse::<OrderId>().unwrap()),
            offers::rider_id.eq(actors.riders[1].id.parse::<RiderId>().unwrap()),
            offers::status.eq("PENDING"),
            offers::round.eq(0),
            offers::distance_m.eq(1),
            offers::expires_at.eq(chrono::Utc::now() + Duration::from_secs(30)),
        ))
        .execute(&mut *app.db().await)
        .await
        .unwrap_err();
    let Error::DatabaseError(DatabaseErrorKind::UniqueViolation, info) = error else {
        panic!("expected a unique violation, got {error}");
    };
    assert_eq!(info.constraint_name(), Some("offers_one_pending_per_order"));
}

/// Writes an offer straight into Postgres, as nothing in the service does, and returns what
/// the rider's poll shows before and after Redis is told about it.
async fn polled_around_the_marker(markers: bool) -> (usize, usize) {
    let app = TestApp::spawn(|s| s.dispatch.offer_markers = markers).await;
    let actors = app.actors(1, 1, 1, 2).await;
    let rider = &actors.riders[0];
    let rider_id: RiderId = rider.id.parse().unwrap();
    // Not `READY`, so dispatch leaves it alone.
    let order = app
        .create_order(&actors.customers[0], &actors.restaurants[0])
        .await;
    diesel::insert_into(offers::table)
        .values((
            offers::id.eq(Uuid::now_v7()),
            offers::order_id.eq(order["id"].as_str().unwrap().parse::<OrderId>().unwrap()),
            offers::rider_id.eq(rider_id),
            offers::status.eq("PENDING"),
            offers::round.eq(0),
            offers::distance_m.eq(1),
            offers::expires_at.eq(chrono::Utc::now() + Duration::from_secs(30)),
        ))
        .execute(&mut *app.db().await)
        .await
        .unwrap();

    let unmarked = app.offers(rider).await.len();
    app.state.redis.mark_offer(rider_id, 30).await.unwrap();
    (unmarked, app.offers(rider).await.len())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_poll_reaches_postgres_only_when_redis_says_an_offer_may_wait() {
    assert_eq!(polled_around_the_marker(true).await, (0, 1));
    // Switched off, every poll asks Postgres.
    assert_eq!(polled_around_the_marker(false).await, (1, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn handler_is_idempotent() {
    // The relay never fires, so only the calls below dispatch.
    let app = TestApp::spawn(|s| s.dispatch.relay_poll_ms = 3_600_000).await;
    let actors = app.actors(5, 1, 1, 2).await;
    // The relay's first tick is immediate; let it pass before anything is due.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let order = app
        .ready_order(&actors.customers[0], &actors.restaurants[0], None)
        .await;
    let id = order.parse().unwrap();
    for result in join_all((0..10).map(|_| dispatch::handle(&app.state, id))).await {
        result.unwrap();
    }
    assert_eq!(app.count_events("OFFER_CREATED").await, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn offline_rider_is_not_offered() {
    let app = TestApp::spawn(|s| {
        s.location.offline_after_secs = 1;
        s.location.sweep_interval_ms = 3_600_000;
        s.dispatch.retry_delay_ms = 200;
    })
    .await;
    let actors = app.actors(1, 1, 1, 2).await;
    let rider = &actors.riders[0];
    tokio::time::sleep(Duration::from_millis(1200)).await;

    let order = app
        .ready_order(&actors.customers[0], &actors.restaurants[0], None)
        .await;
    eventually("a round without riders", SOON, || async {
        (app.count_events("DISPATCH_NO_RIDER").await == 1).then_some(())
    })
    .await;
    assert!(app.offers(rider).await.is_empty());

    // Dispatch keeps trying, and finds the rider once they are back.
    app.ping(rider, common::NEAR).await;
    app.offer_for(rider, &order, SOON).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelled_ready_order_withdraws_offer() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(1, 1, 1, 2).await;
    let rider = &actors.riders[0];
    let admin = app
        .state
        .jwt
        .issue(
            pannier::types::AccountId::new(),
            pannier::types::Role::Admin,
        )
        .unwrap();
    let order = app
        .ready_order(&actors.customers[0], &actors.restaurants[0], None)
        .await;
    let offer = app.offer_for(rider, &order, SOON).await;
    app.set_status(&order, &admin, "CANCELLED")
        .await
        .expect(200);
    assert!(app.offers(rider).await.is_empty());
    app.accept(rider, &offer)
        .await
        .expect_error(409, "OFFER_NOT_PENDING");
    assert_eq!(app.rider(rider).await["active_load"], 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_free_rider_is_found_behind_a_crowd_of_full_ones() {
    // The first search sees one rider only.
    let app = TestApp::spawn(|s| {
        s.dispatch.candidates = 1;
        s.batching.enabled = false;
    })
    .await;
    let actors = app.actors(3, 1, 1, 1).await;
    riders_at(&app, &actors, &[100.0, 200.0, 900.0]).await;
    for rider in &actors.riders {
        let order = app
            .ready_order(&actors.customers[0], &actors.restaurants[0], None)
            .await;
        let offer = app.offer_for(rider, &order, Duration::from_secs(1)).await;
        app.accept(rider, &offer).await.expect(200);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_silent_riders_waiting_order_goes_to_someone_else() {
    let app = TestApp::spawn(|s| {
        s.location.offline_after_secs = 2;
        s.location.sweep_interval_ms = 100;
        s.dispatch.retry_delay_ms = 200;
    })
    .await;
    let actors = app.actors(2, 1, 1, 2).await;
    let (customer, restaurant) = (&actors.customers[0], &actors.restaurants[0]);
    let (lost, present) = (&actors.riders[0], &actors.riders[1]);
    let kitchen = app.kitchen(restaurant).await;
    app.ping(present, offset(kitchen, 1500.0, 0.0)).await;
    app.ping(lost, offset(kitchen, 100.0, 0.0)).await;

    let mut taken = Vec::new();
    for _ in 0..2 {
        let order = app.ready_order(customer, restaurant, None).await;
        let offer = app.offer_for(lost, &order, SOON).await;
        app.accept(lost, &offer).await.expect(200);
        taken.push((order, offer));
    }
    let [(waiting, old_offer), (picked_up, _)] = &taken[..] else {
        panic!("two orders were taken");
    };
    app.set_status(picked_up, &lost.token, "PICKED_UP")
        .await
        .expect(200);
    let mut events = app.track(waiting, &customer.token).await;

    // From here on only the second rider pings.
    let offer = eventually(
        "an offer to the present rider",
        Duration::from_secs(20),
        || async {
            app.ping(present, offset(kitchen, 1500.0, 0.0)).await;
            app.offers(present).await.into_iter().next()
        },
    )
    .await;
    assert_eq!(offer["order_id"], waiting.as_str());
    let released = events.until("rider_released").await;
    assert!(released["rider_id"].is_null() && released["location"].is_null());

    // The lost rider keeps the food they carry, and cannot reclaim the other order.
    assert_eq!(
        app.rider(lost).await["active_orders"],
        serde_json::json!([picked_up])
    );
    assert_eq!(app.rider(lost).await["active_load"], 1);
    app.accept(lost, old_offer)
        .await
        .expect_error(409, "OFFER_NOT_PENDING");

    let accepted = app.accept(present, &offer).await.expect(200);
    assert_eq!(accepted["order"]["rider_id"], present.id.as_str());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rider_who_keeps_pinging_keeps_the_order() {
    let app = TestApp::spawn(|s| {
        // Short, but long enough that a busy machine does not delay a ping past it.
        s.location.offline_after_secs = 2;
        s.location.sweep_interval_ms = 100;
    })
    .await;
    let actors = app.actors(1, 1, 1, 2).await;
    let rider = &actors.riders[0];
    let order = app
        .ready_order(&actors.customers[0], &actors.restaurants[0], None)
        .await;
    let offer = app.offer_for(rider, &order, SOON).await;
    app.accept(rider, &offer).await.expect(200);
    for _ in 0..15 {
        app.ping(rider, common::NEAR).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(app.count_events("RIDER_RELEASED").await, 0);
    assert_eq!(app.rider(rider).await["active_load"], 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn redis_losing_its_data_does_not_take_orders_away() {
    let app = TestApp::spawn(|s| {
        s.location.offline_after_secs = 2;
        s.location.sweep_interval_ms = 100;
    })
    .await;
    let actors = app.actors(1, 1, 1, 2).await;
    let rider = &actors.riders[0];
    let order = app
        .ready_order(&actors.customers[0], &actors.restaurants[0], None)
        .await;
    let offer = app.offer_for(rider, &order, SOON).await;
    app.accept(rider, &offer).await.expect(200);
    for _ in 0..12 {
        app.ping(rider, common::NEAR).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // Forgets every rider, as an empty Redis would. The next ping is a second away.
    app.state.redis.sweep_offline(i64::MAX).await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    app.ping(rider, common::NEAR).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(app.count_events("RIDER_RELEASED").await, 0);
}

/// The schema has no constraint on `active_load`, so the queries alone must keep it in range.
#[tokio::test(flavor = "multi_thread")]
async fn capacity_stays_in_range_without_a_database_constraint() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(1, 0, 0, 2).await;
    let id: RiderId = actors.riders[0].id.parse().unwrap();

    let taken = join_all((0..20).map(|_| async {
        pannier::db::offers::take_capacity(&mut *app.db().await, id)
            .await
            .unwrap()
    }))
    .await;
    assert_eq!(taken.iter().filter(|taken| **taken).count(), 2);
    assert_eq!(app.rider(&actors.riders[0]).await["active_load"], 2);

    join_all((0..20).map(|_| async {
        pannier::db::offers::release_capacity(&mut *app.db().await, id)
            .await
            .unwrap();
    }))
    .await;
    assert_eq!(app.rider(&actors.riders[0]).await["active_load"], 0);
}

/// Has another transaction hold the nearest rider's row for a while, and returns which of the
/// two riders is offered the order.
async fn offered_while_nearest_is_locked(held_for: Duration) -> &'static str {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(2, 1, 1, 2).await;
    riders_at(&app, &actors, &[50.0, 2200.0]).await;
    let nearest: RiderId = actors.riders[0].id.parse().unwrap();
    let id = app.ready_order(&actors.customers[0], &actors.restaurants[0], None);

    let locked = tokio::sync::Notify::new();
    let hold = async {
        app.db()
            .await
            .transaction(async |conn| {
                riders::table
                    .find(nearest)
                    .select(riders::id)
                    .for_update()
                    .first::<RiderId>(conn)
                    .await?;
                locked.notify_one();
                tokio::time::sleep(held_for).await;
                Ok::<_, Error>(())
            })
            .await
            .unwrap();
    };
    let order = async {
        locked.notified().await;
        id.await;
        eventually("an offer", SOON, || async {
            for (rider, name) in actors.riders.iter().zip(["nearest", "farther"]) {
                if !app.offers(rider).await.is_empty() {
                    return Some(name);
                }
            }
            None
        })
        .await
    };
    tokio::join!(hold, order).1
}

#[tokio::test(flavor = "multi_thread")]
async fn a_briefly_locked_nearest_rider_is_waited_for() {
    // Dispatch starts up to 200 ms after READY and then waits 300 ms.
    for held_ms in [100, 200, 300] {
        let offered = offered_while_nearest_is_locked(Duration::from_millis(held_ms)).await;
        assert_eq!(offered, "nearest", "held for {held_ms} ms");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stuck_lock_on_the_nearest_rider_does_not_stall_the_order() {
    let offered = offered_while_nearest_is_locked(Duration::from_secs(3)).await;
    assert_eq!(offered, "farther");
}
