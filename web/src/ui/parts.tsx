// Small presentational pieces shared by every role's pages.

import type { ButtonHTMLAttributes, ReactNode } from "react";

import type { OrderStatus } from "../api/types";
import { STATUS_LABEL } from "../lib/format";

interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  /** `primary` for the one thing the page is for; `quiet` for everything else. */
  kind?: "primary" | "quiet" | "danger";
  busy?: boolean;
}

export function Button({ kind = "quiet", busy = false, disabled, children, ...rest }: ButtonProps) {
  return (
    <button type="button" className={`button button--${kind}`} disabled={disabled || busy} aria-busy={busy} {...rest}>
      {children}
    </button>
  );
}

export function StatusTag({ status }: { status: OrderStatus }) {
  return <span className={`tag tag--${status.toLowerCase()}`}>{STATUS_LABEL[status]}</span>;
}

/** An error from the service, said once, next to what caused it. */
export function Problem({ children }: { children: ReactNode }) {
  if (!children) return null;
  return (
    <p className="problem" role="alert">
      {children}
    </p>
  );
}

/** What a page shows when there is nothing yet: what is missing and what to do about it. */
export function Empty({ title, children }: { title: string; children?: ReactNode }) {
  return (
    <div className="empty">
      <p className="empty__title">{title}</p>
      {children && <p className="empty__body">{children}</p>}
    </div>
  );
}

export function Field({ label, hint, children }: { label: string; hint?: string; children: ReactNode }) {
  return (
    <label className="field">
      <span className="field__label">{label}</span>
      {children}
      {hint && <span className="field__hint">{hint}</span>}
    </label>
  );
}
