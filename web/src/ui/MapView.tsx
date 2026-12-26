import L from "leaflet";
import "leaflet/dist/leaflet.css";
import { useEffect, useRef } from "react";

import type { LatLng } from "../api/types";

export type PinKind = "restaurant" | "door" | "rider" | "point" | CrowdKind;

/** Smaller pins for showing many at once. They come and go, so the view is not fitted to them. */
type CrowdKind = "waiting" | "fetching" | "delivering" | "home";

const CROWD_SIZE: Record<CrowdKind, number> = { waiting: 12, fetching: 26, delivering: 26, home: 20 };
const isCrowd = (kind: PinKind): kind is CrowdKind => kind in CROWD_SIZE;

export interface Pin {
  id: string;
  at: LatLng;
  kind: PinKind;
  label: string;
}

export interface Trail {
  kind: "fetching" | "delivering";
  points: LatLng[];
}

const TRAIL_KINDS = ["fetching", "delivering"] as const;

interface Props {
  pins: Pin[];
  /** Drawn as a line through the points, in order. */
  path?: LatLng[];
  /** Many thin lines at once, for example every rider's way to their next stop. */
  trails?: Trail[];
  /** Whether `path` traces the streets. A line that only joins stops is drawn dotted. */
  pathFollowsRoads?: boolean;
  /** Called with the place a person clicked. Leaving it out makes the map read-only. */
  onPick?: (at: LatLng) => void;
  /** Where to look before there is anything to show. */
  fallbackCenter?: LatLng;
  /**
   * Screen space, in pixels, that something else covers on the left (a floating panel).
   * Pins are framed in what is left, so none of them hides behind it.
   */
  coveredLeft?: number;
  className?: string;
}

const WORLD: LatLng = { lat: 20, lng: 0 };

/** Reframing jumps instead of gliding: nothing is left moving if the page is left mid-way. */
const STILL = { animate: false } as const;

// One small drawing per kind of place, so a pin says what it is without a legend.
const BIKE =
  '<circle cx="6" cy="16.5" r="3.2"/><circle cx="18" cy="16.5" r="3.2"/><path d="m6 16.5 3.5-7H15l3 7M9.5 9.5 12 16.5M13.5 6.5H16"/>';
const HOUSE = '<path d="M4 11.5 12 4l8 7.5M6.5 10v9.5h11V10M10 19.5v-5h4v5"/>';
const GLYPH: Record<PinKind, string> = {
  restaurant:
    '<path d="M7 3v7a2 2 0 0 0 2 2v9M11 3v7a2 2 0 0 1-2 2M9 3v6M16 21v-7m0 0c-1.7 0-3-1.6-3-5s1.3-6 3-6v11Z"/>',
  door: HOUSE,
  rider: BIKE,
  point: '<circle cx="12" cy="12" r="4"/>',
  waiting: "",
  fetching: BIKE,
  delivering: BIKE,
  home: HOUSE,
};

function icon(kind: PinKind, label: string): L.DivIcon {
  const size = isCrowd(kind) ? CROWD_SIZE[kind] : 36;
  const crowd = isCrowd(kind) ? " pin--crowd" : "";
  return L.divIcon({
    className: "",
    html: `<span class="pin pin--${kind}${crowd}" title="${label.replace(/"/g, "&quot;")}"><svg viewBox="0 0 24 24" aria-hidden="true">${GLYPH[kind]}</svg></span>`,
    iconSize: [size, size],
    iconAnchor: [size / 2, size / 2],
  });
}

/**
 * A Leaflet map driven by props. React owns the data; Leaflet owns the DOM inside the box.
 *
 * Markers are kept between renders and moved, not rebuilt, so a rider's pin glides to its
 * next position (the glide itself is a CSS transition) instead of blinking there.
 */
export function MapView({
  pins,
  path,
  trails,
  pathFollowsRoads = false,
  onPick,
  fallbackCenter,
  coveredLeft = 0,
  className,
}: Props) {
  const box = useRef<HTMLDivElement>(null);
  const map = useRef<L.Map | null>(null);
  const markers = useRef(new Map<string, { marker: L.Marker; kind: PinKind }>());
  const line = useRef<L.Polyline | null>(null);
  /** One Leaflet line per kind, made of many separate stretches. */
  const trailLines = useRef(new Map<Trail["kind"], L.Polyline>());
  /** The set of pins the view was last fitted to; `null` until the first fit. */
  const framed = useRef<string | null>(null);
  const pick = useRef(onPick);
  pick.current = onPick;

  useEffect(() => {
    if (!box.current) return;
    const created = L.map(box.current, { zoomControl: false, attributionControl: true });
    L.control.zoom({ position: "bottomright" }).addTo(created);
    // OpenStreetMap's own tiles need no key. They are toned down in CSS (`.map-tiles`), so
    // the route and the pins are what stand out.
    L.tileLayer("https://{s}.tile.openstreetmap.org/{z}/{x}/{y}.png", {
      maxZoom: 19,
      className: "map-tiles",
      attribution: "&copy; OpenStreetMap contributors",
    }).addTo(created);
    created.on("click", (event) => {
      // Zoomed out, the world repeats sideways and a click can land at longitude 250.
      // Wrapping brings it back to the same place between -180 and 180.
      const at = event.latlng.wrap();
      pick.current?.({ lat: at.lat, lng: at.lng });
    });
    map.current = created;
    // A new map has no view and no markers yet, whatever an earlier one had.
    framed.current = null;
    markers.current.clear();
    line.current = null;
    trailLines.current.clear();
    // Leaflet measures its box once. Tell it whenever the layout gives the box a new size.
    // A notice already queued when the page is left must not reach a map that is gone.
    let gone = false;
    const resized = new ResizeObserver(() => {
      if (!gone) created.invalidateSize();
    });
    resized.observe(box.current);
    return () => {
      gone = true;
      resized.disconnect();
      // Ends any pan or zoom in flight; left running, it would touch the map after it is gone.
      created.stop();
      created.off();
      created.remove();
      map.current = null;
    };
  }, []);

  useEffect(() => {
    const target = map.current;
    if (!target) return;

    // The line.
    const corners = (path ?? []).map((point) => [point.lat, point.lng] as L.LatLngTuple);
    const lineClass = pathFollowsRoads ? "route-line route-line--road" : "route-line";
    if (corners.length < 2) {
      line.current?.remove();
      line.current = null;
    } else if (line.current && line.current.options.className === lineClass) {
      line.current.setLatLngs(corners);
    } else {
      line.current?.remove();
      line.current = L.polyline(corners, { className: lineClass, interactive: false }).addTo(target);
    }

    for (const kind of TRAIL_KINDS) {
      const stretches = (trails ?? [])
        .filter((trail) => trail.kind === kind)
        .map((trail) => trail.points.map((point) => [point.lat, point.lng] as L.LatLngTuple));
      const drawn = trailLines.current.get(kind);
      if (drawn) {
        drawn.setLatLngs(stretches);
      } else if (stretches.length > 0) {
        const added = L.polyline(stretches, { className: `trail trail--${kind}`, interactive: false }).addTo(target);
        trailLines.current.set(kind, added);
      }
    }

    // The pins: move the ones that stayed, add the new, drop the gone.
    const wanted = new Set(pins.map((pin) => pin.id));
    for (const [id, held] of markers.current) {
      if (!wanted.has(id)) {
        held.marker.remove();
        markers.current.delete(id);
      }
    }
    for (const pin of pins) {
      const held = markers.current.get(pin.id);
      if (held && held.kind === pin.kind) {
        held.marker.setLatLng([pin.at.lat, pin.at.lng]);
      } else {
        held?.marker.remove();
        const marker = L.marker([pin.at.lat, pin.at.lng], {
          icon: icon(pin.kind, pin.label),
          keyboard: false,
          interactive: false,
          // The rider rides on top of the places they visit.
          zIndexOffset: pin.kind === "rider" || pin.kind === "fetching" || pin.kind === "delivering" ? 1000 : 0,
        }).addTo(target);
        markers.current.set(pin.id, { marker, kind: pin.kind });
      }
    }

    // Reframe only when the set of pins changes, not every time the rider moves: a map
    // that recentres under a person's cursor is unusable. An empty map is framed by where
    // it was told to look, so it has a view from the start.
    const anchors = pins.filter((pin) => !isCrowd(pin.kind));
    const shape =
      anchors.length > 0
        ? anchors.map((pin) => pin.id).join("|")
        : `nothing@${fallbackCenter?.lat ?? ""},${fallbackCenter?.lng ?? ""}`;
    if (shape === framed.current) return;
    framed.current = shape;
    const first = anchors[0];
    const room: L.FitBoundsOptions = {
      paddingTopLeft: [coveredLeft + 56, 72],
      paddingBottomRight: [56, 56],
      maxZoom: 16,
      ...STILL,
    };
    if (!first) {
      const centre = fallbackCenter ?? WORLD;
      target.setView([centre.lat, centre.lng], fallbackCenter ? 14 : 2, STILL);
    } else {
      // One pin is framed like many: as bounds, so the covered part is respected too.
      const bounds = L.latLngBounds(anchors.map((pin) => [pin.at.lat, pin.at.lng] as L.LatLngTuple));
      target.fitBounds(anchors.length === 1 ? bounds.pad(0.002) : bounds, { ...room, maxZoom: anchors.length === 1 ? 15 : 16 });
    }
  }, [pins, path, trails, pathFollowsRoads, fallbackCenter, coveredLeft]);

  return (
    <div
      ref={box}
      className={`map ${onPick ? "map--pickable" : ""} ${className ?? ""}`}
      role="application"
      aria-label={onPick ? "Map. Click to choose a place." : "Map"}
    />
  );
}
