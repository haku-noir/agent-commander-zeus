import type { Project, ServerEvent, Thread } from "./api.ts";

export function changesArchives(type: ServerEvent["type"]) {
  return type === "thread.archived" || type === "thread.deleted" || type === "project.deleted";
}

export function clearsSelection(selected: string | null, deleted: string) {
  return selected === deleted;
}

export function threadConfirmation(action: "archive" | "delete", thread: Thread, threads: Thread[]) {
  const children = threads.some((t) => t.parent_thread_id === thread.thread_id);
  const label = `スレッド『${thread.title}』`;
  if (action === "delete") {
    return label + "を削除しますか？画面から完全に消え、元に戻せません。" +
      (children ? "\n子スレッドは親から外れて残ります。" : "");
  }
  const running = thread.activity === "running" || thread.activity === "waiting_approval" ||
    thread.run_status === "running";
  return label + "を過去ログにアーカイブしますか？" +
    (running ? "\nこのスレッドは稼働中です。" : "") +
    (children ? "\n子スレッドは一緒にアーカイブされません。" : "");
}

export function workspaceConfirmation(project: Project, threads: Thread[]) {
  const count = threads.filter((t) =>
    t.project_id === project.project_id && t.status !== "archived"
  ).length;
  return `ワークスペース『${project.name}』を一覧から削除しますか？` +
    `含まれるアクティブなスレッド ${count} 件はすべて過去ログ（アーカイブ）へ移ります。` +
    "PC 上のフォルダは削除されません。";
}
