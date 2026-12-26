import { createContext, useCallback, useContext, useMemo, useState, type ReactNode } from "react";

import type { LatLng, Role } from "../api/types";

/** A signed-in identity. Several can be kept, so one browser can play every role. */
export interface Account {
  id: string;
  role: Role;
  name: string;
  token: string;
  /** Where the account is based, used to place it on the map the first time. */
  home?: LatLng;
  /** Made by "Set up test city". Only these may be played by the autopilot. */
  demo?: boolean;
}

interface SessionValue {
  accounts: Account[];
  /** The account this tab acts as. */
  account: Account | null;
  /** Adds accounts and acts as the first of them. */
  signIn: (accounts: Account[]) => void;
  switchTo: (id: string) => void;
  /** Forgets the active account. */
  signOut: () => void;
}

// The list is shared by every tab. Which account a tab acts as is per tab, so two tabs can
// show the customer and the rider side by side.
const ACCOUNTS_KEY = "pannier.accounts";
const ACTIVE_KEY = "pannier.active";

function loadAccounts(): Account[] {
  try {
    const parsed: unknown = JSON.parse(localStorage.getItem(ACCOUNTS_KEY) ?? "[]");
    return Array.isArray(parsed) ? (parsed as Account[]) : [];
  } catch {
    return [];
  }
}

const SessionContext = createContext<SessionValue | null>(null);

export function SessionProvider({ children }: { children: ReactNode }) {
  const [accounts, setAccounts] = useState<Account[]>(loadAccounts);
  const [activeId, setActiveId] = useState<string | null>(() => sessionStorage.getItem(ACTIVE_KEY));

  const activate = useCallback((id: string | null) => {
    if (id) sessionStorage.setItem(ACTIVE_KEY, id);
    else sessionStorage.removeItem(ACTIVE_KEY);
    setActiveId(id);
  }, []);

  const signIn = useCallback(
    (added: Account[]) => {
      const first = added[0];
      if (!first) return;
      setAccounts((known) => {
        const ids = new Set(added.map((account) => account.id));
        const next = [...known.filter((account) => !ids.has(account.id)), ...added];
        localStorage.setItem(ACCOUNTS_KEY, JSON.stringify(next));
        return next;
      });
      activate(first.id);
    },
    [activate],
  );

  const signOut = useCallback(() => {
    setAccounts((known) => {
      const next = known.filter((account) => account.id !== activeId);
      localStorage.setItem(ACCOUNTS_KEY, JSON.stringify(next));
      return next;
    });
    activate(null);
  }, [activate, activeId]);

  const value = useMemo<SessionValue>(
    () => ({
      accounts,
      account: accounts.find((account) => account.id === activeId) ?? null,
      signIn,
      switchTo: activate,
      signOut,
    }),
    [accounts, activeId, signIn, activate, signOut],
  );
  return <SessionContext.Provider value={value}>{children}</SessionContext.Provider>;
}

export function useSession(): SessionValue {
  const value = useContext(SessionContext);
  if (!value) throw new Error("useSession needs a SessionProvider above it");
  return value;
}

/** The active account, for pages that are only shown to someone signed in. */
export function useAccount(): Account {
  const { account } = useSession();
  if (!account) throw new Error("this page needs a signed-in account");
  return account;
}
