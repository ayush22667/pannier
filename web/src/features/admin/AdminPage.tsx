import { useQuery } from "@tanstack/react-query";
import { useMemo, useState } from "react";

import { admin } from "../../api/endpoints";
import { describe } from "../../api/http";
import type { LatLng } from "../../api/types";
import { duration, shortId, STATUS_LABEL } from "../../lib/format";
import { useAccount } from "../../session/SessionContext";
import { MapView, type Pin } from "../../ui/MapView";
import { Empty, Field, Problem } from "../../ui/parts";
import { useCoveredLeft } from "../../ui/useCoveredLeft";
import { SimulationPanel, useSimulation } from "./Simulation";

/** Where the map looks until an area is picked. */
const START = { lat: 12.9716, lng: 77.5946 };

const WINDOWS = [
  { label: "Last hour", hours: 1 },
  { label: "Last 24 hours", hours: 24 },
  { label: "Last 7 days", hours: 168 },
];

/** `RIDER_PICKUP_DELAY` to "Rider pickup delay". */
const plain = (reason: string) => {
  const words = reason.toLowerCase().replace(/_/g, " ");
  return words.charAt(0).toUpperCase() + words.slice(1);
};

export function AdminPage() {
  const account = useAccount();
  const coveredLeft = useCoveredLeft();
  const [hours, setHours] = useState(24);
  const [probe, setProbe] = useState<LatLng | null>(null);
  const simulation = useSimulation();
  const run = simulation.data;

  // Rounded to the minute so the query key stays the same between refetches.
  const since = useMemo(() => new Date(Math.floor(Date.now() / 60_000) * 60_000 - hours * 3_600_000), [hours]);
  const delays = useQuery({
    queryKey: ["delays", hours],
    queryFn: () => admin.delays(account.token, since),
    refetchInterval: 15_000,
  });
  const surge = useQuery({
    queryKey: ["surge", probe],
    queryFn: () => admin.surge(account.token, probe!),
    enabled: probe !== null,
    refetchInterval: 10_000,
  });

  const reasons = Object.entries(delays.data?.by_reason ?? {}).sort((a, b) => b[1] - a[1]);
  const delivered = reasons.reduce((sum, [, count]) => sum + count, 0);
  // The simulation has a city of its own, so the map shows one or the other.
  const pins = useMemo<Pin[]>(() => {
    if (run?.status === "running") {
      return run.riders
        .map((rider) => ({ id: rider.id, at: rider.location, kind: "dot" as const, label: "Simulated rider" }))
        .sort((a, b) => a.id.localeCompare(b.id));
    }
    return probe ? [{ id: "probe", at: probe, kind: "point", label: "Measured here" }] : [];
  }, [run, probe]);

  return (
    <div className="split">
      <div className="split__side stack">
        <h1>Operations</h1>
        <SimulationPanel simulation={simulation} />
        <Field label="Deliveries from">
          <select value={hours} onChange={(e) => setHours(Number(e.target.value))}>
            {WINDOWS.map((option) => (
              <option key={option.hours} value={option.hours}>
                {option.label}
              </option>
            ))}
          </select>
        </Field>
        <Problem>{delays.error && describe(delays.error)}</Problem>

        <section className="stack" aria-label="Delivered orders by delay reason">
          <h2>Why deliveries ran late</h2>
          {delivered === 0 && <Empty title="No deliveries in this period" />}
          <ul className="bars">
            {reasons.map(([reason, count]) => (
              <li key={reason}>
                <span>{reason === "NONE" ? "On time" : plain(reason)}</span>
                <span className="bars__track">
                  <span className={reason === "NONE" ? "bars__fill bars__fill--ok" : "bars__fill"} style={{ width: `${(count / delivered) * 100}%` }} />
                </span>
                <span className="bars__count">{count}</span>
              </li>
            ))}
          </ul>
        </section>

        <section className="stack" aria-label="Orders late right now">
          <h2>Late right now</h2>
          {delays.data?.late_active.length === 0 && <p className="hint">No order is past its promised time.</p>}
          <ul className="rows">
            {delays.data?.late_active.map((late) => (
              <li key={late.order_id} className="row row--static">
                <span className="row__main">Order {shortId(late.order_id)}</span>
                <span className="row__meta">
                  {STATUS_LABEL[late.status]}, {duration(late.late_secs)} late: {plain(late.reason).toLowerCase()}
                </span>
              </li>
            ))}
          </ul>
        </section>

        <section className="stack" aria-label="Demand and supply">
          <h2>Demand against riders</h2>
          {!probe && <p className="hint">Click the map to measure an area.</p>}
          <Problem>{surge.error && describe(surge.error)}</Problem>
          {surge.data && (
            <dl className="facts">
              <div>
                <dt>Orders waiting</dt>
                <dd>{surge.data.demand}</dd>
              </div>
              <div>
                <dt>Riders online</dt>
                <dd>{surge.data.supply}</dd>
              </div>
              <div>
                <dt>Search widened by</dt>
                <dd>{surge.data.multiplier.toFixed(2)}×</dd>
              </div>
            </dl>
          )}
        </section>
      </div>
      <MapView className="split__map" pins={pins} onPick={setProbe} fallbackCenter={START} coveredLeft={coveredLeft} />
    </div>
  );
}
