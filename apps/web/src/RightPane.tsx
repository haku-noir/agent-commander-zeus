import { useState, type ReactNode } from "react";

import type { Thread } from "./api";
import { ChevronIcon, ProviderIcon } from "./icons";
import { ACTIVITY_LABEL, ROLE_LABEL } from "./labels";
import { ApprovalModeSwitch } from "./Approval";
import { Instructions } from "./Instructions";
import { buildThreadTree, hasSelected, summarizeDescendants, type ThreadNode } from "./threadTree";
import type { ServerView } from "./useServer";

/** 右のペイン。保存した指示、同じワークスペースのスレッド、承認モードの切替。 */
export function RightPane({
  server,
  thread,
  onSelectThread,
}: {
  server: ServerView;
  /** 選んでいるスレッド。 */
  thread: Thread | null;
  onSelectThread: (threadId: string) => void;
}) {
  const project = thread
    ? (server.projects.find((p) => p.project_id === thread.project_id) ?? null)
    : null;
  const roots = buildThreadTree(
    thread
      ? server.threads.filter((t) => t.project_id === thread.project_id)
      : server.threads.filter((t) => t.activity !== "idle"),
  );
  const [opened, setOpened] = useState(() => new Set<string>());
  const renderNode = (node: ThreadNode): ReactNode => {
    const { thread: t, children } = node;
    const id = t.thread_id;
    const summary = children.length ? summarizeDescendants(node) : null;
    const forced = hasSelected(node, thread?.thread_id ?? null);
    const open = forced || opened.has(id);
    return (
      <li key={id}>
        <div className="thread-branch">
          {summary && (
            <button
              type="button"
              className="icon-button"
              aria-expanded={open}
              aria-label={`${t.title} の子スレッドを${forced ? "表示中（選択中のスレッドを含む）" : open ? "折りたたむ" : "展開する"}`}
              disabled={forced}
              onClick={() => setOpened((current) => {
                const next = new Set(current);
                if (!next.delete(id)) next.add(id);
                return next;
              })}
            >
              <ChevronIcon open={open} size={14} />
            </button>
          )}
          <button
            type="button"
            className={`agent-item${id === thread?.thread_id ? " is-selected" : ""}`}
            title={`${ROLE_LABEL[t.role]}・${t.title}`}
            onClick={() => onSelectThread(id)}
          >
            <ProviderIcon provider={t.provider} size={17} />
            <span className="agent-title">{t.title}</span>
            <span className="agent-state">
              <span className={`state-dot state-${t.activity}`} aria-hidden="true" />
              {ACTIVITY_LABEL[t.activity]}
            </span>
          </button>
        </div>
        {summary && (
          <div className="thread-summary">
            <span>子 {summary.total}</span>
            {summary.active > 0 && <span>稼働中 {summary.active}</span>}
            {summary.openApprovals > 0 && <span>承認待ち {summary.openApprovals}</span>}
          </div>
        )}
        {open && summary && <ul className="agent-list">{children.map(renderNode)}</ul>}
      </li>
    );
  };

  return (
    <aside className="rightpane" aria-label="指示とスレッド">
      <div className="rightpane-scroll">
        <Instructions project={project} />
        <section className="right-section" aria-labelledby="agents-heading">
          <div className="right-head">
            <h2 id="agents-heading">{thread ? "このワークスペースのスレッド" : "動いているスレッド"}</h2>
          </div>
          {roots.length === 0 ? (
            <p className="empty">ありません。</p>
          ) : (
            <ul className="agent-list">{roots.map(renderNode)}</ul>
          )}
        </section>
      </div>
      <ApprovalModeSwitch mode={server.approvalMode} onChanged={server.refreshApprovalMode} />
    </aside>
  );
}
