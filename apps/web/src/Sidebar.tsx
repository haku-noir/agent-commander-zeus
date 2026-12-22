import { type ReactNode, useMemo, useState } from "react";

import {
  ApiError, type Project, type Thread, archiveThread, createThread, deleteThread,
  deleteWorkspace, unarchiveThread,
} from "./api";
import { threadConfirmation, workspaceConfirmation } from "./threadActions";
import {
  AlertCircleIcon,
  ArchiveIcon,
  RestoreIcon,
  TrashIcon,
  BellIcon,
  ChatIcon,
  ChevronIcon,
  BranchIcon,
  FolderIcon,
  PlusIcon,
  ProviderIcon,
} from "./icons";
import { ACTIVITY_LABEL, ROLE_LABEL, modelLine, providerLabel } from "./labels";
import type { View } from "./nav";
import { buildThreadTree, hasSelected, summarizeDescendants, type ThreadNode } from "./threadTree";
import type { ServerView } from "./useServer";

export type { View };

function ThreadRow({
  thread,
  conflicted,
  selected,
  onSelect,
}: {
  thread: Thread;
  /** ほかの作業場所と、同じファイルを編集しているか。 */
  conflicted: boolean;
  selected: boolean;
  onSelect: () => void;
}) {
  const status = [
    ROLE_LABEL[thread.role],
    ACTIVITY_LABEL[thread.activity],
    thread.provider
      ? `${providerLabel(thread.provider)} / ${modelLine(thread.model, thread.effort)}`
      : providerLabel(null),
  ].join("・");
  return (
    <button
      type="button"
      className={`tree-thread${selected ? " is-selected" : ""}`}
      aria-current={selected ? "page" : undefined}
      title={status}
      onClick={onSelect}
    >
      {thread.provider ? <ProviderIcon provider={thread.provider} size={15} /> : <ChatIcon size={15} />}
      <span className="tree-title">{thread.title}</span>
      {thread.role === "coordinator" && <span className="mini-tag">統括</span>}
      {(conflicted || thread.rate_limited) && (
        <span
          className="mini-warn"
          title={conflicted ? "編集の衝突があります" : "利用上限に達しています"}
        >
          <AlertCircleIcon size={14} />
        </span>
      )}
      {thread.open_approvals > 0 && (
        <span className="count count-alert" title="回答待ち">
          {thread.open_approvals}
        </span>
      )}
      <span className={`state-dot state-${thread.activity}`} aria-hidden="true" />
      <span className="visually-hidden">{ACTIVITY_LABEL[thread.activity]}</span>
    </button>
  );
}

/** 左のサイドバー。新しいスレッド、承認待ちなどの入口、ワークスペースごとのスレッドの木。 */
export function Sidebar({
  server,
  view,
  selected,
  onSelectThread,
  onView,
  onPickFolder,
  onCreated,
  onDeleted,
}: {
  server: ServerView;
  view: View;
  selected: string | null;
  onSelectThread: (threadId: string) => void;
  onView: (view: View) => void;
  /** フォルダを選ぶ画面を開く。 */
  onPickFolder: () => void;
  /** ワークスペースの横の「+」で、スレッドを作った。 */
  onCreated: (thread: Thread) => void;
  onDeleted: (id: string) => void;
}) {
  const [closed, setClosed] = useState<Set<string>>(() => new Set());
  const [creating, setCreating] = useState<string | null>(null);
  const [failed, setFailed] = useState<string | null>(null);

  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const disabled = busy || creating !== null;
  const perform = async (request: () => Promise<unknown>, confirmation?: string) => {
    if (disabled || (confirmation && !window.confirm(confirmation))) return;
    setBusy(true);
    setProblem(null);
    try {
      await request();
      server.refreshWithArchives();
    } catch (error) {
      if (error instanceof ApiError && error.status === 404) {
        setProblem("対象はすでに削除されています。");
        server.refreshWithArchives();
      } else if (error instanceof ApiError && error.status === 409) {
        setProblem("現在の状態では操作できません。稼働状況を確認してください。");
      } else if (error instanceof ApiError) {
        setProblem(`サーバーが操作を受け付けませんでした（${error.code}）。`);
      } else {
        setProblem("通信に失敗しました。接続を確認してください。");
      }
    } finally {
      setBusy(false);
    }
  };

  const actions = (thread: Thread) => {
    const id = thread.thread_id;
    const archived = thread.status === "archived";
    const label = archived ? "元に戻す" : "アーカイブ";
    return (
      <div className="thread-actions">
        <button type="button" className="icon-button" disabled={disabled}
          title={label} aria-label={`${thread.title} を${label}`}
          onClick={() => archived
            ? void perform(() => unarchiveThread(id))
            : void perform(() => archiveThread(id), threadConfirmation("archive", thread, server.threads))}>
          {archived ? <RestoreIcon /> : <ArchiveIcon />}
        </button>
        <button type="button" className="icon-button" disabled={disabled}
          title="削除" aria-label={`${thread.title} を削除`}
          onClick={() => void perform(async () => {
            const result = await deleteThread(id);
            onDeleted(result.thread_id);
          }, threadConfirmation("delete", thread, server.threads))}>
          <TrashIcon />
        </button>
      </div>
    );
  };

  const [expanded, setExpanded] = useState(false);
  const [filter, setFilter] = useState("");
  const [count, setCount] = useState(50);
  const archives = server.threads.filter((t) => t.status === "archived").reverse();
  const matches = expanded
    ? archives.filter((t) => t.title.toLowerCase().includes(filter.trim().toLowerCase()))
    : [];
  const byProject = useMemo(() => {
    const groups = new Map<string, Thread[]>();
    for (const thread of server.threads) {
      if (thread.status === "archived") continue;
      const group = groups.get(thread.project_id) ?? [];
      group.push(thread);
      groups.set(thread.project_id, group);
    }
    return new Map([...groups].map(([id, threads]) => [id, buildThreadTree(threads)]));
  }, [server.threads]);
  const conflicted = useMemo(
    () => new Set(server.conflicts.flatMap((conflict) => conflict.thread_ids)),
    [server.conflicts],
  );
  const unread = server.notifications.filter((item) => item.read_at === null);
  const badgeLevel = unread.some((item) => item.level === "action")
    ? "count-alert"
    : unread.some((item) => item.level === "warn") ? "count-warn" : "";

  const toggle = (projectId: string) => {
    const next = new Set(closed);
    if (!next.delete(projectId)) next.add(projectId);
    setClosed(next);
  };

  /** 確認なしで、そのワークスペースのフォルダにスレッドを作る。 */
  const quickCreate = async (project: Project) => {
    if (creating !== null) return;
    setCreating(project.project_id);
    setFailed(null);
    try {
      const thread = await createThread({
        cwd: project.root_path,
      });
      setClosed((current) => {
        const next = new Set(current);
        next.delete(project.project_id);
        return next;
      });
      onCreated(thread);
    } catch {
      setFailed(project.project_id);
    } finally {
      setCreating(null);
    }
  };

  const [opened, setOpened] = useState(() => new Set<string>());
  const renderNode = (node: ThreadNode): ReactNode => {
    const { thread, children } = node;
    const id = thread.thread_id;
    const summary = children.length ? summarizeDescendants(node) : null;
    const forced = view === "thread" && hasSelected(node, selected);
    const open = forced || opened.has(id);
    return (
      <li key={id}>
        <div className="thread-branch">
          {summary && (
            <button type="button" className="icon-button" aria-expanded={open}
              aria-label={`${thread.title} の子スレッド`}
              title={forced ? "選択中のスレッドを表示しています" : open ? "折りたたむ" : "展開する"}
              disabled={forced}
              onClick={() => setOpened((current) => {
                const next = new Set(current);
                if (!next.delete(id)) next.add(id);
                return next;
              })}>
              <ChevronIcon open={open} size={14} />
            </button>
          )}
          <ThreadRow thread={thread} conflicted={conflicted.has(id)}
            selected={view === "thread" && selected === id} onSelect={() => onSelectThread(id)} />
          {actions(thread)}
        </div>
        {summary && (
          <div className="thread-summary">
            <span className="mini-tag">子 {summary.total}</span>
            {summary.active > 0 && <span>稼働中 {summary.active}</span>}
            {summary.openApprovals > 0 && (
              <span className="count count-warn">承認待ち {summary.openApprovals}</span>
            )}
          </div>
        )}
        {open && summary && <ul className="tree-threads">{children.map(renderNode)}</ul>}
      </li>
    );
  };

  const nav = (id: View, label: string, icon: ReactNode, badge?: ReactNode) => (
    <button
      type="button"
      className={`nav-item${view === id ? " is-selected" : ""}`}
      aria-current={view === id ? "page" : undefined}
      onClick={() => onView(id)}
    >
      {icon}
      <span className="nav-label">{label}</span>
      {badge}
    </button>
  );

  return (
    <nav className="sidebar" aria-label="スレッドとワークスペース">
      <button type="button" className="new-thread-button" onClick={onPickFolder}>
        <PlusIcon size={16} /> 新規スレッド
      </button>

      <div className="nav-list">
        {nav(
          "approvals",
          "承認待ち",
          <AlertCircleIcon />,
          server.approvals.length > 0 && (
            <span className="count count-warn" aria-label={`${server.approvals.length} 件`}>
              {server.approvals.length}
            </span>
          ),
        )}
        {nav(
          "notifications",
          "通知",
          <BellIcon />,
          server.unreadNotifications > 0 && (
            <span className={`count ${badgeLevel}`} aria-label={`未読 ${server.unreadNotifications} 件`}>
              {server.unreadNotifications}
            </span>
          ),
        )}
      </div>

      <div className="tree-head">
        <span>ワークスペース</span>
        <button
          type="button"
          className="icon-button"
          aria-label="フォルダを選んで、ワークスペースを足す"
          title="フォルダを選んで、ワークスペースを足す"
          onClick={onPickFolder}
        >
          <PlusIcon />
        </button>
      </div>

      {problem && (
        <div className="problem tree-problem" role="alert">
          {problem} <button type="button" className="link" onClick={() => setProblem(null)}>閉じる</button>
        </div>
      )}
      <div className="tree">
        {server.projects.length === 0 && (
          <p className="empty">
            ワークスペースはまだありません。「新規スレッド」からフォルダを選ぶと、ここに並びます。
          </p>
        )}
        {server.projects.map((project) => {
          const threads = byProject.get(project.project_id) ?? [];
          const open = !closed.has(project.project_id);
          return (
            <div key={project.project_id} className="tree-project">
              <div className="tree-project-row">
                <button
                  type="button"
                  className="tree-project-toggle"
                  aria-expanded={open}
                  title={project.root_path}
                  onClick={() => toggle(project.project_id)}
                >
                  <ChevronIcon open={open} size={14} />
                  {project.is_git_repo ? <BranchIcon size={15} /> : <FolderIcon size={15} />}
                  <span className="tree-title">{project.name}</span>
                </button>
                <button type="button" className="icon-button tree-add"
                  disabled={disabled || !server.threadsLoaded}
                  aria-label={`ワークスペースを削除（${project.name}）`} title="ワークスペースを削除"
                  onClick={() => void perform(() => deleteWorkspace(project.project_id),
                    workspaceConfirmation(project, server.threads))}>
                  <TrashIcon />
                </button>
                <button
                  type="button"
                  className="icon-button tree-add"
                  disabled={disabled}
                  aria-label={`${project.name} に新しいスレッドを作る`}
                  title="このワークスペースに新しいスレッドを作る"
                  onClick={() => void quickCreate(project)}
                >
                  <PlusIcon />
                </button>
              </div>
              {failed === project.project_id && (
                <p className="problem tree-problem" role="alert">
                  作れませんでした。フォルダがあるかを確かめてください。
                </p>
              )}
              {open && threads.length > 0 && (
                <ul className="tree-threads">
                  {threads.map(renderNode)}
                </ul>
              )}
            </div>
          );
        })}
      </div>

      {archives.length > 0 && (
        <section className="archives">
          <button type="button" className="tree-project-toggle" aria-expanded={expanded}
            onClick={() => setExpanded(!expanded)}>
            <ChevronIcon open={expanded} size={14} />
            過去ログ（アーカイブ） {archives.length}
          </button>
          {expanded && <>
            <input type="search" aria-label="過去ログの題で絞り込み" placeholder="題で絞り込み"
              value={filter} onChange={(e) => { setFilter(e.target.value); setCount(50); }} />
            <ul className="tree-threads">
              {matches.slice(0, count).map((thread) => (
                <li key={thread.thread_id} className="thread-branch">
                  <ThreadRow thread={thread} conflicted={false}
                    selected={view === "thread" && selected === thread.thread_id}
                    onSelect={() => onSelectThread(thread.thread_id)} />
                  {actions(thread)}
                </li>
              ))}
            </ul>
            {!matches.length && <p className="empty">該当する過去ログはありません</p>}
            {matches.length > count && <button className="link" type="button"
              onClick={() => setCount(count + 50)}>さらに表示（残り {matches.length - count} 件）</button>}
          </>}
        </section>
      )}
      {server.health && <div className="sidebar-foot">ACZ v{server.health.version}</div>}
    </nav>
  );
}
