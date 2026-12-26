import { NavLink, Outlet, useNavigate } from "react-router-dom";

import type { Role } from "../api/types";
import { useAutopilot } from "../demo/AutopilotContext";
import { useSession } from "../session/SessionContext";

/** Where each role's work happens. The first entry is that role's home. */
export const HOME: Record<Role, { to: string; label: string }[]> = {
  customer: [
    { to: "/orders/new", label: "Order food" },
    { to: "/orders", label: "My orders" },
  ],
  restaurant: [{ to: "/kitchen", label: "Kitchen" }],
  rider: [{ to: "/ride", label: "Deliveries" }],
  admin: [{ to: "/ops", label: "Operations" }],
};

/** The frame around every signed-in page: where you are, and who you are acting as. */
export function Shell() {
  const { account, accounts, switchTo, signOut } = useSession();
  const autopilot = useAutopilot();
  const navigate = useNavigate();
  if (!account) return null;

  const change = (id: string) => {
    if (id === "+") {
      navigate("/signin");
      return;
    }
    switchTo(id);
    navigate("/");
  };

  return (
    <div className="shell">
      <header className="bar">
        <span className="bar__name">Pannier</span>
        <nav className="bar__nav" aria-label="Sections">
          {HOME[account.role].map((link) => (
            <NavLink key={link.to} to={link.to} end className="bar__link">
              {link.label}
            </NavLink>
          ))}
        </nav>
        {autopilot.available && (
          <label className="toggle" title="Plays the test city's restaurants and riders for you">
            <input type="checkbox" role="switch" checked={autopilot.on} onChange={(event) => autopilot.setOn(event.target.checked)} />
            <span className="toggle__track" aria-hidden="true" />
            Autopilot
          </label>
        )}
        <label className="bar__who">
          <span className="visually-hidden">Acting as</span>
          <select value={account.id} onChange={(event) => change(event.target.value)}>
            {accounts.map((known) => (
              <option key={known.id} value={known.id}>
                {known.name}
              </option>
            ))}
            <option value="+">Add an account…</option>
          </select>
        </label>
        <button type="button" className="bar__out" onClick={signOut}>
          Sign out
        </button>
      </header>
      <main className="page">
        <Outlet />
      </main>
    </div>
  );
}
