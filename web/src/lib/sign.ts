// Signs webhook bodies the way the payment provider does. Used only by the "send the
// payment webhook" option on an unpaid order; a real provider signs on its own servers.

const encoder = new TextEncoder();

/** `t=<unix seconds>,v1=<hex HMAC-SHA256(secret, "<t>.<body>")>` */
export async function signWebhook(secret: string, body: string, now = new Date()): Promise<string> {
  const t = Math.floor(now.getTime() / 1000);
  const key = await crypto.subtle.importKey(
    "raw",
    encoder.encode(secret),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  const mac = await crypto.subtle.sign("HMAC", key, encoder.encode(`${t}.${body}`));
  const hex = Array.from(new Uint8Array(mac), (byte) => byte.toString(16).padStart(2, "0")).join("");
  return `t=${t},v1=${hex}`;
}
