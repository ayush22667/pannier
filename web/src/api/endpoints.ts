// One function per API call. Components never build URLs or headers themselves.

import { request } from "./http";
import type {
  DelayReport,
  EvalActors,
  LatLng,
  NewOrder,
  Offer,
  Order,
  OrderStatus,
  Restaurant,
  RiderProfile,
  RoadPath,
  Role,
  Session,
  SimulationRun,
  SupportAnswer,
  Surge,
  User,
} from "./types";

export const auth = {
  login: (email: string, password: string) =>
    request<Session>("/api/auth/login", { body: { email, password } }),

  register: (account: {
    email: string;
    password: string;
    name: string;
    role: Exclude<Role, "admin">;
    location?: LatLng;
    capacity?: number;
  }) => request<Session>("/api/auth/register", { body: account }),

  me: (token: string) => request<{ user: User }>("/api/auth/me", { token }).then((reply) => reply.user),
};

export const orders = {
  list: (token: string) =>
    request<{ orders: Order[] }>("/api/orders", { token }).then((reply) => reply.orders),

  get: (token: string, id: string) => request<Order>(`/api/orders/${id}`, { token }),

  /** The line still to be driven for this order, from where its rider is now. */
  route: (token: string, id: string) => request<RoadPath>(`/api/orders/${id}/route`, { token }),

  /**
   * `idempotencyKey` must stay the same across retries of one attempt, so that a request whose
   * reply was lost does not create a second order.
   */
  place: (token: string, order: NewOrder, idempotencyKey: string) =>
    request<Order>("/api/orders", {
      token,
      body: order,
      headers: { "Idempotency-Key": idempotencyKey },
    }),

  setStatus: (token: string, id: string, status: OrderStatus, reason?: string) =>
    request<Order>(`/api/orders/${id}/status`, { token, body: { status, reason } }),

  /** The tracking stream's URL. `EventSource` cannot set headers, so the token rides along. */
  trackUrl: (token: string, id: string) =>
    `/api/orders/${id}/track?token=${encodeURIComponent(token)}`,
};

export const restaurants = {
  /** The restaurants within 10 km of `near`, closest first. */
  near: (token: string, near: LatLng) =>
    request<{ restaurants: Restaurant[] }>(`/api/restaurants?lat=${near.lat}&lng=${near.lng}`, { token }).then(
      (reply) => reply.restaurants,
    ),
};

export const riders = {
  profile: (token: string, id: string) => request<RiderProfile>(`/api/riders/${id}`, { token }),

  reportLocation: (token: string, id: string, at: LatLng) =>
    request<unknown>(`/api/riders/${id}/location`, { token, body: at }),

  offers: (token: string, id: string) =>
    request<{ offers: Offer[] }>(`/api/riders/${id}/offers`, { token }).then((reply) => reply.offers),

  accept: (token: string, id: string, offerId: string) =>
    request<{ order: Order }>(`/api/riders/${id}/offers/${offerId}/accept`, { token, method: "POST" }),
};

export const support = {
  ask: (token: string, question: string, orderId: string) =>
    request<SupportAnswer>("/api/support/ask", { token, body: { question, order_id: orderId } }),
};

export const admin = {
  delays: (token: string, since: Date) =>
    request<DelayReport>(`/api/admin/delays?since=${encodeURIComponent(since.toISOString())}`, { token }),

  surge: (token: string, at: LatLng) =>
    request<Surge>(`/api/admin/surge?lat=${at.lat}&lng=${at.lng}`, { token }),

  /** The latest simulation. Only there when the service runs with its eval flag on. */
  simulation: (token: string) =>
    request<{ run: SimulationRun | null }>("/api/admin/simulation", { token }).then((reply) => reply.run),

  startSimulation: (token: string) =>
    request<{ run: SimulationRun }>("/api/admin/simulation", { token, method: "POST" }).then((reply) => reply.run),
};

export const payments = {
  /** Delivers a provider event. `body` is sent byte for byte, because the signature covers it. */
  webhook: (body: string, signature: string) =>
    request<unknown>("/api/payments/webhook", { rawBody: body, headers: { "X-Signature": signature } }),
};

/** Test accounts. Only there when the service runs with its eval flag on. */
export const evalHook = {
  createActors: (counts: { riders: number; restaurants: number; customers: number }, near: LatLng, riderCapacity: number) =>
    request<EvalActors>("/api/eval/actors", {
      body: { ...counts, near, rider_capacity: riderCapacity },
    }),
};
