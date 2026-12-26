import { useEffect, useRef, useState } from "react";

import { riders } from "../../api/endpoints";
import { describe } from "../../api/http";
import type { LatLng } from "../../api/types";
import { advanceAlong } from "../../lib/geo";
import type { Account } from "../../session/SessionContext";

/** How often a rider's phone reports where it is. Silent for 60 seconds means offline. */
const PING_MS = 5_000;
/** Cycling speed for the self-riding demo, in metres per second. */
const RIDE_MPS = 12;

interface Beacon {
  /** Why the last ping failed, if it did. */
  problem: string | null;
}

/**
 * While `online`, reports the rider's position every five seconds.
 *
 * With a `trail` (the line to the next stops), the rider also moves along it between pings,
 * turning where the road turns. That lets one person demonstrate a delivery without cycling
 * across town. A real rider app would read the phone's GPS here instead; nothing else on the
 * page would change.
 *
 * `onMove` gets the new position and what is left of the trail.
 */
export function useBeacon(
  account: Account,
  online: boolean,
  position: LatLng | null,
  trail: LatLng[] | null,
  onMove: (at: LatLng, ahead: LatLng[]) => void,
): Beacon {
  const [problem, setProblem] = useState<string | null>(null);
  // The interval must see the latest values without being restarted by each of them.
  const latest = useRef({ position, trail, onMove });
  latest.current = { position, trail, onMove };

  useEffect(() => {
    if (!online) return;
    let stopped = false;

    const ping = async () => {
      const { position: here, trail: line, onMove: move } = latest.current;
      if (!here) return;
      let next = here;
      if (line && line.length > 0) {
        const moved = advanceAlong(here, line, (RIDE_MPS * PING_MS) / 1000);
        next = moved.at;
        move(moved.at, moved.ahead);
      }
      try {
        await riders.reportLocation(account.token, account.id, next);
        if (!stopped) setProblem(null);
      } catch (error) {
        if (!stopped) setProblem(describe(error));
      }
    };

    void ping(); // going online is itself a report
    const timer = setInterval(() => void ping(), PING_MS);
    return () => {
      stopped = true;
      clearInterval(timer);
    };
  }, [online, account.id, account.token]);

  return { problem };
}
