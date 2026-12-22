import { type ReactNode, useMemo, useState } from "react";

import type { ApprovalItem, Thread } from "./api";
import type { createBrowserNotify } from "./browserNotify";
import { ApprovalCard } from "./Approval";

type BrowserNotify = ReturnType<typeof createBrowserNotify>;

function NotificationSwitch({ notify }: { notify: BrowserNotify }) {
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const permission = notify.permission();
  const blocked = permission === "denied";
  const on = permission === "granted" && notify.enabled();

  async function change(value: boolean) {
    setBusy(true);
    setFailed(!(await notify.change(value)));
    setBusy(false);
  }

  return (
    <section className="approval-mode">
      <label className="switch-row">
        <span className="switch-label">デスクトップ通知（別タブ・背面のとき）</span>
        <select
          className="approval-mode-select"
          value={on ? "on" : "off"}
          disabled={busy || !permission || blocked}
          onChange={(event) => void change(event.target.value === "on")}
        >
          <option value="off">OFF</option>
          <option value="on">ON</option>
        </select>
      </label>
      {!permission && <p className="hint">このブラウザはデスクトップ通知に対応していません。</p>}
      {blocked && <p className="hint">ブラウザの設定で通知がブロックされています。</p>}
      {failed && !blocked && <p className="hint" role="status">通知の設定を変更できませんでした。</p>}
    </section>
  );
}

/** 回答待ちの承認・問いの一覧。押すと、その場で回答できる。 */
export function ApprovalsView({
  approvals,
  threads,
  onSettled,
  onOpenThread,
  modeSwitch,
  notify,
}: {
  approvals: ApprovalItem[];
  threads: Thread[];
  onSettled: () => void;
  onOpenThread: (threadId: string) => void;
  /** コマンド実行の承認モードの切替。 */
  modeSwitch: ReactNode;
  notify: BrowserNotify;
}) {
  const [open, setOpen] = useState<string | null>(null);
  const titles = useMemo(() => new Map(threads.map((t) => [t.thread_id, t.title])), [threads]);
  return (
    <section className="page" aria-labelledby="approvals-heading">
      <h2 id="approvals-heading" className="page-title">
        承認待ち{" "}
        <span className={`count${approvals.length > 0 ? " count-warn" : ""}`}>
          {approvals.length}
        </span>
      </h2>
      <div className="page-card approval-mode-card">
        {modeSwitch}
        <NotificationSwitch notify={notify} />
      </div>
      {approvals.length === 0 ? (
        <p className="empty">回答待ちの項目はありません。</p>
      ) : (
        <ul className="list">
          {approvals.map((item) => {
            return open === item.item_id ? (
              <li key={item.item_id}>
                <ApprovalCard
                  item={item}
                  threadTitle={titles.get(item.thread_id)}
                  onSettled={onSettled}
                />
                <div className="actions">
                  <button type="button" className="link" onClick={() => setOpen(null)}>
                    閉じる
                  </button>
                  <button
                    type="button"
                    className="link"
                    onClick={() => onOpenThread(item.thread_id)}
                  >
                    会話を開く
                  </button>
                </div>
              </li>
            ) : (
              <li key={item.item_id}>
                <button
                  type="button"
                  className="card card-button"
                  aria-expanded={false}
                  onClick={() => setOpen(item.item_id)}
                >
                  <span className="card-tags">
                    <span className="tag">{item.kind === "question" ? "問い" : "ツールの許可"}</span>
                  </span>
                  <span className="card-title">{item.payload_json.title ?? "（題なし）"}</span>
                  <span className="card-sub">{titles.get(item.thread_id) ?? ""}</span>
                </button>
              </li>
            );
          })}
        </ul>
      )}
    </section>
  );
}
