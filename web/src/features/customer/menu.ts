// A sample menu. The service has no menus of its own: an order carries its dishes and
// prices, and the service takes them as sent. So the app brings a menu to order from, and
// every restaurant serves a different part of it.

export interface Dish {
  name: string;
  note: string;
  price: number;
}

const DISHES: Dish[] = [
  { name: "Paneer kathi roll", note: "Charred paneer, onion, mint chutney", price: 180 },
  { name: "Masala dosa", note: "Crisp dosa, potato masala, sambar", price: 140 },
  { name: "Chicken biryani", note: "Dum-cooked, with raita", price: 290 },
  { name: "Veg thali", note: "Dal, two sabzis, rice, roti", price: 220 },
  { name: "Chole bhature", note: "Spiced chickpeas, two bhature", price: 170 },
  { name: "Butter chicken", note: "With two butter naan", price: 320 },
  { name: "Idli sambar", note: "Three idlis, coconut chutney", price: 90 },
  { name: "Pav bhaji", note: "Buttered pav, mashed vegetable curry", price: 150 },
  { name: "Mango lassi", note: "Chilled, 300 ml", price: 80 },
  { name: "Gulab jamun", note: "Two pieces, warm", price: 70 },
];

const SERVED = 6;

/** The dishes one restaurant serves: always the same six for the same restaurant. */
export function menuOf(restaurantId: string): Dish[] {
  let seed = 0;
  for (const char of restaurantId) seed = (seed * 31 + char.charCodeAt(0)) % 9973;
  return Array.from({ length: SERVED }, (_, index) => DISHES[(seed + index) % DISHES.length]!);
}
