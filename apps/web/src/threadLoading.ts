import type { Thread } from "./api.ts";

export type PrefetchResult = { id: string; thread: Thread | null };

export function paneState(
  selected: string | null,
  listed: Thread | null,
  result: PrefetchResult | null,
  threadsLoaded: boolean,
  archivesLoaded: boolean,
) {
  if (selected === null) return { thread: null, loading: false };
  const settled = result?.id === selected;
  const thread = listed ?? (settled ? result.thread : null);
  return { thread, loading: !thread && (!settled || !threadsLoaded || !archivesLoaded) };
}

// 実行中の通知は次の 1 回にまとめる。解除後は古い実行から再開しない。
export function coalesce(run: (signal: AbortSignal) => Promise<void>) {
  let current: AbortController | null = null;
  let queued = false;
  async function refresh() {
    if (current) {
      queued = true;
      return;
    }
    const controller = new AbortController();
    current = controller;
    try {
      do {
        queued = false;
        await run(controller.signal);
      } while (!controller.signal.aborted && queued);
    } finally {
      if (current === controller) current = null;
    }
  }
  function cancel() {
    current?.abort();
    current = null;
  }
  return { refresh, cancel };
}
