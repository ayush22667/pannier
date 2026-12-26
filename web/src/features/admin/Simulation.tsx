import { useMutation, useQuery, useQueryClient, type UseQueryResult } from "@tanstack/react-query";

import { admin } from "../../api/endpoints";
import { ApiError, describe } from "../../api/http";
import type { SimulatedRider, SimulationRun } from "../../api/types";
import { useAccount } from "../../session/SessionContext";
import type { Pin, PinKind, Trail } from "../../ui/MapView";
import { Button, Problem } from "../../ui/parts";

const KEY = ["simulation"];

const RIDER_PIN: Record<SimulatedRider["doing"], PinKind> = {
  waiting: "waiting",
  to_restaurant: "fetching",
  to_customer: "delivering",
};

const LEGEND = [
  { label: "Restaurant", colour: "var(--canvas)" },
  { label: "Customer's door", colour: "var(--ink)" },
  { label: "Fetching the food", colour: "var(--turmeric)" },
  { label: "Delivering it", colour: "var(--lane)" },
  { label: "Free rider", colour: "var(--ink-soft)" },
];

/** The simulated city as the map draws it: who is where, and where they are going. */
export function cityOf(run: SimulationRun): { pins: Pin[]; trails: Trail[] } {
  const pins: Pin[] = run.restaurants.map((at, index) => ({
    id: `restaurant-${run.started_at}-${index}`,
    at,
    kind: "restaurant",
    label: "Restaurant",
  }));
  const trails: Trail[] = [];
  for (const { id, location, doing, ahead } of run.riders) {
    pins.push({ id, at: location, kind: RIDER_PIN[doing], label: "Rider" });
    const stop = ahead[ahead.length - 1];
    if (!stop) continue;
    const delivering = doing === "to_customer";
    trails.push({ kind: delivering ? "delivering" : "fetching", points: [location, ...ahead] });
    if (delivering) pins.push({ id: `door-${id}`, at: stop, kind: "home", label: "Customer" });
  }
  return { pins, trails };
}

/** The latest simulation, followed closely while it runs. */
export function useSimulation() {
  const account = useAccount();
  return useQuery({
    queryKey: KEY,
    queryFn: () => admin.simulation(account.token),
    refetchInterval: (query) => (query.state.data?.status === "running" ? 1_000 : false),
  });
}

export function SimulationPanel({ simulation }: { simulation: UseQueryResult<SimulationRun | null> }) {
  const account = useAccount();
  const queries = useQueryClient();
  const start = useMutation({
    mutationFn: () => admin.startSimulation(account.token),
    onSuccess: (run) => queries.setQueryData(KEY, run),
    // Somebody else may have started one: show theirs.
    onError: () => queries.invalidateQueries({ queryKey: KEY }),
  });

  // The service runs without its test hooks, and so without a simulator.
  if (simulation.error instanceof ApiError && simulation.error.status === 404) return null;

  const run = simulation.data;
  const running = run?.status === "running";
  const problem = start.error ?? simulation.error;
  return (
    <section className="stack" aria-label="Simulation">
      <h2>Simulation</h2>
      <p className="hint">100 riders deliver 200 orders in a city of their own. It takes two to five minutes.</p>
      <Button kind="primary" busy={running || start.isPending} onClick={() => start.mutate()}>
        {running ? "Simulation running…" : "Run simulation"}
      </Button>
      <Problem>{problem && describe(problem)}</Problem>
      {run && <Result run={run} />}
    </section>
  );
}

function Result({ run }: { run: SimulationRun }) {
  const steps = [
    { label: "Placed", count: run.created },
    { label: "Accepted by a rider", count: run.accepted },
    { label: "Delivered", count: run.delivered },
  ];
  return (
    <>
      <ul className="bars">
        {steps.map(({ label, count }) => (
          <li key={label}>
            <span>{label}</span>
            <span className="bars__track">
              <span className="bars__fill bars__fill--ok" style={{ width: `${Math.min(100, (count / run.orders) * 100)}%` }} />
            </span>
            <span className="bars__count">{count}</span>
          </li>
        ))}
      </ul>
      <dl className="facts">
        <div>
          <dt>Rule violations</dt>
          <dd>{run.violations}</dd>
        </div>
        <div>
          <dt>Server errors</dt>
          <dd>{run.server_errors}</dd>
        </div>
        {run.wait_p50_secs !== null && (
          <div>
            <dt>Typical wait for a rider</dt>
            <dd>{run.wait_p50_secs.toFixed(1)}s</dd>
          </div>
        )}
      </dl>
      {run.status === "running" && (
        <ul className="legend" aria-label="What the map shows">
          {LEGEND.map(({ label, colour }) => (
            <li key={label}>
              <span className="legend__dot" style={{ background: colour }} />
              {label}
            </li>
          ))}
        </ul>
      )}
      {run.status !== "running" && (
        <p role="status">
          {run.status === "passed"
            ? "Passed: no order had two riders, and no rider was overloaded."
            : "Failed. The report says why."}
        </p>
      )}
      {run.report && (
        <details>
          <summary>Full report</summary>
          <pre className="report">{run.report}</pre>
        </details>
      )}
    </>
  );
}
