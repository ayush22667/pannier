//! Batching and surge, end to end.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

mod common;

use std::time::Duration;

use common::{TestApp, offset};

const SOON: Duration = Duration::from_secs(5);

#[tokio::test(flavor = "multi_thread")]
async fn two_orders_same_restaurant_batch_to_one_rider() {
    let app = TestApp::spawn(|_| {}).await;
    let actors = app.actors(2, 1, 2, 2).await;
    let (a, b) = (&actors.riders[0], &actors.riders[1]);
    let restaurant = &actors.restaurants[0];
    let kitchen = app.kitchen(restaurant).await;
    app.ping(a, offset(kitchen, -400.0, 0.0)).await;
    app.ping(b, offset(kitchen, -300.0, 0.0)).await;
    app.ping(b, offset(kitchen, -900.0, 0.0)).await;

    let near_door = Some(offset(kitchen, 2000.0, 0.0));
    let far_door = Some(offset(kitchen, 2500.0, 0.0));
    let first = app
        .ready_order(&actors.customers[0], restaurant, near_door)
        .await;
    let offer = app.offer_for(a, &first, SOON).await;
    app.accept(a, &offer).await.expect(200);

    let second = app
        .ready_order(&actors.customers[1], restaurant, far_door)
        .await;
    let offer = app.offer_for(a, &second, SOON).await;
    assert!(app.offers(b).await.is_empty());
    app.accept(a, &offer).await.expect(200);

    let kinds: Vec<_> = app.rider(a).await["route"]
        .as_array()
        .unwrap()
        .iter()
        .map(|stop| (stop["kind"].clone(), stop["order_id"].clone()))
        .collect();
    assert_eq!(kinds.len(), 4);
    assert!(kinds[..2].iter().all(|(kind, _)| kind == "pickup"));
    assert_eq!(kinds[2].1, first.as_str());

    let eta = |id: &str, who: usize| {
        let path = format!("/api/orders/{id}");
        let (app, token) = (&app, &actors.customers[who].token);
        async move { app.get(&path, token).await.expect(200)["eta_seconds"].as_i64() }
    };
    assert!(eta(&second, 1).await > eta(&first, 0).await);
}

/// One rider 7 km away (outside the 5 km radius, inside a doubled one) and six waiting orders.
async fn crowded_kitchen(app: &TestApp) -> common::Actors {
    let actors = app.actors(1, 1, 1, 2).await;
    let restaurant = &actors.restaurants[0];
    let kitchen = app.kitchen(restaurant).await;
    app.ping(&actors.riders[0], offset(kitchen, 7000.0, 0.0))
        .await;
    for _ in 0..6 {
        app.ready_order(&actors.customers[0], restaurant, None)
            .await;
    }
    actors
}

#[tokio::test(flavor = "multi_thread")]
async fn surge_widens_the_search() {
    let app = TestApp::spawn(|s| {
        s.surge.cache_ttl_secs = 1;
        s.dispatch.retry_delay_ms = 200;
    })
    .await;
    let actors = crowded_kitchen(&app).await;
    let kitchen = app.kitchen(&actors.restaurants[0]).await;
    let path = format!("/api/admin/surge?lat={}&lng={}", kitchen.0, kitchen.1);
    let surge = app.get(&path, &app.admin_token()).await.expect(200);
    assert_eq!(surge["multiplier"], 2.0, "{surge}");
    assert_eq!(surge["supply"], 1);
    common::eventually("an offer to the distant rider", SOON, || async {
        (!app.offers(&actors.riders[0]).await.is_empty()).then_some(())
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_surge_the_radius_holds() {
    let app = TestApp::spawn(|s| {
        s.surge.enabled = false;
        s.dispatch.retry_delay_ms = 200;
    })
    .await;
    let actors = crowded_kitchen(&app).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(app.offers(&actors.riders[0]).await.is_empty());
}
