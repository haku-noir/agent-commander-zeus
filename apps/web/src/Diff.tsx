import { useEffect, useState } from "react";

import { type Thread, type WorkingDiff, fetchDiff } from "./api";

const STATUS_LABEL: Record<string, string> = {
  M: "変更",
  A: "追加",
  D: "削除",
  R: "名前の変更",
  "?": "未追跡",
};

/** `git status` の 2 文字を、画面に出す言葉にする。 */
const statusLabel = (code: string) => STATUS_LABEL[code.trim().charAt(0)] ?? "変更";

export function Diff({
  thread,
  latestSeq,
  titles,
}: {
  thread: Thread;
  /** スレッドに追記された、最新のイベントの番号。変わったら読み直す。 */
  latestSeq: number;
  /** スレッドの題。衝突の相手を、ID ではなく題で出すために使う。 */
  titles: Map<string, string>;
}) {
  const [diff, setDiff] = useState<WorkingDiff | null>(null);
  const [failed, setFailed] = useState(false);
  const [reload, setReload] = useState(0);

  useEffect(() => {
    const controller = new AbortController();
    fetchDiff(thread.thread_id, controller.signal)
      .then((next) => {
        setDiff(next);
        setFailed(false);
      })
      .catch(() => {
        if (!controller.signal.aborted) setFailed(true);
      });
    return () => controller.abort();
  }, [thread.thread_id, latestSeq, reload]);

  if (failed) return <p className="empty">差分を読み込めませんでした。</p>;
  if (diff === null) return <p className="empty">読み込み中です。</p>;
  if (!diff.available) {
    return <p className="empty">この作業フォルダは Git のリポジトリではないので、差分を出せません。</p>;
  }
  return (
    <div className="stack">
      {diff.conflicts.length > 0 && (
        <div className="banner" role="alert">
          ほかの作業場所でも、同じファイルが編集されています。
          <ul className="plain">
            {diff.conflicts.map((conflict) => (
              <li key={conflict.path}>
                <code>{conflict.path}</code>（
                {conflict.thread_ids
                  .filter((id) => id !== thread.thread_id)
                  .map((id) => titles.get(id) ?? "別のスレッド")
                  .join("、")}
                ）
              </li>
            ))}
          </ul>
        </div>
      )}
      <div className="actions">
        <span className="hint">コミットしていない変更: {diff.files.length} 件</span>
        <button type="button" className="button" onClick={() => setReload(reload + 1)}>
          読み直す
        </button>
      </div>
      {diff.files.length === 0 ? (
        <p className="empty">コミットしていない変更はありません。</p>
      ) : (
        <>
          <ul className="plain">
            {diff.files.map((file) => (
              <li key={file.path}>
                <span className="chip">{statusLabel(file.code)}</span> <code>{file.path}</code>
              </li>
            ))}
          </ul>
          {diff.diff !== "" && <pre className="document diff">{diff.diff}</pre>}
          {diff.truncated && (
            <p className="empty">差分が大きいので、途中までを表示しています。</p>
          )}
        </>
      )}
    </div>
  );
}
