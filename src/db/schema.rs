//! Table definitions, in the form `diesel print-schema` produces.

diesel::table! {
    accounts (id) {
        id -> Uuid,
        role -> Text,
        email -> Nullable<Text>,
        password_hash -> Nullable<Text>,
        name -> Text,
        created_at -> Timestamptz,
    }
}

diesel::table! {
    customers (id) {
        id -> Uuid,
        lat -> Nullable<Double>,
        lng -> Nullable<Double>,
    }
}

diesel::table! {
    restaurants (id) {
        id -> Uuid,
        name -> Text,
        lat -> Double,
        lng -> Double,
    }
}

diesel::table! {
    riders (id) {
        id -> Uuid,
        capacity -> Integer,
        active_load -> Integer,
    }
}

diesel::table! {
    orders (id) {
        id -> Uuid,
        customer_id -> Uuid,
        restaurant_id -> Uuid,
        rider_id -> Nullable<Uuid>,
        status -> Text,
        payment_status -> Text,
        items -> Jsonb,
        total_cents -> BigInt,
        currency -> Text,
        pickup_lat -> Double,
        pickup_lng -> Double,
        dropoff_lat -> Double,
        dropoff_lng -> Double,
        pickup_cell -> Text,
        idempotency_key -> Nullable<Text>,
        request_hash -> Nullable<Binary>,
        placed_at -> Timestamptz,
        paid_at -> Nullable<Timestamptz>,
        accepted_at -> Nullable<Timestamptz>,
        ready_at -> Nullable<Timestamptz>,
        assigned_at -> Nullable<Timestamptz>,
        picked_up_at -> Nullable<Timestamptz>,
        delivered_at -> Nullable<Timestamptz>,
        cancelled_at -> Nullable<Timestamptz>,
        cancelled_by -> Nullable<Text>,
        cancel_reason -> Nullable<Text>,
        promised_at -> Timestamptz,
        next_dispatch_at -> Nullable<Timestamptz>,
        dispatch_round -> Integer,
        dispatch_attempts -> Integer,
        delay_reason -> Nullable<Text>,
        delay_secs -> Nullable<Integer>,
        version -> Integer,
        updated_at -> Timestamptz,
    }
}

diesel::table! {
    offers (id) {
        id -> Uuid,
        order_id -> Uuid,
        rider_id -> Uuid,
        status -> Text,
        round -> Integer,
        distance_m -> Integer,
        created_at -> Timestamptz,
        expires_at -> Timestamptz,
        responded_at -> Nullable<Timestamptz>,
    }
}

diesel::table! {
    order_events (id) {
        id -> BigInt,
        order_id -> Uuid,
        kind -> Text,
        from_status -> Nullable<Text>,
        to_status -> Nullable<Text>,
        actor_id -> Nullable<Uuid>,
        actor_role -> Text,
        data -> Jsonb,
        created_at -> Timestamptz,
    }
}

diesel::table! {
    payments (order_id) {
        order_id -> Uuid,
        status -> Text,
        amount_cents -> BigInt,
        provider_event_id -> Text,
        created_at -> Timestamptz,
    }
}

diesel::table! {
    webhook_events (id) {
        id -> Text,
        #[sql_name = "type"]
        kind -> Text,
        order_id -> Nullable<Uuid>,
        payload -> Jsonb,
        outcome -> Text,
        received_at -> Timestamptz,
    }
}

diesel::joinable!(offers -> orders (order_id));
diesel::joinable!(offers -> riders (rider_id));
diesel::allow_tables_to_appear_in_same_query!(offers, orders, riders);
