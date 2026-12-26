import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from "react";

import { useSession } from "../session/SessionContext";
import { startAutopilot } from "./autopilot";

interface AutopilotValue {
  /** Whether this browser holds test-city accounts the autopilot could play. */
  available: boolean;
  /** Whether it is playing them in this tab. */
  on: boolean;
  setOn: (on: boolean) => void;
}

// Per tab: two tabs both playing the same riders would have them accept and report twice.
const KEY = "pannier.autopilot";

const AutopilotContext = createContext<AutopilotValue | null>(null);

/**
 * Runs the autopilot above the pages, so it keeps going whichever account the tab is showing.
 * That is what lets one tab place an order as the customer and then just watch.
 */
export function AutopilotProvider({ children }: { children: ReactNode }) {
  const { accounts } = useSession();
  const [on, setOnState] = useState(() => sessionStorage.getItem(KEY) === "on");

  const played = useMemo(
    () => accounts.filter((account) => account.demo && (account.role === "rider" || account.role === "restaurant")),
    [accounts],
  );
  const available = played.length > 0;

  useEffect(() => {
    if (!on || !available) return;
    return startAutopilot(played);
  }, [on, available, played]);

  const setOn = useCallback((next: boolean) => {
    sessionStorage.setItem(KEY, next ? "on" : "off");
    setOnState(next);
  }, []);

  const value = useMemo(() => ({ available, on: on && available, setOn }), [available, on, setOn]);
  return <AutopilotContext.Provider value={value}>{children}</AutopilotContext.Provider>;
}

export function useAutopilot(): AutopilotValue {
  const value = useContext(AutopilotContext);
  if (!value) throw new Error("useAutopilot needs an AutopilotProvider above it");
  return value;
}
