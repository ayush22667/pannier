import { useEffect, useState } from "react";

/** Must match the breakpoint in `app.css` below which the panel sits under the map. */
const WIDE = "(min-width: 52.001rem)";

/**
 * How many pixels of the map the floating panel covers on the left.
 *
 * On wide screens the panel floats over the map, and the map has to frame its pins in the
 * part that stays visible. On narrow ones the panel is below the map and covers nothing.
 */
export function useCoveredLeft(): number {
  const [wide, setWide] = useState(() => window.matchMedia(WIDE).matches);
  useEffect(() => {
    const query = window.matchMedia(WIDE);
    const update = () => setWide(query.matches);
    query.addEventListener("change", update);
    return () => query.removeEventListener("change", update);
  }, []);
  if (!wide) return 0;
  const rem = parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;
  // The panel's width plus its margin from the edge; see `--side-width` and `.split__side`.
  return 27 * rem + rem;
}
