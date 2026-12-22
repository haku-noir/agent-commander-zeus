import type { ApprovalItem, Thread } from "./api";

const KEY = "acz.browser-notify";
type StorageSource = () => Pick<Storage, "getItem" | "setItem">;

export function createBrowserNotify(
  api: typeof Notification | null | undefined = globalThis.Notification,
  storage: StorageSource = () => window.localStorage,
  focus = () => window.focus(),
) {
  const known = new Set<string>();
  const active = new Map<string, Notification>();
  let loaded = false;
  let writeFailed = false;

  function enabled() {
    try {
      return !writeFailed && storage().getItem(KEY) === "on";
    } catch {
      return false;
    }
  }

  function close(id: string) {
    const notification = active.get(id);
    active.delete(id);
    notification?.close();
  }

  async function change(on: boolean) {
    if (on) {
      if (!api) return false;
      try {
        const permission = api.permission === "default"
          ? await api.requestPermission() : api.permission;
        if (permission !== "granted") return false;
      } catch {
        return false;
      }
    }
    try {
      storage().setItem(KEY, on ? "on" : "off");
      writeFailed = false;
      return enabled() === on;
    } catch {
      writeFailed = true;
      return false;
    }
  }

  function update(
    approvals: ApprovalItem[],
    threads: Pick<Thread, "thread_id" | "title">[],
    threadsLoaded: boolean,
    hidden: boolean,
    open: () => void,
  ) {
    if (!threadsLoaded) return;
    const pending = approvals.filter((item) =>
      item.state === "open" && (item.kind === "question" || item.kind === "tool_permission"),
    );
    const ids = new Set(pending.map((item) => item.item_id));
    for (const id of active.keys()) {
      if (!ids.has(id)) close(id);
    }

    const show = loaded && hidden && enabled() && api?.permission === "granted";
    loaded = true;
    for (const item of pending) {
      const id = item.item_id;
      if (known.has(id)) continue;
      // 前面や通知 OFF の間に受け取った項目も、後から通知しない。
      known.add(id);
      if (!show || !api) continue;
      const title = item.kind === "question" ? "承認待ち（問い）" : "承認待ち（ツールの許可）";
      const thread = threads.find((t) => t.thread_id === item.thread_id);
      const chars = [...[thread?.title, item.payload_json.title].filter(Boolean).join(" — ")];
      const body = chars.length > 120 ? chars.slice(0, 119).join("") + "…" : chars.join("");
      let notification: Notification;
      try {
        notification = new api(title, { body, tag: id });
      } catch {
        // 一部のモバイル環境では許可済みでもコンストラクタを使えない。
        continue;
      }
      active.set(id, notification);
      notification.onclose = () => active.delete(id);
      notification.onclick = () => {
        focus();
        open();
        close(id);
      };
    }
  }

  return {
    enabled, change, update,
    permission: () => api?.permission,
    closeAll: () => active.forEach((_, id) => close(id)),
  };
}
