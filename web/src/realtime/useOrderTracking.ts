import { useEffect, useState } from "react";

import { orders } from "../api/endpoints";
import type { TrackEvent } from "../api/types";
import { isFinished } from "../lib/format";

export type StreamState = "connecting" | "live" | "reconnecting" | "ended";

export interface Tracking {
  /** The latest event. Each one is the full state, so nothing older is kept. */
  latest: TrackEvent | null;
  state: StreamState;
}

/**
 * Follows one order on its Server-Sent Events stream.
 *
 * The browser reconnects by itself after a drop, and the service opens every connection
 * with a snapshot, so a reconnect needs no catching up here. The stream is closed once the
 * order is finished: the service ends it then, and without the close the browser would
 * keep reopening it.
 *
 * `onChange` is called when something other than the rider's position changed, which is the
 * moment to refetch whatever else shows the order.
 */
export function useOrderTracking(token: string, orderId: string, onChange?: (event: TrackEvent) => void): Tracking {
  const [tracking, setTracking] = useState<Tracking>({ latest: null, state: "connecting" });

  useEffect(() => {
    setTracking({ latest: null, state: "connecting" });
    const stream = new EventSource(orders.trackUrl(token, orderId));

    stream.onmessage = (message) => {
      let event: TrackEvent;
      try {
        event = JSON.parse(message.data as string) as TrackEvent;
      } catch {
        return; // not ours to interpret
      }
      const finished = isFinished(event.status);
      if (finished) stream.close();
      setTracking({ latest: event, state: finished ? "ended" : "live" });
      if (event.type !== "location") onChange?.(event);
    };
    stream.onerror = () => {
      // CLOSED means the browser gave up (a 401 or 404); otherwise it is already retrying.
      const gaveUp = stream.readyState === EventSource.CLOSED;
      setTracking((current) =>
        current.state === "ended" ? current : { ...current, state: gaveUp ? "ended" : "reconnecting" },
      );
    };
    return () => stream.close();
    // `onChange` is left out on purpose: a new callback must not reopen the stream.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [token, orderId]);

  return tracking;
}
