// The one place that talks HTTP. Everything else calls the functions in `endpoints.ts`.

/** A non-2xx answer, in the service's one error format. Branch on `code`. */
export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
    /** Field name to messages, for `VALIDATION_FAILED`. */
    readonly fields: Record<string, string[]> = {},
    readonly requestId = "",
  ) {
    super(message);
    this.name = "ApiError";
  }

  /** Every message in one sentence, for showing next to a form. */
  get summary(): string {
    const fields = Object.entries(this.fields).map(([name, said]) => `${name} ${said.join(", ")}`);
    return fields.length > 0 ? fields.join("; ") : this.message;
  }
}

interface ErrorEnvelope {
  error?: {
    code?: string;
    message?: string;
    request_id?: string;
    details?: { fields?: Record<string, string[]> };
  };
}

export interface RequestOptions {
  method?: "GET" | "POST";
  token?: string;
  body?: unknown;
  /** Sent as is, without re-encoding. Signed bodies need their exact bytes. */
  rawBody?: string;
  headers?: Record<string, string>;
  signal?: AbortSignal;
}

export async function request<T>(path: string, options: RequestOptions = {}): Promise<T> {
  const headers: Record<string, string> = { ...options.headers };
  if (options.token) headers.Authorization = `Bearer ${options.token}`;
  const body = options.rawBody ?? (options.body === undefined ? undefined : JSON.stringify(options.body));
  if (body !== undefined) headers["Content-Type"] = "application/json";

  let response: Response;
  try {
    response = await fetch(path, {
      method: options.method ?? (body === undefined ? "GET" : "POST"),
      headers,
      body,
      signal: options.signal,
    });
  } catch (cause) {
    if (cause instanceof DOMException && cause.name === "AbortError") throw cause;
    throw new ApiError(0, "NETWORK", "The service can't be reached. Check your connection and try again.");
  }

  const text = await response.text();
  const parsed: unknown = text === "" ? null : safeParse(text);
  if (response.ok) return parsed as T;

  const error = (parsed as ErrorEnvelope | null)?.error;
  throw new ApiError(
    response.status,
    error?.code ?? "UNKNOWN",
    error?.message ?? `The service answered ${response.status}.`,
    error?.details?.fields,
    error?.request_id,
  );
}

function safeParse(text: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
}

/** What to show a person when `error` came from a request. */
export function describe(error: unknown): string {
  if (error instanceof ApiError) return error.summary;
  return error instanceof Error ? error.message : "Something went wrong.";
}
