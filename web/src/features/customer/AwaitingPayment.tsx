import { useMutation } from "@tanstack/react-query";
import { useState, type FormEvent } from "react";

import { payments } from "../../api/endpoints";
import { ApiError, describe } from "../../api/http";
import type { Order } from "../../api/types";
import { money } from "../../lib/format";
import { signWebhook } from "../../lib/sign";
import { Button, Field, Problem } from "../../ui/parts";

/** The secret from the app's own env file (`web/.env`), if the build was given one. */
const CONFIGURED_SECRET = import.meta.env.VITE_WEBHOOK_SECRET ?? "";
const SECRET_KEY = "pannier.provider-secret";

/**
 * What an unpaid order shows.
 *
 * Paying is not something a customer does here. An order is paid when the payment provider
 * tells the service so, with a signed webhook, so the page mostly waits: the tracking stream
 * brings the change the moment it happens.
 *
 * For testing there is one option underneath: send that webhook from here, playing the
 * provider. It signs with the secret from the app's env file. Only when the build has none,
 * or the server refuses it, is the secret asked for; one that worked is kept in this browser.
 */
export function AwaitingPayment({ order, onPaid }: { order: Order; onPaid: () => void }) {
  const [secret, setSecret] = useState(() => CONFIGURED_SECRET || (localStorage.getItem(SECRET_KEY) ?? ""));
  const [typed, setTyped] = useState("");
  /** Whether the secret field is showing. */
  const [asking, setAsking] = useState(false);

  const send = useMutation({
    mutationFn: async (using: string) => {
      const body = JSON.stringify({
        id: `evt_${crypto.randomUUID()}`,
        type: "payment.succeeded",
        data: { order_id: order.id, amount: order.total },
      });
      await payments.webhook(body, await signWebhook(using, body));
      return using;
    },
    onSuccess: (using) => {
      // A typed secret is kept only once it has worked, so a mistake is never remembered.
      if (using !== CONFIGURED_SECRET) localStorage.setItem(SECRET_KEY, using);
      setSecret(using);
      setAsking(false);
      onPaid();
    },
    onError: (error) => {
      // The server does not accept this secret: the right one has to be typed.
      if (error instanceof ApiError && error.status === 401) setAsking(true);
    },
  });
  const refused = send.error instanceof ApiError && send.error.status === 401;

  const start = () => {
    if (secret) send.mutate(secret);
    else setAsking(true);
  };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    send.mutate(typed);
  };

  return (
    <div className="panel panel--due stack">
      <div role="status">
        <h2>Waiting for payment of {money(order.total, order.currency)}</h2>
        <p className="hint">
          The kitchen starts cooking as soon as the payment provider confirms it. This page updates by itself.
        </p>
      </div>

      {asking ? (
        <form className="stack" onSubmit={submit}>
          <Field label="Webhook secret" hint="The secret the payment provider signs with. It stays in this browser.">
            <input type="password" required autoFocus autoComplete="off" value={typed} onChange={(e) => setTyped(e.target.value)} />
          </Field>
          <Problem>{send.error && (refused ? "The server didn't accept that secret." : describe(send.error))}</Problem>
          <div className="row-actions">
            <Button kind="primary" type="submit" busy={send.isPending}>
              Send webhook
            </Button>
            <Button onClick={() => setAsking(false)}>Not now</Button>
          </div>
        </form>
      ) : (
        <div className="stack">
          <Problem>{send.error && !refused && describe(send.error)}</Problem>
          <div className="row-actions">
            <Button busy={send.isPending} onClick={start}>
              Send the payment webhook
            </Button>
          </div>
          <p className="hint">For testing: plays the payment provider and confirms this order as paid.</p>
        </div>
      )}
    </div>
  );
}
