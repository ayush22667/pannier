// Plays the restaurants and riders of a test city, so one person can watch a whole delivery
// from the customer's side. It is an ordinary client: everything it does goes through the
// same API calls a kitchen screen or a rider's phone would make.

import { orders, riders } from "../api/endpoints";
import type { LatLng } from "../api/types";
import { advanceAlong, distanceM, stepToward } from "../lib/geo";
import type { Account } from "../session/SessionContext";

/** How often each rider reports in, looks for offers and moves. */
const RIDER_TICK_MS = 3_000;
/** Demo riding speed: fast enough to watch, slow enough to follow. */
const RIDE_MPS = 24;
/** Closer than this to a stop counts as having arrived. */
const ARRIVED_M = 40;
const KITCHEN_TICK_MS = 3_000;
/** How long the kitchen "cooks" before the food is ready. */
const COOK_MS = 8_000;

interface Ride {
  position: LatLng | null;
  /** The line to the stops ahead, shortened as it is covered. */
  trail: LatLng[];
  /** Which stops `trail` was fetched for. */
  trailFor: string;
}

/** Starts playing the given accounts. The returned function stops it. */
export function startAutopilot(accounts: Account[]): () => void {
  let stopped = false;
  const timers: ReturnType<typeof setTimeout>[] = [];

  /** Runs `step` again and again, one run at a time, until stopped. A failed run is skipped. */
  const every = (ms: number, step: () => Promise<void>) => {
    const run = async () => {
      if (stopped) return;
      try {
        await step();
      } catch {
        // The next run starts from what the service says then, so nothing needs undoing.
      }
      if (!stopped) timers.push(setTimeout(() => void run(), ms));
    };
    void run();
  };

  for (const account of accounts) {
    if (account.role === "restaurant") every(KITCHEN_TICK_MS, () => cook(account));
    if (account.role === "rider") {
      const ride: Ride = { position: account.home ?? null, trail: [], trailFor: "" };
      every(RIDER_TICK_MS, () => rideOn(account, ride));
    }
  }

  return () => {
    stopped = true;
    timers.forEach(clearTimeout);
  };
}

/** Marks paid orders ready once they have been cooking for a while. */
async function cook(restaurant: Account): Promise<void> {
  const cooking = (await orders.list(restaurant.token)).filter((order) => order.status === "ACCEPTED");
  for (const order of cooking) {
    const since = order.accepted_at ? Date.now() - new Date(order.accepted_at).getTime() : 0;
    if (since >= COOK_MS) await orders.setStatus(restaurant.token, order.id, "READY");
  }
}

/** One turn of a rider: take offers, move toward the next stop, act on arriving, report in. */
async function rideOn(rider: Account, ride: Ride): Promise<void> {
  for (const offer of await riders.offers(rider.token, rider.id)) {
    await riders.accept(rider.token, rider.id, offer.offer_id);
  }

  const profile = await riders.profile(rider.token, rider.id);
  ride.position ??= profile.location;
  if (!ride.position) return; // nowhere to start from

  const stops = profile.route;
  const next = stops[0];
  if (next) {
    const stopsKey = stops.map((stop) => `${stop.order_id}:${stop.kind}`).join("|");
    if (stopsKey !== ride.trailFor) {
      // The order whose door comes last has every stop on its route.
      const last = stops[stops.length - 1]!;
      ride.trail = (await orders.route(rider.token, last.order_id)).points;
      ride.trailFor = stopsKey;
    }
    if (distanceM(ride.position, next) <= ARRIVED_M) {
      await orders.setStatus(rider.token, next.order_id, next.kind === "pickup" ? "PICKED_UP" : "DELIVERED");
    } else {
      const metres = (RIDE_MPS * RIDER_TICK_MS) / 1000;
      // The line is followed while it leads toward the stop; its last stretch may end on
      // the road beside the stop, and the rider walks the rest.
      const along = advanceAlong(ride.position, ride.trail, metres);
      const stuck = along.ahead.length === 0 && distanceM(along.at, ride.position) < 1;
      ride.position = stuck ? stepToward(ride.position, next, metres) : along.at;
      ride.trail = along.ahead;
    }
  } else {
    ride.trail = [];
    ride.trailFor = "";
  }
  await riders.reportLocation(rider.token, rider.id, ride.position);
}
