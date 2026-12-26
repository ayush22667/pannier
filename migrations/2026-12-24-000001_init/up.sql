-- Allowed values and ranges are enforced by the application, not by CHECK constraints.
-- Login accounts for every role. What is specific to a role is in the table of that role.
CREATE TABLE accounts (
  id UUID PRIMARY KEY,
  role TEXT NOT NULL,
  email TEXT UNIQUE,
  password_hash TEXT,
  name TEXT NOT NULL,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE customers (
  id UUID PRIMARY KEY REFERENCES accounts(id),
  lat DOUBLE PRECISION,
  lng DOUBLE PRECISION
);
CREATE TABLE restaurants (
  id UUID PRIMARY KEY REFERENCES accounts(id),
  name TEXT NOT NULL,
  lat DOUBLE PRECISION NOT NULL,
  lng DOUBLE PRECISION NOT NULL
);
CREATE TABLE riders (
  id UUID PRIMARY KEY REFERENCES accounts(id),
  capacity INT NOT NULL DEFAULT 2,
  active_load INT NOT NULL DEFAULT 0
);

CREATE TABLE orders (
  id UUID PRIMARY KEY,
  customer_id UUID NOT NULL REFERENCES accounts(id),
  restaurant_id UUID NOT NULL REFERENCES restaurants(id),
  rider_id UUID REFERENCES riders(id),
  status TEXT NOT NULL,
  payment_status TEXT NOT NULL,
  items JSONB NOT NULL,
  total_cents BIGINT NOT NULL,
  currency TEXT NOT NULL,
  pickup_lat DOUBLE PRECISION NOT NULL,
  pickup_lng DOUBLE PRECISION NOT NULL,
  dropoff_lat DOUBLE PRECISION NOT NULL,
  dropoff_lng DOUBLE PRECISION NOT NULL,
  pickup_cell TEXT NOT NULL,
  idempotency_key TEXT,
  request_hash BYTEA,
  placed_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  paid_at TIMESTAMPTZ,
  accepted_at TIMESTAMPTZ,
  ready_at TIMESTAMPTZ,
  assigned_at TIMESTAMPTZ,
  picked_up_at TIMESTAMPTZ,
  delivered_at TIMESTAMPTZ,
  cancelled_at TIMESTAMPTZ,
  cancelled_by TEXT,
  cancel_reason TEXT,
  promised_at TIMESTAMPTZ NOT NULL,
  -- Non-null while the order wants a dispatch attempt. Written in the same
  -- transaction as READY, which makes this column the dispatch outbox.
  next_dispatch_at TIMESTAMPTZ,
  dispatch_round INT NOT NULL DEFAULT 0,
  dispatch_attempts INT NOT NULL DEFAULT 0,
  delay_reason TEXT,
  delay_secs INT,
  version INT NOT NULL DEFAULT 0,
  updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX orders_idem ON orders (customer_id, idempotency_key) WHERE idempotency_key IS NOT NULL;
CREATE INDEX orders_dispatch_due ON orders (next_dispatch_at)
  WHERE status = 'READY' AND rider_id IS NULL AND next_dispatch_at IS NOT NULL;
CREATE INDEX orders_rider_active ON orders (rider_id)
  WHERE rider_id IS NOT NULL AND status IN ('READY','PICKED_UP');
CREATE INDEX orders_surge ON orders (pickup_cell) WHERE status = 'READY' AND rider_id IS NULL;
CREATE INDEX orders_customer ON orders (customer_id, placed_at DESC);

CREATE TABLE offers (
  id UUID PRIMARY KEY,
  order_id UUID NOT NULL REFERENCES orders(id),
  rider_id UUID NOT NULL REFERENCES riders(id),
  status TEXT NOT NULL,
  round INT NOT NULL,
  distance_m INT NOT NULL,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  expires_at TIMESTAMPTZ NOT NULL,
  responded_at TIMESTAMPTZ
);
CREATE UNIQUE INDEX offers_one_pending_per_order ON offers (order_id) WHERE status = 'PENDING';
CREATE UNIQUE INDEX offers_one_accepted_per_order ON offers (order_id) WHERE status = 'ACCEPTED';
CREATE UNIQUE INDEX offers_order_rider_round ON offers (order_id, rider_id, round);
CREATE INDEX offers_rider_pending ON offers (rider_id) WHERE status = 'PENDING';

CREATE TABLE order_events (
  id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  order_id UUID NOT NULL REFERENCES orders(id),
  kind TEXT NOT NULL,
  from_status TEXT,
  to_status TEXT,
  actor_id UUID,
  actor_role TEXT NOT NULL,
  data JSONB NOT NULL DEFAULT '{}',
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX order_events_order ON order_events (order_id, id);

CREATE TABLE payments (
  order_id UUID PRIMARY KEY REFERENCES orders(id),
  status TEXT NOT NULL,
  amount_cents BIGINT NOT NULL,
  provider_event_id TEXT NOT NULL,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE webhook_events (
  id TEXT PRIMARY KEY,
  type TEXT NOT NULL,
  order_id UUID,
  payload JSONB NOT NULL,
  outcome TEXT NOT NULL,
  received_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
