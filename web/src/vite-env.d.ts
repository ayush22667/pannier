/// <reference types="vite/client" />

/** What the app reads from `web/.env` at build time. See `.env.example`. */
interface ImportMetaEnv {
  /** The payment webhook secret, for sending the webhook from an unpaid order. May be unset. */
  readonly VITE_WEBHOOK_SECRET?: string;
}

interface ImportMeta {
  readonly env: ImportMetaEnv;
}
