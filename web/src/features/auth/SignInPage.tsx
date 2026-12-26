import { useMutation } from "@tanstack/react-query";
import { useState, type FormEvent } from "react";
import { useNavigate } from "react-router-dom";

import { auth, evalHook, riders } from "../../api/endpoints";
import { ApiError, describe } from "../../api/http";
import type { LatLng, Role } from "../../api/types";
import { useAutopilot } from "../../demo/AutopilotContext";
import { offsetM } from "../../lib/geo";
import { useSession, type Account } from "../../session/SessionContext";
import { Button, Field, Problem } from "../../ui/parts";

type SelfServiceRole = Exclude<Role, "admin">;

export function SignInPage() {
  const [mode, setMode] = useState<"signin" | "register">("signin");
  return (
    <div className="signin">
      <section className="signin__intro">
        {/* A non-breaking hyphen, so "mix-ups" never splits across lines. */}
        <h1 className="signin__title">Hot food, one rider, no mix{"\u2011"}ups.</h1>
        <p className="signin__lede">
          Pannier takes an order, finds the nearest rider with room in their bag, and shows the customer the ride
          as it happens.
        </p>
        <DemoCity />
        <ol className="how">
          <li>
            <strong>Order</strong> from a restaurant near you.
          </li>
          <li>
            <strong>The kitchen</strong> cooks it and marks it ready.
          </li>
          <li>
            <strong>The nearest rider</strong> gets 30 seconds to take it.
          </li>
          <li>
            <strong>You watch</strong> the ride on the map until it's at your door.
          </li>
        </ol>
      </section>

      <section className="signin__form" aria-label="Your account">
        <KnownAccounts />
        <div className="switch" role="tablist">
          <button type="button" role="tab" aria-selected={mode === "signin"} onClick={() => setMode("signin")}>
            Sign in
          </button>
          <button type="button" role="tab" aria-selected={mode === "register"} onClick={() => setMode("register")}>
            Create account
          </button>
        </div>
        {mode === "signin" ? <SignInForm /> : <RegisterForm />}
      </section>
    </div>
  );
}

/**
 * Accounts this browser already holds. Which one a tab acts as is per tab, so a new tab
 * starts here and picks one: that is how two tabs show two sides of the same order.
 */
function KnownAccounts() {
  const { accounts, switchTo } = useSession();
  const navigate = useNavigate();
  if (accounts.length === 0) return null;
  return (
    <div className="stack known">
      <h2>Continue as</h2>
      <div className="chips">
        {accounts.map((account) => (
          <button
            key={account.id}
            type="button"
            className="chip"
            onClick={() => {
              switchTo(account.id);
              navigate("/");
            }}
          >
            {account.name}
          </button>
        ))}
      </div>
    </div>
  );
}

function useEnter() {
  const { signIn } = useSession();
  const navigate = useNavigate();
  return (accounts: Account[]) => {
    signIn(accounts);
    navigate("/");
  };
}

function SignInForm() {
  const enter = useEnter();
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const login = useMutation({
    mutationFn: () => auth.login(email, password),
    onSuccess: ({ user, token }) => enter([{ id: user.id, role: user.role, name: user.name, token }]),
  });
  const submit = (event: FormEvent) => {
    event.preventDefault();
    login.mutate();
  };
  return (
    <form onSubmit={submit} className="stack">
      <Field label="Email">
        <input type="email" required autoComplete="username" value={email} onChange={(e) => setEmail(e.target.value)} />
      </Field>
      <Field label="Password">
        <input
          type="password"
          required
          autoComplete="current-password"
          value={password}
          onChange={(e) => setPassword(e.target.value)}
        />
      </Field>
      <Problem>{login.error && describe(login.error)}</Problem>
      <Button kind="primary" type="submit" busy={login.isPending}>
        Sign in
      </Button>
    </form>
  );
}

function RegisterForm() {
  const enter = useEnter();
  const [role, setRole] = useState<SelfServiceRole>("customer");
  const [name, setName] = useState("");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [lat, setLat] = useState("");
  const [lng, setLng] = useState("");
  const [capacity, setCapacity] = useState("");

  const register = useMutation({
    mutationFn: () => {
      const location = lat !== "" && lng !== "" ? { lat: Number(lat), lng: Number(lng) } : undefined;
      return auth
        .register({
          email,
          password,
          name,
          role,
          location,
          capacity: role === "rider" && capacity !== "" ? Number(capacity) : undefined,
        })
        .then((session) => ({ session, location }));
    },
    onSuccess: ({ session: { user, token }, location }) =>
      enter([{ id: user.id, role: user.role, name: user.name, token, home: location }]),
  });
  const submit = (event: FormEvent) => {
    event.preventDefault();
    register.mutate();
  };

  return (
    <form onSubmit={submit} className="stack">
      <Field label="I am a">
        <select value={role} onChange={(e) => setRole(e.target.value as SelfServiceRole)}>
          <option value="customer">Customer</option>
          <option value="restaurant">Restaurant</option>
          <option value="rider">Rider</option>
        </select>
      </Field>
      <Field label={role === "restaurant" ? "Restaurant name" : "Name"}>
        <input required maxLength={100} value={name} onChange={(e) => setName(e.target.value)} />
      </Field>
      <Field label="Email">
        <input type="email" required autoComplete="username" value={email} onChange={(e) => setEmail(e.target.value)} />
      </Field>
      <Field label="Password" hint="At least 8 characters.">
        <input
          type="password"
          required
          minLength={8}
          autoComplete="new-password"
          value={password}
          onChange={(e) => setPassword(e.target.value)}
        />
      </Field>
      {role !== "rider" && (
        <div className="pair">
          <Field label="Latitude" hint={role === "restaurant" ? "Where riders collect orders." : "Optional."}>
            <input inputMode="decimal" required={role === "restaurant"} value={lat} onChange={(e) => setLat(e.target.value)} />
          </Field>
          <Field label="Longitude">
            <input inputMode="decimal" required={role === "restaurant"} value={lng} onChange={(e) => setLng(e.target.value)} />
          </Field>
        </div>
      )}
      {role === "rider" && (
        <Field label="Orders you can carry at once">
          <input type="number" required min={1} max={10} value={capacity} onChange={(e) => setCapacity(e.target.value)} />
        </Field>
      )}
      <Problem>{register.error && describe(register.error)}</Problem>
      <Button kind="primary" type="submit" busy={register.isPending}>
        Create account
      </Button>
    </form>
  );
}

const CITIES: { name: string; at: LatLng }[] = [
  { name: "Bengaluru", at: { lat: 12.9716, lng: 77.5946 } },
  { name: "Mumbai", at: { lat: 19.076, lng: 72.8777 } },
  { name: "Delhi", at: { lat: 28.6139, lng: 77.209 } },
];

/** Creates a customer, two restaurants and three riders through the service's test hook. */
function DemoCity() {
  const enter = useEnter();
  const autopilot = useAutopilot();
  const [city, setCity] = useState(0);
  const create = useMutation({
    mutationFn: async () => {
      const near = (CITIES[city] ?? CITIES[0]!).at;
      const actors = await evalHook.createActors({ riders: 3, restaurants: 2, customers: 1 }, near, 2);
      const named = (role: Role, list: { id: string; token: string }[], label: string): Account[] =>
        list.map((actor, index) => ({
          id: actor.id,
          role,
          name: `${label} ${index + 1}`,
          token: actor.token,
          demo: true,
          // Each rider starts farther out than the one before, in a different direction.
          home:
            role === "rider"
              ? offsetM(near, 400 * (index + 1) * Math.cos(index * 2.1), 400 * (index + 1) * Math.sin(index * 2.1))
              : near,
        }));
      const riderAccounts = named("rider", actors.riders, "Rider");
      // The hook scatters riders at random. Reporting each one's place makes the nearest
      // rider the same every time: Rider 1 is offered an order first, then Rider 2.
      await Promise.all(
        riderAccounts.map((rider) => (rider.home ? riders.reportLocation(rider.token, rider.id, rider.home) : null)),
      );
      return [
        ...named("customer", actors.customers, "Customer"),
        ...named("restaurant", actors.restaurants, "Restaurant"),
        ...riderAccounts,
      ];
    },
    onSuccess: (accounts) => {
      // The restaurants and riders start out played for you; the top bar switches that off.
      autopilot.setOn(true);
      enter(accounts);
    },
  });
  const hookIsOff = create.error instanceof ApiError && create.error.status === 404;

  return (
    <div className="demo">
      <h2>See a delivery in two minutes</h2>
      <p>
        Set up a test city with a customer, two restaurants and three riders. You order as the customer; an
        autopilot cooks and rides, so you can watch the whole delivery. Any of them is yours to play from the top
        bar.
      </p>
      <div className="demo__row">
        <label>
          <span className="visually-hidden">City</span>
          <select value={city} onChange={(e) => setCity(Number(e.target.value))}>
            {CITIES.map((option, index) => (
              <option key={option.name} value={index}>
                {option.name}
              </option>
            ))}
          </select>
        </label>
        <Button kind="primary" onClick={() => create.mutate()} busy={create.isPending}>
          Set up test city
        </Button>
      </div>
      <Problem>
        {create.error &&
          (hookIsOff ? "Test accounts are switched off on this server. Create an account instead." : describe(create.error))}
      </Problem>
    </div>
  );
}
