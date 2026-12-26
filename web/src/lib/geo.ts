import type { LatLng } from "../api/types";

const EARTH_RADIUS_M = 6_371_008.8;
const toRadians = (degrees: number) => (degrees * Math.PI) / 180;

/** Great-circle distance in metres. */
export function distanceM(a: LatLng, b: LatLng): number {
  const dLat = toRadians(b.lat - a.lat) / 2;
  const dLng = toRadians(b.lng - a.lng) / 2;
  const h = Math.sin(dLat) ** 2 + Math.cos(toRadians(a.lat)) * Math.cos(toRadians(b.lat)) * Math.sin(dLng) ** 2;
  return 2 * EARTH_RADIUS_M * Math.asin(Math.min(1, Math.sqrt(h)));
}

/** The point `metres` along the straight line from `from` to `to`, or `to` if it is nearer. */
export function stepToward(from: LatLng, to: LatLng, metres: number): LatLng {
  const left = distanceM(from, to);
  if (left <= metres) return to;
  const share = metres / left;
  return { lat: from.lat + (to.lat - from.lat) * share, lng: from.lng + (to.lng - from.lng) * share };
}

/**
 * Travels `metres` from `from` along `line`, turning where the line turns.
 *
 * Returns where that ends and the part of the line still ahead. Running out of line ends at
 * its last point.
 */
export function advanceAlong(from: LatLng, line: LatLng[], metres: number): { at: LatLng; ahead: LatLng[] } {
  let at = from;
  let left = metres;
  let next = 0;
  while (next < line.length) {
    const corner = line[next]!;
    const toCorner = distanceM(at, corner);
    if (toCorner > left) {
      return { at: stepToward(at, corner, left), ahead: line.slice(next) };
    }
    at = corner;
    left -= toCorner;
    next += 1;
  }
  return { at, ahead: [] };
}

/** Moves a point by metres north and east; accurate at city scale. */
export function offsetM(at: LatLng, north: number, east: number): LatLng {
  const metresPerDegree = (EARTH_RADIUS_M * Math.PI) / 180;
  return {
    lat: at.lat + north / metresPerDegree,
    lng: at.lng + east / (metresPerDegree * Math.cos(toRadians(at.lat))),
  };
}
