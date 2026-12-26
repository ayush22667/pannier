import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";

import { orders } from "../../api/endpoints";
import { describe } from "../../api/http";
import type { Order, OrderStatus } from "../../api/types";
import { clock, money, shortId } from "../../lib/format";
import { useAutopilot } from "../../demo/AutopilotContext";
import { useAccount } from "../../session/SessionContext";
import { Button, Empty, Problem } from "../../ui/parts";

/** The kitchen's lanes, left to right in the order food moves through them. */
const LANES: { title: string; holds: OrderStatus[]; empty: string }[] = [
  { title: "Waiting for payment", holds: ["PLACED"], empty: "Nothing unpaid." },
  { title: "Cooking", holds: ["ACCEPTED"], empty: "Nothing to cook right now." },
  { title: "Ready for pickup", holds: ["READY"], empty: "Nothing waiting for a rider." },
  { title: "Out for delivery", holds: ["PICKED_UP"], empty: "No orders on the road." },
];

export function KitchenPage() {
  const account = useAccount();
  const client = useQueryClient();
  const autopilot = useAutopilot();
  const piloted = autopilot.on && Boolean(account.demo);
  const key = ["orders", account.id];
  const mine = useQuery({ queryKey: key, queryFn: () => orders.list(account.token), refetchInterval: 3_000 });

  const move = useMutation({
    mutationFn: (change: { id: string; status: OrderStatus }) => orders.setStatus(account.token, change.id, change.status),
    onSuccess: () => client.invalidateQueries({ queryKey: key }),
  });

  const done = mine.data?.filter((order) => order.status === "DELIVERED" || order.status === "CANCELLED") ?? [];

  return (
    <div className="column column--wide">
      <h1>Kitchen</h1>
      {piloted && (
        <div className="panel panel--note panel--row">
          <p>The autopilot marks each paid order ready after a few seconds of cooking.</p>
          <Button onClick={() => autopilot.setOn(false)}>Run the kitchen yourself</Button>
        </div>
      )}
      <Problem>{mine.error && describe(mine.error)}</Problem>
      <Problem>{move.error && describe(move.error)}</Problem>
      {mine.data?.length === 0 && <Empty title="No orders yet">New orders appear here as soon as customers place them.</Empty>}

      <div className="board">
        {LANES.map((lane) => {
          const held = mine.data?.filter((order) => lane.holds.includes(order.status)) ?? [];
          return (
            <section key={lane.title} className="lane" aria-label={lane.title}>
              <h2>
                {lane.title} <span className="lane__count">{held.length}</span>
              </h2>
              {held.length === 0 && <p className="hint">{lane.empty}</p>}
              {held.map((order) => (
                <Ticket
                  key={order.id}
                  order={order}
                  busy={move.isPending && move.variables?.id === order.id}
                  onMove={(status) => move.mutate({ id: order.id, status })}
                />
              ))}
            </section>
          );
        })}
      </div>
      {done.length > 0 && <p className="hint">{done.length} delivered or cancelled orders are not shown.</p>}
    </div>
  );
}

function Ticket({ order, busy, onMove }: { order: Order; busy: boolean; onMove: (status: OrderStatus) => void }) {
  return (
    <article className="ticket">
      <header className="ticket__head">
        <span>Order {shortId(order.id)}</span>
        <time>{clock(order.placed_at)}</time>
      </header>
      <ul className="ticket__items">
        {order.items.map((item, index) => (
          <li key={index}>
            {item.qty} × {item.name}
          </li>
        ))}
      </ul>
      <p className="ticket__total">{money(order.total, order.currency)}</p>
      {order.status === "ACCEPTED" && (
        <Button kind="primary" busy={busy} onClick={() => onMove("READY")}>
          Mark ready
        </Button>
      )}
      {order.status === "READY" && <p className="hint">{order.rider_id ? "Rider on the way." : "Finding a rider."}</p>}
      {(order.status === "PLACED" || order.status === "ACCEPTED") && (
        <Button kind="danger" busy={busy} onClick={() => onMove("CANCELLED")}>
          Cancel order
        </Button>
      )}
    </article>
  );
}
