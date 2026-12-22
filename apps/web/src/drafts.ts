type DraftStorage = Pick<Storage, "getItem" | "setItem" | "removeItem" | "key" | "length">;

const PREFIX = "acz.draft.";
const LIMIT = 200;

// 新しいスレッドの登録時だけ、更新が古い順に整理する。
function prune(storage: DraftStorage, newest: string) {
  const keys: string[] = [];
  for (let i = 0; i < storage.length; i++) {
    const key = storage.key(i);
    if (key !== newest && key?.startsWith(PREFIX)) keys.push(key);
  }
  if (keys.length < LIMIT) return;
  const entries = keys.map((key) => ({ key, time: Number(storage.getItem(key)?.split("\n", 1)[0]) || 0 }));
  entries.sort((a, b) => a.time - b.time);
  for (const { key } of entries.slice(0, entries.length + 1 - LIMIT)) storage.removeItem(key);
}

export function createDrafts(storage: () => DraftStorage, now = Date.now) {
  const fallback = new Map<string, string>();
  const listeners = new Set<() => void>();

  function read(id: string): string {
    const pending = fallback.get(id);
    if (pending !== undefined) return pending;
    try {
      const value = storage().getItem(PREFIX + id);
      return value == null ? "" : value.slice(value.indexOf("\n") + 1);
    } catch {
      return "";
    }
  }

  function write(id: string, body: string) {
    const key = PREFIX + id;
    fallback.delete(id);
    try {
      const store = storage();
      if (body === "") {
        store.removeItem(key);
      } else {
        const fresh = store.getItem(key) === null;
        store.setItem(key, now() + "\n" + body);
        if (fresh) prune(store, key);
      }
    } catch {
      // 保存できない場合も、ページ内の移動では書きかけを残す。
      fallback.set(id, body);
      if (fallback.size > LIMIT) fallback.delete(fallback.keys().next().value!);
    }
    for (const notify of listeners) notify();
  }

  return {
    read,
    write,
    subscribe(notify: () => void) {
      listeners.add(notify);
      return () => listeners.delete(notify);
    },
    sent(id: string, submitted: string) {
      // 送信中に書き始めた次の発言は消さない。
      if (read(id) === submitted) write(id, "");
    },
    rewind(id: string, body: string) {
      if (read(id).trim() === "") write(id, body);
    },
  };
}

export const drafts = createDrafts(() => window.localStorage);
