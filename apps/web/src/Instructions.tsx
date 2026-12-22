import { useEffect, useState } from "react";
import { ApiError, fetchInstruction, saveInstruction, type Project, type SavedInstruction } from "./api";

function Editor({ project }: { project: Project | null }) {
  const projectId = project?.project_id ?? null;
  const label = project ? `ワークスペース「${project.name}」` : "全ワークスペース";
  const [saved, setSaved] = useState<SavedInstruction | null>(null);
  const [draft, setDraft] = useState("");
  const [reload, setReload] = useState(0);
  const [pending, setPending] = useState(false);
  const [message, setMessage] = useState("");
  const [error, setError] = useState("");

  useEffect(() => {
    const controller = new AbortController();
    setSaved(null);
    setError("");
    setMessage("");
    fetchInstruction(projectId, controller.signal)
      .then((value) => {
        if (controller.signal.aborted) return;
        setSaved(value);
        setDraft(value.body);
      })
      .catch(() => {
        if (!controller.signal.aborted) setError("指示を読み取れません。");
      });
    return () => controller.abort();
  }, [projectId, reload]);

  const body = draft.trim();
  const size = new TextEncoder().encode(body).length;
  const changed = saved && body !== saved.body;

  async function commit(text: string) {
    if (!saved || pending) return;
    const question = text
      ? `${label}に次の指示を保存しますか？\n\n${text}`
      : `${label}の保存指示を解除しますか？`;
    if (!window.confirm(question)) return;
    setPending(true);
    setError("");
    setMessage("");
    try {
      const next = await saveInstruction(projectId, { body: text, revision: saved.revision });
      setSaved(next);
      setDraft(next.body);
      setMessage(next.body ? "保存しました。" : "解除しました。");
    } catch (e) {
      setError(e instanceof ApiError && e.status === 409
        ? "他の画面で変更されました。下書きが必要ならコピーしてから読み直してください。"
        : "保存できませんでした。");
    } finally {
      setPending(false);
    }
  }

  return (
    <div className="instruction-editor">
      <label>
        {label}
        {saved && (
          <textarea rows={4} value={draft} disabled={pending}
            placeholder="指示なし"
            onChange={(e) => { setDraft(e.target.value); setMessage(""); }} />
        )}
      </label>
      {!saved && !error && <span className="hint">読み込み中…</span>}
      {saved && <span className="hint">{size} / 4096 バイト</span>}
      {size > 4096 && <span role="alert">指示を短くしてください。</span>}
      {message && <span role="status">{message}</span>}
      {error && <span role="alert">{error}</span>}
      <div className="instruction-actions">
        <button className="button button-primary" type="button" disabled={pending || !changed || !body || size > 4096}
          onClick={() => void commit(body)}>保存</button>
        <button className="button" type="button" disabled={pending || !saved?.body}
          onClick={() => void commit("")}>解除</button>
        <button className="button" type="button" disabled={pending || (!saved && !error)}
          onClick={() => {
            if (!changed || window.confirm("編集内容を破棄して読み直しますか？")) setReload(reload + 1);
          }}>読み直す</button>
      </div>
    </div>
  );
}

export function Instructions({ project }: { project: Project | null }) {
  const [opened, setOpened] = useState(false);
  return (
    <details className="right-section instructions" onToggle={(e) => { if (e.currentTarget.open) setOpened(true); }}>
      <summary>保存した指示</summary>
      {opened && (
        <>
          <p className="hint">
            次の入力から毎回 AI に渡します。秘密は書かないでください。
            作業場所の規則と今回の依頼を優先し、保存した指示ではワークスペース別を優先します。
            解除しても過去の送信内容は消えません。
          </p>
          <Editor project={null} />
          {project
            ? <Editor key={project.project_id} project={project} />
            : <p className="hint">スレッドを選ぶとワークスペース別の指示を編集できます。</p>}
        </>
      )}
    </details>
  );
}
