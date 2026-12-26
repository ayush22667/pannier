import type { OrderStatus } from "../api/types";

export function money(amount: number, currency: string): string {
  return new Intl.NumberFormat("en-IN", {
    style: "currency",
    currency,
    maximumFractionDigits: Number.isInteger(amount) ? 0 : 2,
  }).format(amount);
}

/** "under a minute", "12 min", "3 h 5 min". */
export function duration(seconds: number): string {
  if (seconds < 60) return "under a minute";
  const minutes = Math.ceil(seconds / 60);
  if (minutes < 90) return `${minutes} min`;
  const rest = minutes % 60;
  return rest === 0 ? `${Math.floor(minutes / 60)} h` : `${Math.floor(minutes / 60)} h ${rest} min`;
}

export function clock(iso: string): string {
  return new Date(iso).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
}

export function distance(metres: number): string {
  return metres < 1000 ? `${Math.round(metres / 10) * 10} m` : `${(metres / 1000).toFixed(1)} km`;
}

/** What each status means to the person waiting for the food. */
export const STATUS_LABEL: Record<OrderStatus, string> = {
  PLACED: "Waiting for payment",
  ACCEPTED: "Cooking",
  READY: "Ready for pickup",
  PICKED_UP: "On the way",
  DELIVERED: "Delivered",
  CANCELLED: "Cancelled",
};

export const isFinished = (status: OrderStatus) => status === "DELIVERED" || status === "CANCELLED";

/** The end of an id, enough to tell orders apart in a list. */
export const shortId = (id: string) => id.slice(-6);
