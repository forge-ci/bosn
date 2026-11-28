// A small SSE client for the forge-events feed. Hand-written; the types it
// uses are generated (types.ts).
//
// - Resumes with `Last-Event-ID` (the envelope ULID) after a dropped
//   connection, so a reconnect only replays what was missed.
// - A `resync` event means the server could not replay everything: the
//   caller refetches state (`onResync`) and keeps following the feed.
// - A kind this version does not know is skipped (`onUnknown`), never an
//   error: within a major `v` producers may add kinds.

import { KNOWN_KINDS, type Envelope, type Kind } from "./types.js";

export interface FeedOptions {
  /** Called for every event of a known kind, `resync` included. */
  onEvent: (event: Envelope) => void;
  /** The server dropped `skipped` events: refetch state over the API. */
  onResync?: (skipped: number) => void;
  /** An event of a kind this version does not know (already skipped). */
  onUnknown?: (raw: { kind: string; data: unknown; id?: string }) => void;
  /** A connection failed; the client retries after `retryMs`. */
  onError?: (error: unknown) => void;
  /** Resume after this event id. */
  lastEventId?: string;
  /** Extra request headers, e.g. `Authorization`. */
  headers?: Record<string, string>;
  /** Initial reconnect delay; the server's `retry:` field overrides it. */
  retryMs?: number;
  signal?: AbortSignal;
  fetch?: typeof fetch;
}

const known: ReadonlySet<string> = new Set(KNOWN_KINDS);

export function isKnownKind(kind: string): kind is Kind {
  return known.has(kind);
}

/** Dispatches one SSE `data:` payload; returns the event id it carried. */
export function dispatch(payload: string, options: FeedOptions): string | undefined {
  const raw = JSON.parse(payload) as { kind?: unknown; data?: unknown; id?: unknown; v?: unknown };
  const id = typeof raw.id === "string" ? raw.id : undefined;
  const kind = typeof raw.kind === "string" ? raw.kind : "";
  if (raw.v !== 1 || !isKnownKind(kind)) {
    options.onUnknown?.({ kind, data: raw.data, id });
    return id;
  }
  const event = raw as Envelope;
  if (event.kind === "resync") {
    options.onResync?.(event.data.skipped);
  }
  options.onEvent(event);
  return id;
}

/** Parses SSE frames out of `buffer`; returns the unconsumed tail. */
export function parseFrames(
  buffer: string,
  frame: (data: string, id: string | undefined, retry: number | undefined) => void,
): string {
  const blocks = buffer.replace(/\r\n?/g, "\n").split("\n\n");
  const tail = blocks.pop() ?? "";
  for (const block of blocks) {
    const data: string[] = [];
    let id: string | undefined;
    let retry: number | undefined;
    for (const line of block.split("\n")) {
      if (line === "" || line.startsWith(":")) continue;
      const colon = line.indexOf(":");
      const field = colon < 0 ? line : line.slice(0, colon);
      let value = colon < 0 ? "" : line.slice(colon + 1);
      if (value.startsWith(" ")) value = value.slice(1);
      if (field === "data") data.push(value);
      else if (field === "id") id = value;
      else if (field === "retry" && /^\d+$/.test(value)) retry = Number(value);
    }
    frame(data.join("\n"), id, retry);
  }
  return tail;
}

/** Follows the feed at `url` until `signal` aborts. */
export async function follow(url: string, options: FeedOptions): Promise<void> {
  const doFetch = options.fetch ?? fetch;
  let lastEventId = options.lastEventId;
  let retryMs = options.retryMs ?? 1000;
  while (!options.signal?.aborted) {
    try {
      const headers: Record<string, string> = { Accept: "text/event-stream", ...options.headers };
      if (lastEventId) headers["Last-Event-ID"] = lastEventId;
      const response = await doFetch(url, { headers, signal: options.signal });
      if (!response.ok || !response.body) throw new Error(`feed: HTTP ${response.status}`);
      const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
      let buffer = "";
      for (;;) {
        const { value, done } = await reader.read();
        if (done) break;
        buffer = parseFrames(buffer + value, (data, id, retry) => {
          if (retry !== undefined) retryMs = retry;
          if (data === "") return;
          const eventId = dispatch(data, options) ?? id;
          if (eventId) lastEventId = eventId;
        });
      }
    } catch (error) {
      if (options.signal?.aborted) return;
      options.onError?.(error);
    }
    if (options.signal?.aborted) return;
    await new Promise((resolve) => setTimeout(resolve, retryMs));
  }
}
