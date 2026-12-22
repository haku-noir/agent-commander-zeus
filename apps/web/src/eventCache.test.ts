import assert from "node:assert/strict";
import { test } from "node:test";
import { fetchEvents } from "./api.ts";
import { EventCache, eventCache, prefetchThreadEvents } from "./eventCache.ts";

const events = (...ids: number[]) => ids.map((seq) => ({
  seq, thread_id: "t", kind: "message", payload_json: {}, created_at: seq,
}));

test("末尾と先頭の重複を除き、差分では過去の有無を維持する", () => {
  const cache = new EventCache();
  cache.merge("t", events(4, 3, 3), true);
  const next = cache.merge("t", events(6, 4, 5));
  assert.deepEqual(next.events, events(3, 4, 5, 6));
  assert.equal(next.hasMoreBefore, true);
  assert.equal(cache.merge("t", []), next);
  assert.deepEqual(cache.merge("t", events(2, 3, 1), false), {
    events: events(1, 2, 3, 4, 5, 6), firstSeq: 1, lastSeq: 6, hasMoreBefore: false,
  });
});

test("最近表示した会話を残す", () => {
  const cache = new EventCache(2);
  cache.merge("a", []);
  cache.merge("b", []);
  cache.get("a");
  cache.merge("c", []);
  assert.equal(cache.get("b"), undefined);
  assert.ok(cache.get("a"));
});

test("先読みを共有し、遡りと差分のカーソルを混ぜずに差分を最後まで読む", async (t) => {
  const paths: string[] = [];
  t.mock.method(globalThis, "fetch", async (path: string) => {
    paths.push(path);
    return Response.json({
      thread: { thread_id: "t", status: "archived" },
      events: paths.length === 4 ? [] : events(paths.length),
      limit: 1, has_more_before: paths.length === 1,
    });
  });
  const first = prefetchThreadEvents("t");
  assert.equal(prefetchThreadEvents("t"), first);
  assert.deepEqual((await first).thread, { thread_id: "t", status: "archived" });
  assert.equal(eventCache.get("t")?.hasMoreBefore, true);
  await fetchEvents("t", { before: 1 });
  await fetchEvents("t", { after: 2 });
  assert.deepEqual(paths, ["tail=true&limit=200", "before_seq=1&limit=200", "after_seq=2", "after_seq=3"]
    .map((query) => "/api/threads/t/events?" + query));
});
