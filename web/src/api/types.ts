// The API's JSON, as documented at /docs. Keep these in step with the service's OpenAPI.

export type Role = "customer" | "restaurant" | "rider" | "admin";

export type OrderStatus =
  | "PLACED"
  | "ACCEPTED"
  | "READY"
  | "PICKED_UP"
  | "DELIVERED"
  | "CANCELLED";

export type PaymentStatus = "UNPAID" | "PAID" | "FAILED";

export interface LatLng {
  lat: number;
  lng: number;
}

export interface User {
  id: string;
  role: Role;
  name: string;
  email: string | null;
}

export interface Session {
  user: User;
  token: string;
}

export interface OrderItem {
  name: string;
  qty: number;
  price: number | null;
}

export interface Order {
  id: string;
  status: OrderStatus;
  total: number;
  currency: string;
  payment_status: PaymentStatus;
  customer_id: string;
  restaurant_id: string;
  rider_id: string | null;
  items: OrderItem[];
  pickup: LatLng;
  dropoff: LatLng;
  eta_seconds: number | null;
  eta_at: string | null;
  promised_at: string;
  placed_at: string;
  paid_at: string | null;
  accepted_at: string | null;
  ready_at: string | null;
  assigned_at: string | null;
  picked_up_at: string | null;
  delivered_at: string | null;
  cancelled_at: string | null;
  delay_reason: string | null;
}

export interface NewOrder {
  restaurant_id: string;
  items: { name: string; qty: number; price: number }[];
  dropoff: LatLng;
}

export interface Restaurant {
  id: string;
  name: string;
  location: LatLng;
  /** From the place that was asked about. */
  distance_m: number;
}

export interface Offer {
  offer_id: string;
  order_id: string;
  expires_at: string;
  distance_m: number;
  pickup: LatLng;
  dropoff: LatLng;
  total: number;
}

export interface RouteStop extends LatLng {
  order_id: string;
  kind: "pickup" | "dropoff";
}

export interface RiderProfile {
  id: string;
  capacity: number;
  active_load: number;
  status: "online" | "offline";
  location: LatLng | null;
  last_seen_at: string | null;
  active_orders: string[];
  route: RouteStop[];
}

/** The line a delivery still has to follow. */
export interface RoadPath {
  /** `road`: follows the streets. `straight_line`: only joins the stops. */
  source: "road" | "straight_line";
  /** In driving order; empty when nothing is left to drive. */
  points: LatLng[];
}

export type TrackKind =
  | "snapshot"
  | "status"
  | "rider_assigned"
  | "rider_released"
  | "location"
  | "rider_offline";

/** One event on an order's tracking stream. Every event carries the full state. */
export interface TrackEvent {
  type: TrackKind;
  order_id: string;
  status: OrderStatus;
  rider_id: string | null;
  location: (LatLng & { updated_at: string }) | null;
  eta_seconds: number | null;
  eta_at: string | null;
  eta_source: "road" | "straight_line" | null;
  ts: string;
}

export interface SupportAnswer {
  answer: string;
  order_id: string | null;
  status: OrderStatus | null;
  intent: "WHERE_IS_MY_ORDER" | "WHY_IS_IT_LATE" | "OTHER";
  eta_seconds: number | null;
  tool_calls: { name: string }[];
  source: "llm" | "fallback";
}

export interface DelayReport {
  by_reason: Record<string, number>;
  late_active: { order_id: string; status: OrderStatus; late_secs: number; reason: string }[];
}

export interface Surge {
  cell: string;
  demand: number;
  supply: number;
  multiplier: number;
}

export interface SimulatedRider {
  id: string;
  location: LatLng;
  doing: "waiting" | "to_restaurant" | "to_customer";
  /** The way to the restaurant or door they are riding to, which is the last point. */
  ahead: LatLng[];
}

export interface SimulationRun {
  status: "running" | "passed" | "failed";
  started_at: string;
  /** Orders the run places in total. */
  orders: number;
  created: number;
  paid: number;
  ready: number;
  accepted: number;
  delivered: number;
  violations: number;
  server_errors: number;
  /** Seconds from ready to a rider. Known once the run has ended. */
  wait_p50_secs: number | null;
  wait_p95_secs: number | null;
  riders: SimulatedRider[];
  restaurants: LatLng[];
  report: string | null;
}

export interface EvalActor {
  id: string;
  token: string;
}

export interface EvalActors {
  riders: (EvalActor & { capacity: number })[];
  restaurants: EvalActor[];
  customers: EvalActor[];
}
