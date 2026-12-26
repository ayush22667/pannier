import { useMutation } from "@tanstack/react-query";
import { useState, type FormEvent } from "react";

import { support } from "../../api/endpoints";
import { describe } from "../../api/http";
import { useAccount } from "../../session/SessionContext";
import { Button, Problem } from "../../ui/parts";

interface Turn {
  question: string;
  answer: string;
}

const SUGGESTIONS = ["Where is my order?", "Why is it late?"];

/** Questions about one order, answered from its live data. */
export function SupportChat({ orderId }: { orderId: string }) {
  const account = useAccount();
  const [turns, setTurns] = useState<Turn[]>([]);
  const [draft, setDraft] = useState("");

  const ask = useMutation({
    mutationFn: (question: string) => support.ask(account.token, question, orderId),
    onSuccess: (reply, question) => {
      setTurns((earlier) => [...earlier, { question, answer: reply.answer }]);
      setDraft("");
    },
  });
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (draft.trim()) ask.mutate(draft.trim());
  };

  return (
    <section className="panel stack" aria-label="Support">
      <h2>Ask about this order</h2>
      {turns.length > 0 && (
        <ol className="chat" aria-live="polite">
          {turns.map((turn, index) => (
            <li key={index}>
              <p className="chat__q">{turn.question}</p>
              <p className="chat__a">{turn.answer}</p>
            </li>
          ))}
        </ol>
      )}
      <div className="chips">
        {SUGGESTIONS.map((question) => (
          <button key={question} type="button" className="chip" disabled={ask.isPending} onClick={() => ask.mutate(question)}>
            {question}
          </button>
        ))}
      </div>
      <form className="ask" onSubmit={submit}>
        <input
          aria-label="Your question"
          placeholder="Type a question"
          maxLength={1000}
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
        />
        <Button type="submit" busy={ask.isPending} disabled={!draft.trim()}>
          Ask
        </Button>
      </form>
      <Problem>{ask.error && describe(ask.error)}</Problem>
    </section>
  );
}
