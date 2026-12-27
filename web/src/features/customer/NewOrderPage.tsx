import { useMutation, useQuery } from "@tanstack/react-query";
import { useMemo, useRef, useState } from "react";
import { useNavigate } from "react-router-dom";

import { orders, restaurants } from "../../api/endpoints";
import { describe } from "../../api/http";
import type { LatLng } from "../../api/types";
import { distance, money } from "../../lib/format";
import { offsetM } from "../../lib/geo";
import { useAccount, useSession } from "../../session/SessionContext";
import { MapView, type Pin } from "../../ui/MapView";
import { Button, Problem } from "../../ui/parts";
import { useCoveredLeft } from "../../ui/useCoveredLeft";
import { menuOf, type Dish } from "./menu";

/** Ordering in the order a person thinks about it: where to, from whom, what. */
export function NewOrderPage() {
  const account = useAccount();
  const { accounts } = useSession();
  const navigate = useNavigate();
  const coveredLeft = useCoveredLeft();

  // A test-city customer starts with a door a short ride from the centre, so the first
  // order needs no setting up. Anyone else says where by clicking the map.
  const [dropoff, setDropoff] = useState<LatLng | null>(() =>
    account.demo && account.home ? offsetM(account.home, 700, 900) : null,
  );
  const [restaurantId, setRestaurantId] = useState("");
  /** Dish name to how many. */
  const [basket, setBasket] = useState<Record<string, number>>({});
  // One key per attempt at this order. A retry after a lost reply reuses it, so the service
  // returns the order it already made; it is renewed only once an order is confirmed.
  const idempotencyKey = useRef(crypto.randomUUID());

  const around = dropoff ?? account.home ?? null;
  const nearby = useQuery({
    queryKey: ["restaurants", around?.lat.toFixed(3), around?.lng.toFixed(3)],
    queryFn: () => restaurants.near(account.token, around!),
    enabled: around !== null,
    placeholderData: (previous) => previous,
  });
  // A test city puts every restaurant on the same spot, so distance cannot tell this
  // browser's restaurants from older ones. They are listed first, under the names used in
  // the top bar.
  const places = useMemo(() => {
    const own = new Map(accounts.filter((known) => known.role === "restaurant").map((known) => [known.id, known.name]));
    const listed = (nearby.data ?? []).map((place) => ({ ...place, name: own.get(place.id) ?? place.name, own: own.has(place.id) }));
    return listed.sort((a, b) => Number(b.own) - Number(a.own) || (a.own ? a.name.localeCompare(b.name) : 0)).slice(0, 6);
  }, [nearby.data, accounts]);

  const restaurant = places.find((place) => place.id === restaurantId);
  const menu = useMemo(() => (restaurantId ? menuOf(restaurantId) : []), [restaurantId]);
  const chosen = menu.filter((dish) => (basket[dish.name] ?? 0) > 0);
  const total = chosen.reduce((sum, dish) => sum + dish.price * (basket[dish.name] ?? 0), 0);

  const place = useMutation({
    mutationFn: () => {
      if (!dropoff) throw new Error("Click the map to say where the food should go.");
      const items = chosen.map((dish) => ({ name: dish.name, qty: basket[dish.name] ?? 0, price: dish.price }));
      return orders.place(account.token, { restaurant_id: restaurantId, items, dropoff }, idempotencyKey.current);
    },
    onSuccess: (order) => {
      idempotencyKey.current = crypto.randomUUID();
      navigate(`/orders/${order.id}`);
    },
  });

  const pins = useMemo<Pin[]>(() => {
    const shown: Pin[] = [];
    if (restaurant) shown.push({ id: restaurant.id, at: restaurant.location, kind: "restaurant", label: restaurant.name });
    if (dropoff) shown.push({ id: "door", at: dropoff, kind: "door", label: "Deliver here" });
    return shown;
  }, [restaurant, dropoff]);

  const choose = (id: string) => {
    setRestaurantId(id);
    setBasket({}); // another kitchen, another menu
  };
  const change = (dish: Dish, by: number) =>
    setBasket((current) => ({ ...current, [dish.name]: Math.max(0, Math.min(20, (current[dish.name] ?? 0) + by)) }));

  const missing = !dropoff ? "Choose where to deliver" : !restaurant ? "Choose a restaurant" : chosen.length === 0 ? "Add a dish" : null;

  return (
    <div className="split">
      <MapView className="split__map" pins={pins} onPick={setDropoff} fallbackCenter={account.home} coveredLeft={coveredLeft} />
      <div className="split__side">
        <div className="sheet__body stack">
          <h1>Order food</h1>

          <section className="step" aria-label="Deliver to">
            <h2 className="step__title">
              <span className="step__n">1</span> Deliver to
            </h2>
            <p className={dropoff ? "step__done" : "hint"}>
              {dropoff ? "The pin on the map. Click the map to move it." : "Click the map where the food should go."}
            </p>
          </section>

          <section className="step" aria-label="Restaurant">
            <h2 className="step__title">
              <span className="step__n">2</span> Restaurant
            </h2>
            <Problem>{nearby.error && describe(nearby.error)}</Problem>
            {around === null && <p className="hint">Restaurants near your pin are listed once you've placed it.</p>}
            {nearby.data?.length === 0 && <p className="hint">No restaurants deliver here yet. Try moving the pin.</p>}
            <div className="choices" role="radiogroup" aria-label="Restaurant">
              {places.map((option) => (
                <button
                  key={option.id}
                  type="button"
                  role="radio"
                  aria-checked={option.id === restaurantId}
                  className="choice"
                  onClick={() => choose(option.id)}
                >
                  <span className="choice__name">{option.name}</span>
                  <span className="choice__meta">{distance(option.distance_m)} from your pin</span>
                </button>
              ))}
            </div>
          </section>

          {restaurant && (
            <section className="step" aria-label="Menu">
              <h2 className="step__title">
                <span className="step__n">3</span> Menu
              </h2>
              <ul className="menu">
                {menu.map((dish) => {
                  const count = basket[dish.name] ?? 0;
                  return (
                    <li key={dish.name} className="dish">
                      <div>
                        <p className="dish__name">{dish.name}</p>
                        <p className="dish__note">{dish.note}</p>
                        <p className="dish__price">{money(dish.price, "INR")}</p>
                      </div>
                      {count === 0 ? (
                        <button type="button" className="dish__add" onClick={() => change(dish, 1)} aria-label={`Add ${dish.name}`}>
                          Add
                        </button>
                      ) : (
                        <div className="counter" role="group" aria-label={`${dish.name}, ${count} in basket`}>
                          <button type="button" onClick={() => change(dish, -1)} aria-label={`One less ${dish.name}`}>
                            −
                          </button>
                          <span aria-hidden="true">{count}</span>
                          <button type="button" onClick={() => change(dish, 1)} aria-label={`One more ${dish.name}`}>
                            +
                          </button>
                        </div>
                      )}
                    </li>
                  );
                })}
              </ul>
            </section>
          )}
        </div>

        <footer className="sheet__foot">
          <Problem>{place.error && describe(place.error)}</Problem>
          <div className="checkout">
            <p className="checkout__total">
              <span>{chosen.reduce((sum, dish) => sum + (basket[dish.name] ?? 0), 0)} items</span>
              <strong>{money(total, "INR")}</strong>
            </p>
            <Button kind="primary" busy={place.isPending} disabled={missing !== null} onClick={() => place.mutate()}>
              {missing ?? "Place order"}
            </Button>
          </div>
        </footer>
      </div>
    </div>
  );
}
