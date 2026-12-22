import { useState } from "react";
import { ApiError, type Thread, setThreadTemplate } from "./api";
import type { ServerView } from "./useServer";

function failure(error: unknown) {
  if (error instanceof ApiError && error.code === "thread_archived") {
    return "アーカイブ済みのスレッドは変更できません。";
  }
  return "変更できませんでした。サーバーの接続を確認してください。";
}

export function ThreadTemplatePicker({ thread, server }: { thread: Thread; server: ServerView }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const id = thread.template_id;
  const current = server.templates.find((t) => t.template_id === id);
  const name = current?.name ?? thread.template_name ?? (id ? "未取得" : "なし");
  if (thread.status === "archived") return <>{name}</>;

  async function change(value: string) {
    setBusy(true);
    setError("");
    try {
      await setThreadTemplate(thread.thread_id, value || null);
      await server.refresh();
    } catch (e) {
      setError(failure(e));
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <select aria-label="テンプレート" disabled={busy} value={id ?? ""} onChange={(e) => void change(e.target.value)}>
        <option value="">なし</option>
        {id && !current && <option value={id}>{name}</option>}
        {server.templates.map((t) => <option key={t.template_id} value={t.template_id}>{t.name}</option>)}
      </select>
      {error && <p className="problem" role="alert">{error}</p>}
    </>
  );
}
