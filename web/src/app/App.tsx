import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { BrowserRouter, Navigate, Route, Routes } from "react-router-dom";

import { ApiError } from "../api/http";
import type { Role } from "../api/types";
import { AutopilotProvider } from "../demo/AutopilotContext";
import { AdminPage } from "../features/admin/AdminPage";
import { SignInPage } from "../features/auth/SignInPage";
import { CustomerOrdersPage } from "../features/customer/CustomerOrdersPage";
import { NewOrderPage } from "../features/customer/NewOrderPage";
import { TrackOrderPage } from "../features/customer/TrackOrderPage";
import { KitchenPage } from "../features/restaurant/KitchenPage";
import { RiderPage } from "../features/rider/RiderPage";
import { SessionProvider, useSession } from "../session/SessionContext";
import { HOME, Shell } from "../ui/Shell";

const queries = new QueryClient({
  defaultOptions: {
    queries: {
      // A 4xx will not get better by asking again; only network trouble and 5xx are retried.
      retry: (failures, error) => failures < 2 && !(error instanceof ApiError && error.status >= 400 && error.status < 500),
      staleTime: 2_000,
      refetchOnWindowFocus: true,
    },
  },
});

export function App() {
  return (
    <QueryClientProvider client={queries}>
      <SessionProvider>
        <AutopilotProvider>
        <BrowserRouter>
          <Routes>
            <Route path="/signin" element={<SignInPage />} />
            <Route element={<SignedIn />}>
              <Route index element={<Home />} />
              <Route path="/orders" element={<Only role="customer"><CustomerOrdersPage /></Only>} />
              <Route path="/orders/new" element={<Only role="customer"><NewOrderPage /></Only>} />
              <Route path="/orders/:id" element={<Only role="customer"><TrackOrderPage /></Only>} />
              <Route path="/kitchen" element={<Only role="restaurant"><KitchenPage /></Only>} />
              <Route path="/ride" element={<Only role="rider"><RiderPage /></Only>} />
              <Route path="/ops" element={<Only role="admin"><AdminPage /></Only>} />
              <Route path="*" element={<Navigate to="/" replace />} />
            </Route>
          </Routes>
        </BrowserRouter>
        </AutopilotProvider>
      </SessionProvider>
    </QueryClientProvider>
  );
}

/** Everything inside needs an account; without one, the sign-in page. */
function SignedIn() {
  const { account } = useSession();
  // Keyed by account, so switching identity starts every page afresh with no leftover state.
  return account ? <Shell key={account.id} /> : <Navigate to="/signin" replace />;
}

/** Sends each role to the page its work happens on. */
function Home() {
  const { account } = useSession();
  const first = account && HOME[account.role][0];
  return first ? <Navigate to={first.to} replace /> : null;
}

/**
 * Keeps a page to the role it was built for. This is navigation, not security: the service
 * checks every request against the token, whatever page sent it.
 */
function Only({ role, children }: { role: Role; children: ReactNode }) {
  const { account } = useSession();
  return account?.role === role ? children : <Navigate to="/" replace />;
}
