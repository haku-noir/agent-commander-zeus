import { fetchEvents, type ThreadEvent } from "./api.ts";
import { Lru } from "./lru.ts";

export interface HistoryPage {
  events: ThreadEvent[];
  firstSeq: number | undefined;
  lastSeq: number | undefined;
  hasMoreBefore: boolean;
}

export class EventCache extends Lru<HistoryPage> {
  constructor(capacity = 30) {
    super(capacity);
  }

  // 差分応答の has_more_before は先頭の状態を表さないので渡さない。
  merge(id: string, incoming: ThreadEvent[], hasMoreBefore?: boolean) {
    const current = this.get(id);
    if (current && !incoming.length && hasMoreBefore === undefined) return current;
    const bySeq = new Map(current?.events.map((event) => [event.seq, event]));
    for (const event of incoming) bySeq.set(event.seq, event);
    const events = [...bySeq.values()].sort((a, b) => a.seq - b.seq);
    return this.set(id, {
      events,
      firstSeq: events[0]?.seq,
      lastSeq: events.at(-1)?.seq,
      hasMoreBefore: hasMoreBefore ?? current?.hasMoreBefore ?? false,
    });
  }
}

export const eventCache = new EventCache();
const pending = new Map<string, ReturnType<typeof fetchEvents>>();

export function prefetchThreadEvents(id: string) {
  const running = pending.get(id);
  if (running) return running;
  const request = fetchEvents(id, { tail: true }).then((page) => {
    eventCache.merge(id, page.events, page.hasMoreBefore);
    return page;
  }).finally(() => pending.delete(id));
  pending.set(id, request);
  return request;
}
