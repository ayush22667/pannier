import { useQuery } from "@tanstack/react-query";
import { Link } from "react-router-dom";

import { orders } from "../../api/endpoints";
import { describe } from "../../api/http";
import { clock, duration, isFinished, money, shortId } from "../../lib/format";
import { useAccount } from "../../session/SessionContext";
import { Empty, Problem, StatusTag } from "../../ui/parts";

export function CustomerOrdersPage() {
  const account = useAccount();
  const mine = useQuery({
    queryKey: ["orders", account.id],
    queryFn: () => orders.list(account.token),
    refetchInterval: 10_000,
  });

  return (
    <div className="column">
      <h1>My orders</h1>
      <Problem>{mine.error && describe(mine.error)}</Problem>
      {mine.data?.length === 0 && (
        <Empty title="You haven't ordered anything yet">
          <Link to="/orders/new">Order food</Link> and it will show up here.
        </Empty>
      )}
      <ul className="rows">
        {mine.data?.map((order) => (
          <li key={order.id}>
            <Link to={`/orders/${order.id}`} className="row">
              <span className="row__main">
                {order.items.map((item) => `${item.qty} × ${item.name}`).join(", ") || `Order ${shortId(order.id)}`}
              </span>
              <span className="row__meta">
                {money(order.total, order.currency)}, placed {clock(order.placed_at)}
                {!isFinished(order.status) && order.eta_seconds !== null && `, arriving in ${duration(order.eta_seconds)}`}
              </span>
              <StatusTag status={order.status} />
            </Link>
          </li>
        ))}
      </ul>
    </div>
  );
}
