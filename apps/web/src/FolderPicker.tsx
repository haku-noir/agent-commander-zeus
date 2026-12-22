import { useEffect, useState } from "react";

import {
  ApiError,
  type FolderListing,
  type Thread,
  type ThreadRole,
  browseFolders,
  createThread,
  launchTemplate,
  type ThreadTemplate,
  type TemplateSet,
} from "./api";
import { launchBody } from "./launch";
import { BranchIcon, CloseIcon, FolderIcon, UpIcon } from "./icons";
import { providerLabel } from "./labels";

const failureText = (error: unknown) => {
  if (error instanceof ApiError) {
    if (error.code === "server_outdated") {
      return "サーバーが画面より古い版です。サーバーを作り直して、起動し直してください。";
    }
    if (error.code === "outside_browse_roots") return "見せてよい範囲の外のフォルダです。";
    if (error.status === 404) return "フォルダがありません。";
    if (error.status === 400) return "作業フォルダは、存在するフォルダの絶対パスで指定してください。";
  }
  return "うまくいきませんでした。接続を確かめてください。";
};

/**
 * 新しいスレッドの作業フォルダを選ぶ画面。
 * 既存のワークスペースを 1 回押すか、サーバーのある PC のフォルダをたどって選ぶと、
 * 題を聞かずにスレッドを作る。
 */
export function FolderPicker({
  templates,
  templateSets,
  providers,
  defaultProvider,
  onCreated,
  onClose,
}: {
  templates: ThreadTemplate[];
  templateSets: TemplateSet[];
  providers: string[];
  defaultProvider: string | null;
  onCreated: (thread: Thread) => void;
  onClose: () => void;
}) {
  const [listing, setListing] = useState<FolderListing | null>(null);
  const [path, setPath] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [mode, setMode] = useState("");
  const [role, setRole] = useState<ThreadRole>("free");
  const [provider, setProvider] = useState("");
  const [typed, setTyped] = useState("");

  useEffect(() => {
    const controller = new AbortController();
    browseFolders(path, controller.signal)
      .then((next) => {
        setListing(next);
        setProblem(null);
        // 最初は、先頭の起点を開いておく。
        if (path === null && next.roots.length > 0) setPath(next.roots[0].path);
      })
      .catch((error: unknown) => {
        if (!controller.signal.aborted) setProblem(failureText(error));
      });
    return () => controller.abort();
  }, [path]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [onClose]);

  /** フォルダを決めて、スレッドを作る。 */
  const start = async (cwd: string) => {
    if (busy) return;
    if (missing) {
      setProblem("起動モードを選び直してください。");
      return;
    }
    setBusy(true);
    setProblem(null);
    try {
      if (mode) {
        const result = await launchTemplate(launchBody(mode, cwd));
        const primary = result.threads.find((item) => item.thread_id === result.primary_thread_id);
        if (!primary) throw new Error();
        onCreated(primary);
        return;
      }
      const thread = await createThread({
        cwd,
        role,
        ...(provider ? { provider } : {}),
      });
      onCreated(thread);
    } catch (error) {
      setProblem(mode
        ? "起動できませんでした。テンプレートやセット、作業フォルダの指定を確認してください。"
        : failureText(error));
      setBusy(false);
    }
  };

  const missing = mode && !templateSets.some((s) => mode === "set:" + s.set_id)
    && !templates.some((t) => mode === "template:" + t.template_id);
  const current = listing?.current ?? null;
  return (
    <div className="modal-scrim" role="presentation" onClick={onClose}>
      <div
        className="modal folder-picker"
        role="dialog"
        aria-modal="true"
        aria-labelledby="folder-picker-title"
        onClick={(event) => event.stopPropagation()}
      >
        <header className="modal-head">
          <h2 id="folder-picker-title">新しいスレッドの作業フォルダ</h2>
          <button type="button" className="icon-button" aria-label="閉じる" onClick={onClose}>
            <CloseIcon />
          </button>
        </header>

        <div className="modal-body">
          <label className="field">
            <span className="field-label">起動モード</span>
            <select value={mode} disabled={busy} onChange={(e) => setMode(e.target.value)}>
              <option value="">通常の空スレッド</option>
              {missing && <option disabled value={mode}>選択した項目がありません</option>}
              {templateSets.map((s) => <option key={s.set_id} value={"set:" + s.set_id}>セット: {s.name}</option>)}
              {templates.map((t) => <option key={t.template_id} value={"template:" + t.template_id}>テンプレート: {t.name}</option>)}
            </select>
          </label>
          {mode && <p className="hint">役割とプロバイダはテンプレート側の指定を使います。</p>}
          {problem && (
            <p className="problem" role="alert">
              {problem}
            </p>
          )}

          <section aria-label="既存のワークスペース">
            <h3>既存のワークスペース</h3>
            {!listing ? (
              <p className="empty">読み込み中です。</p>
            ) : listing.known_projects.length === 0 ? (
              <p className="empty">既存のワークスペースはありません。</p>
            ) : (
              <ul className="folder-list known-list">
                {listing.known_projects.map((project) => (
                  <li key={project.path}>
                    <button
                      type="button"
                      className="folder-row"
                      disabled={busy}
                      title={`${project.path} でスレッドを始める`}
                      onClick={() => void start(project.path)}
                    >
                      {project.is_git_repo ? <BranchIcon /> : <FolderIcon />}
                      <span className="folder-name">{project.name}</span>
                      <span className="folder-path">{`\u200e${project.path}`}</span>
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </section>

          <section aria-labelledby="browse-heading">
            <h3 id="browse-heading">フォルダを選ぶ</h3>
            <div className="folder-roots">
              {(listing?.roots ?? []).map((root) => (
                <button
                  key={root.path}
                  type="button"
                  className={`button${current?.path === root.path ? " is-current" : ""}`}
                  title={root.path}
                  onClick={() => setPath(root.path)}
                >
                  <FolderIcon size={14} /> {root.name}
                </button>
              ))}
            </div>
            {current && (
              <>
                <div className="folder-current">
                  <button
                    type="button"
                    className="icon-button"
                    disabled={listing?.parent == null}
                    aria-label="上のフォルダへ"
                    title="上のフォルダへ"
                    onClick={() => listing?.parent != null && setPath(listing.parent)}
                  >
                    <UpIcon />
                  </button>
                  <span className="folder-here" title={current.path}>
                    {current.is_git_repo && <BranchIcon size={14} />}
                    {current.path}
                  </span>
                  <button
                    type="button"
                    className="button button-primary"
                    disabled={busy}
                    onClick={() => void start(current.path)}
                  >
                    このフォルダで始める
                  </button>
                </div>
                <ul className="folder-list">
                  {listing?.entries.map((entry) => (
                    <li key={entry.path}>
                      <button
                        type="button"
                        className="folder-row"
                        title={`${entry.name} を開く`}
                        onClick={() => setPath(entry.path)}
                      >
                        <FolderIcon />
                        <span className="folder-name">{entry.name}</span>
                        {entry.is_git_repo && (
                          <span className="git-mark" title="Git のリポジトリ">
                            <BranchIcon size={13} /> Git
                          </span>
                        )}
                      </button>
                    </li>
                  ))}
                </ul>
                {listing?.entries.length === 0 && (
                  <p className="empty">この中にフォルダはありません。</p>
                )}
                {listing?.truncated && (
                  <p className="hint">数が多いため、先頭の 200 件だけを表示しています。</p>
                )}
              </>
            )}
          </section>

          <details className="picker-options">
            <summary>詳しい指定（役割、プロバイダ、パスの入力）</summary>
            <div className="picker-grid">
              <label className="field">
                <span className="field-label">役割</span>
                <select disabled={!!mode} value={role} onChange={(event) => setRole(event.target.value as ThreadRole)}>
                  <option value="free">フリー</option>
                  <option value="coordinator">統括</option>
                </select>
              </label>
              {providers.length > 0 && (
                <label className="field">
                  <span className="field-label">プロバイダ</span>
                  <select disabled={!!mode} value={provider} onChange={(event) => setProvider(event.target.value)}>
                    <option value="">
                      {defaultProvider ? `既定（${providerLabel(defaultProvider)}）` : "指定しない"}
                    </option>
                    {providers.map((name) => (
                      <option key={name} value={name}>
                        {providerLabel(name)}
                      </option>
                    ))}
                  </select>
                </label>
              )}
            </div>
            <form
              className="picker-typed"
              onSubmit={(event) => {
                event.preventDefault();
                if (typed.trim() !== "") void start(typed.trim());
              }}
            >
              <label className="field">
                <span className="field-label">作業フォルダを直接入力（任意）</span>
                <input
                  type="text"
                  spellCheck={false}
                  value={typed}
                  onChange={(event) => setTyped(event.target.value)}
                />
              </label>
              <button type="submit" className="button" disabled={busy || typed.trim() === ""}>
                このパスで始める
              </button>
            </form>
          </details>
        </div>
      </div>
    </div>
  );
}
