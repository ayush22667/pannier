import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useCallback, useMemo } from "react";
import { Link, useParams } from "react-router-dom";

import { orders } from "../../api/endpoints";
import { describe } from "../../api/http";
import type { Order, OrderStatus } from "../../api/types";
import { clock, duration, isFinished, money, STATUS_LABEL } from "../../lib/format";
import { distanceM } from "../../lib/geo";
import { useOrderTracking, type StreamState } from "../../realtime/useOrderTracking";
import { useAccount } from "../../session/SessionContext";
import { MapView, type Pin } from "../../ui/MapView";
import { Button, Problem } from "../../ui/parts";
import { useCoveredLeft } from "../../ui/useCoveredLeft";
import { useAutopilot } from "../../demo/AutopilotContext";
import { SupportChat } from "../support/SupportChat";
import { AwaitingPayment } from "./AwaitingPayment";

export function TrackOrderPage() {
  const account = useAccount();
  const { id = "" } = useParams();
  const client = useQueryClient();
  const coveredLeft = useCoveredLeft();
  const key = useMemo(() => ["order", id], [id]);

  const order = useQuery({ queryKey: key, queryFn: () => orders.get(account.token, id) });
  // The stream says that something changed; the order itself is read again for the details
  // (timestamps, payment) the stream does not carry.
  const refresh = useCallback(() => void client.invalidateQueries({ queryKey: key }), [client, key]);
  const { latest, state } = useOrderTracking(account.token, id, refresh);

  const cancel = useMutation({
    mutationFn: () => orders.setStatus(account.token, id, "CANCELLED", "Cancelled by the customer"),
    onSuccess: (updated) => client.setQueryData(key, updated),
  });

  const status = latest?.status ?? order.data?.status;
  const eta = latest ? latest.eta_seconds : (order.data?.eta_seconds ?? null);
  const rider = latest?.location ?? null;

  // The line the delivery follows. It changes shape when the order's stage or rider does,
  // which is in the key; while a rider is riding it is also refreshed now and then, in case
  // they left the line they were on.
  const riding = Boolean(latest?.rider_id) && status !== undefined && !isFinished(status);
  const line = useQuery({
    queryKey: ["route", id, status, latest?.rider_id ?? null],
    queryFn: () => orders.route(account.token, id),
    enabled: status !== undefined && !isFinished(status),
    refetchInterval: riding ? 20_000 : false,
    placeholderData: (previous) => previous,
  });
  // Between refreshes the rider moves along the line, so the part behind them is dropped.
  const ahead = useMemo(() => {
    const points = line.data?.points ?? [];
    if (!rider || points.length === 0) return points;
    let nearest = 0;
    points.forEach((point, index) => {
      if (distanceM(point, rider) < distanceM(points[nearest]!, rider)) nearest = index;
    });
    return [rider, ...points.slice(nearest + 1)];
  }, [line.data, rider]);

  const pins = useMemo<Pin[]>(() => {
    if (!order.data) return [];
    const shown: Pin[] = [
      { id: "restaurant", at: order.data.pickup, kind: "restaurant", label: "Restaurant" },
      { id: "door", at: order.data.dropoff, kind: "door", label: "Your door" },
    ];
    if (rider) shown.push({ id: "rider", at: rider, kind: "rider", label: "Rider" });
    return shown;
  }, [order.data, rider]);

  if (order.error) return <div className="column"><Problem>{describe(order.error)}</Problem></div>;
  if (!order.data || !status) return <p className="column hint">Loading your order…</p>;
  const canCancel = status === "PLACED" || status === "ACCEPTED";
  const unpaid = order.data.payment_status !== "PAID" && status === "PLACED";

  return (
    <div className="split">
      <MapView
        className="split__map"
        pins={pins}
        path={isFinished(status) ? [] : ahead}
        pathFollowsRoads={line.data?.source === "road"}
        coveredLeft={coveredLeft}
      />
      <div className="split__side">
        <div className="sheet__body stack">
          <Docket order={order.data} status={status} etaSeconds={eta} stream={state} riderSilent={latest?.type === "rider_offline"} />
          {unpaid && <AwaitingPayment order={order.data} onPaid={refresh} />}
          {!unpaid && <WhatNext status={status} hasRider={Boolean(latest?.rider_id ?? order.data.rider_id)} />}
          <SupportChat orderId={id} />
          {canCancel && (
            <>
              <Problem>{cancel.error && describe(cancel.error)}</Problem>
              <Button kind="danger" onClick={() => cancel.mutate()} busy={cancel.isPending}>
                Cancel order
              </Button>
            </>
          )}
          {isFinished(status) && (
            <Link className="button button--primary" to="/orders/new">
              Order again
            </Link>
          )}
        </div>
      </div>
    </div>
  );
}

/**
 * In a test city, says who has to act for the order to move on: the autopilot, or the
 * person themselves in another account. Real customers see nothing here.
 */
function WhatNext({ status, hasRider }: { status: OrderStatus; hasRider: boolean }) {
  const account = useAccount();
  const autopilot = useAutopilot();
  if (!account.demo || !autopilot.available || isFinished(status)) return null;

  const waitingFor =
    status === "ACCEPTED" ? "the restaurant to mark it ready" : status === "READY" && !hasRider ? "a rider to accept it" : "the rider";
  return (
    <div className="panel panel--note">
      {autopilot.on ? (
        <p>The autopilot is playing the restaurant and the riders. Nothing to do but watch.</p>
      ) : (
        <>
          <p>
            The autopilot is off, so this order is waiting for {waitingFor}. Switch account in the top bar to do it
            yourself.
          </p>
          <Button onClick={() => autopilot.setOn(true)}>Turn the autopilot on</Button>
        </>
      )}
    </div>
  );
}

const STREAM_NOTE: Record<StreamState, string> = {
  connecting: "Connecting…",
  live: "Live",
  reconnecting: "Reconnecting…",
  ended: "",
};

interface Stop {
  status: OrderStatus;
  at: string | null;
}

/** What each stop is called on the route, where a passed stop is something that happened. */
const STOP_NAME: Record<Exclude<OrderStatus, "CANCELLED">, { passed: string; here: string }> = {
  PLACED: { passed: "Order placed", here: "Waiting for payment" },
  ACCEPTED: { passed: "Paid and cooked", here: "Cooking" },
  READY: { passed: "Collected by the rider", here: "Ready for pickup" },
  PICKED_UP: { passed: "Rode to you", here: "On the way" },
  DELIVERED: { passed: "Delivered", here: "Delivered" },
};

function stopName(status: OrderStatus, place: "done" | "here" | "ahead"): string {
  if (status === "CANCELLED") return STATUS_LABEL.CANCELLED;
  const names = STOP_NAME[status];
  return place === "done" ? names.passed : place === "here" ? names.here : STATUS_LABEL[status];
}

/**
 * The order as a route: each status is a stop, reached top to bottom. The route line is the
 * one drawn element on the page; everything else stays plain around it.
 */
function Docket(props: { order: Order; status: OrderStatus; etaSeconds: number | null; stream: StreamState; riderSilent: boolean }) {
  const { order, status, etaSeconds, stream, riderSilent } = props;
  const stops: Stop[] = [
    { status: "PLACED", at: order.placed_at },
    { status: "ACCEPTED", at: order.accepted_at },
    { status: "READY", at: order.ready_at },
    { status: "PICKED_UP", at: order.picked_up_at },
    { status: "DELIVERED", at: order.delivered_at },
  ];
  const reached = stops.findIndex((stop) => stop.status === status);
  const finished = isFinished(status);

  return (
    <section className="docket" aria-label="Order progress">
      <header className="docket__head">
        <p className="docket__eta" aria-live="polite">
          {status === "CANCELLED" && "Cancelled"}
          {status === "DELIVERED" && "Delivered"}
          {!finished && (etaSeconds === null ? "Arrival time unknown" : `Arriving in ${duration(etaSeconds)}`)}
        </p>
        <p className="docket__sub">
          {order.items.map((item) => `${item.qty} × ${item.name}`).join(", ")} for {money(order.total, order.currency)}
        </p>
        {!finished && <p className={`docket__stream docket__stream--${stream}`}>{STREAM_NOTE[stream]}</p>}
      </header>

      {status === "CANCELLED" ? (
        <p className="hint">This order was cancelled{order.cancelled_at ? ` at ${clock(order.cancelled_at)}` : ""}.</p>
      ) : (
        <ol className="route">
          {stops.map((stop, index) => {
            const place = index < reached ? "done" : index === reached ? "here" : "ahead";
            return (
              <li key={stop.status} className={`route__stop route__stop--${place}`} aria-current={place === "here" ? "step" : undefined}>
                <span className="route__name">{stopName(stop.status, place)}</span>
                {stop.at && <time className="route__time">{clock(stop.at)}</time>}
                {place === "here" && stop.status === "READY" && (
                  <span className="route__note">{order.rider_id ? "A rider is on the way to the restaurant." : "Finding a rider."}</span>
                )}
              </li>
            );
          })}
        </ol>
      )}
      {riderSilent && !finished && <p className="problem">We've lost contact with the rider. The map shows where they were last seen.</p>}
    </section>
  );
}
