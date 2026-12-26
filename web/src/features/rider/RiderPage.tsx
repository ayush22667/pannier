import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useMemo, useState } from "react";

import { orders, riders } from "../../api/endpoints";
import { describe } from "../../api/http";
import type { LatLng, Offer, Order, OrderStatus } from "../../api/types";
import { distance, money, shortId } from "../../lib/format";
import { useAccount } from "../../session/SessionContext";
import { MapView, type Pin } from "../../ui/MapView";
import { Button, Empty, Problem } from "../../ui/parts";
import { useCoveredLeft } from "../../ui/useCoveredLeft";
import { useAutopilot } from "../../demo/AutopilotContext";
import { distanceM } from "../../lib/geo";
import { useBeacon } from "./useBeacon";

export function RiderPage() {
  const account = useAccount();
  const client = useQueryClient();
  const coveredLeft = useCoveredLeft();
  const autopilot = useAutopilot();
  // While the autopilot rides for this rider, the page only shows what it is doing: two
  // riders in one body would report two positions and race each other to every button.
  const piloted = autopilot.on && Boolean(account.demo);
  const [online, setOnline] = useState(false);
  const [selfRide, setSelfRide] = useState(true);
  const [ownPosition, setPosition] = useState<LatLng | null>(account.home ?? null);

  const profile = useQuery({
    queryKey: ["rider", account.id],
    queryFn: () => riders.profile(account.token, account.id),
    refetchInterval: piloted ? 3_000 : 5_000,
  });
  const position = piloted ? (profile.data?.location ?? ownPosition) : ownPosition;
  const carrying = useQuery({
    queryKey: ["orders", account.id],
    queryFn: () => orders.list(account.token),
    refetchInterval: 5_000,
  });
  const offers = useQuery({
    queryKey: ["offers", account.id],
    queryFn: () => riders.offers(account.token, account.id),
    refetchInterval: 1_000,
    enabled: online && !piloted,
  });

  // A rider who signs in again starts from where the service last saw them.
  useEffect(() => {
    if (!ownPosition && profile.data?.location) setPosition(profile.data.location);
  }, [ownPosition, profile.data?.location]);

  const route = profile.data?.route ?? [];
  // The order whose door is the last stop has the whole route ahead of it, so its line
  // covers every stop. It is asked for again only when the stops change, not as the rider
  // moves: the rider then simply follows the line they were given.
  const lastStop = route[route.length - 1];
  const stopsKey = route.map((stop) => `${stop.order_id}:${stop.kind}`).join("|");
  const line = useQuery({
    queryKey: ["route", account.id, stopsKey],
    queryFn: () => orders.route(account.token, lastStop!.order_id),
    enabled: lastStop !== undefined && position !== null,
    staleTime: Infinity,
  });
  /** What is left of the line, shortened as the rider covers it. */
  const [trail, setTrail] = useState<LatLng[]>([]);
  useEffect(() => {
    setTrail(lastStop === undefined ? [] : (line.data?.points ?? []));
    // A new line replaces the trail; the stops themselves are in the key above.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [line.data, stopsKey]);

  const beacon = useBeacon(account, online && !piloted, ownPosition, selfRide ? trail : null, (at, ahead) => {
    setPosition(at);
    setTrail(ahead);
  });

  const refresh = () => {
    void client.invalidateQueries({ queryKey: ["orders", account.id] });
    void client.invalidateQueries({ queryKey: ["rider", account.id] });
    void client.invalidateQueries({ queryKey: ["offers", account.id] });
  };
  const accept = useMutation({
    mutationFn: (offerId: string) => riders.accept(account.token, account.id, offerId),
    onSettled: refresh,
  });
  const move = useMutation({
    mutationFn: (change: { id: string; status: OrderStatus }) => orders.setStatus(account.token, change.id, change.status),
    onSettled: refresh,
  });

  const active = carrying.data?.filter((order) => order.status === "READY" || order.status === "PICKED_UP") ?? [];
  const pins = useMemo<Pin[]>(() => {
    const shown: Pin[] = route.map((stop, index) => ({
      id: `${stop.order_id}-${stop.kind}`,
      at: stop,
      kind: stop.kind === "pickup" ? "restaurant" : "door",
      label: `Stop ${index + 1}: ${stop.kind === "pickup" ? "collect" : "deliver"} order ${shortId(stop.order_id)}`,
    }));
    if (position) shown.push({ id: "me", at: position, kind: "rider", label: "You" });
    return shown;
  }, [route, position]);
  // Riding by hand, the trail is shortened as it is covered. Watching the autopilot, the
  // line is the one fetched for these stops, minus the part already behind the rider.
  const path = useMemo(() => {
    if (!position) return [];
    if (!piloted) return trail.length > 0 ? [position, ...trail] : [];
    const points = lastStop === undefined ? [] : (line.data?.points ?? []);
    if (points.length === 0) return [];
    let nearest = 0;
    points.forEach((point, index) => {
      if (distanceM(point, position) < distanceM(points[nearest]!, position)) nearest = index;
    });
    return [position, ...points.slice(nearest + 1)];
  }, [position, piloted, trail, line.data, lastStop]);

  const load = profile.data ? `Carrying ${profile.data.active_load} of ${profile.data.capacity}.` : "Loading…";

  return (
    <div className="split">
      <MapView
        className="split__map"
        pins={pins}
        path={path}
        pathFollowsRoads={line.data?.source === "road"}
        onPick={online || piloted ? undefined : setPosition}
        fallbackCenter={account.home}
        coveredLeft={coveredLeft}
      />
      <div className="split__side">
        <div className="sheet__body stack">
          {piloted ? (
            <>
              <header>
                <h1>On autopilot</h1>
                <p className="hint">{load}</p>
              </header>
              <div className="panel panel--note">
                <p>The autopilot accepts offers, rides and delivers for this rider. This page shows what it's doing.</p>
                <Button onClick={() => autopilot.setOn(false)}>Ride yourself</Button>
              </div>
            </>
          ) : (
            <>
              <header className="duty">
                <div>
                  <h1>{online ? "You're online" : "You're offline"}</h1>
                  <p className="hint">
                    {load}
                    {!position && " Click the map to set where you are."}
                  </p>
                </div>
                <Button kind={online ? "quiet" : "primary"} disabled={!position} onClick={() => setOnline((was) => !was)}>
                  {online ? "Go offline" : "Go online"}
                </Button>
              </header>
              <label className="check">
                <input type="checkbox" checked={selfRide} onChange={(e) => setSelfRide(e.target.checked)} />
                Ride to the next stop by itself
              </label>
              <Problem>{beacon.problem}</Problem>
              <Problem>{accept.error && describe(accept.error)}</Problem>
              <Problem>{move.error && describe(move.error)}</Problem>

              <section aria-label="Offers" className="stack">
                <h2>Offers</h2>
                {!online && <p className="hint">Go online to be offered orders.</p>}
                {online && offers.data?.length === 0 && (
                  <p className="hint">No offers right now. They appear here the moment an order nearby is ready.</p>
                )}
                {offers.data?.map((offer) => (
                  <OfferCard key={offer.offer_id} offer={offer} busy={accept.isPending} onAccept={() => accept.mutate(offer.offer_id)} />
                ))}
              </section>
            </>
          )}

          <section aria-label="Deliveries" className="stack">
            <h2>{piloted ? "In the bag" : "Your deliveries"}</h2>
            {active.length === 0 && <Empty title="Nothing in the bag">Accepted orders show up here with their next step.</Empty>}
            {active.map((order) => (
              <Delivery
                key={order.id}
                order={order}
                busy={move.isPending}
                onMove={piloted ? undefined : (status) => move.mutate({ id: order.id, status })}
              />
            ))}
          </section>
        </div>
      </div>
    </div>
  );
}

/** An offer and the time left to take it. The bar empties as the 30 seconds run out. */
function OfferCard({ offer, busy, onAccept }: { offer: Offer; busy: boolean; onAccept: () => void }) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 250);
    return () => clearInterval(timer);
  }, []);
  const left = Math.max(0, new Date(offer.expires_at).getTime() - now);

  return (
    <article className="offer">
      <p className="offer__main">
        Collect {distance(offer.distance_m)} away, worth {money(offer.total, "INR")}
      </p>
      <div className="offer__clock" role="timer" aria-label={`${Math.ceil(left / 1000)} seconds left to accept`}>
        <span style={{ width: `${Math.min(100, (left / 30_000) * 100)}%` }} />
      </div>
      <Button kind="primary" busy={busy} disabled={left === 0} onClick={onAccept}>
        Accept offer
      </Button>
    </article>
  );
}

/** `onMove` left out makes the ticket read-only. */
function Delivery({ order, busy, onMove }: { order: Order; busy: boolean; onMove?: (status: OrderStatus) => void }) {
  const collecting = order.status === "READY";
  return (
    <article className="ticket">
      <header className="ticket__head">
        <span>Order {shortId(order.id)}</span>
        <span>{collecting ? "Collect from restaurant" : "Deliver to customer"}</span>
      </header>
      <ul className="ticket__items">
        {order.items.map((item, index) => (
          <li key={index}>
            {item.qty} × {item.name}
          </li>
        ))}
      </ul>
      {onMove && (
        <Button kind="primary" busy={busy} onClick={() => onMove(collecting ? "PICKED_UP" : "DELIVERED")}>
          {collecting ? "Mark picked up" : "Mark delivered"}
        </Button>
      )}
    </article>
  );
}
