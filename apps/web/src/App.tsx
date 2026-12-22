import { clearsSelection } from "./threadActions";
import { paneState, type PrefetchResult } from "./threadLoading";
import { prefetchThreadEvents } from "./eventCache";
import { createBrowserNotify } from "./browserNotify";
import { Notifications } from "./Notifications";
import { contextDisplay } from "./contextUsage";
import { useCallback, useEffect, useEffectEvent, useState } from "react";

import { type Thread, promoteThread, renameThread } from "./api";
import { ApprovalModeSwitch } from "./Approval";
import { Conversation, UsageLine } from "./Conversation";
import { RateLimitPolicy, useRateLimit } from "./RateLimitPolicy";
import { Diff } from "./Diff";
import { ThreadTemplatePicker } from "./ThreadTemplatePicker";
import { FolderPicker } from "./FolderPicker";
import { ArrowLeftIcon, ArrowRightIcon, BrandMark, MoonIcon, PanelIcon, PencilIcon, SunIcon } from "./icons";
import { ACTIVITY_LABEL, ROLE_LABEL, modelLine, providerLabel } from "./labels";
import { ApprovalsView } from "./Pages";
import { QuotaRings } from "./QuotaRings";
import { RightPane } from "./RightPane";
import { HOME, type MobilePane, type Nav, type View, fromHash, navOfState, sameNav, toHash } from "./nav";
import { Sidebar } from "./Sidebar";
import { keyboardOpen } from "./timeline";
import { type LinkState, type ServerView, useServer } from "./useServer";

type DetailTab = "conversation" | "diff" | "overview";
type Theme = "light" | "dark";

const THEME_KEY = "acz.theme";
const RIGHT_KEY = "acz.right";
/** 最後に開いていたスレッドの場所。次に開いたときに、そこから始める。 */
const LAST_KEY = "acz.last";
/** このタブの履歴で、いちばん先まで進んだ番号。 */
const TOP_KEY = "acz.nav-top";

const LINK_LABEL: Record<LinkState, string> = {
  connecting: "接続中",
  connected: "接続済み",
  disconnected: "未接続",
};

/** 保存してある値を読む。保存できない環境では、既定の値を使う。 */
function stored(key: string): string | null {
  try {
    return window.localStorage.getItem(key);
  } catch {
    return null;
  }
}

function store(key: string, value: string) {
  try {
    window.localStorage.setItem(key, value);
  } catch {
    // 保存できなくても、この画面の中では切り替わる。
  }
}

/** ライトとダークの切り替え。既定はライトで、選んだものを覚えておく。 */
function useTheme(): [Theme, () => void] {
  const [theme, setTheme] = useState<Theme>(() => (stored(THEME_KEY) === "dark" ? "dark" : "light"));
  useEffect(() => {
    document.documentElement.dataset.theme = theme;
  }, [theme]);
  const toggle = () => {
    const next = theme === "dark" ? "light" : "dark";
    store(THEME_KEY, next);
    setTheme(next);
  };
  return [theme, toggle];
}

/**
 * 画面のキーボードが出ているか。出ている間は、下のタブを隠して、入力欄と送信のボタンに
 * 場所を譲る。キーボードの無い画面では、いつも `false`。
 */
function useKeyboardOpen(): boolean {
  const [open, setOpen] = useState(false);
  useEffect(() => {
    const viewport = window.visualViewport;
    if (!viewport) return;
    // 画面の向きごとに、いちばん高かったときを、キーボードの無い高さとして覚える。
    let width = viewport.width;
    let full = viewport.height;
    const check = () => {
      if (viewport.width !== width) {
        width = viewport.width;
        full = viewport.height;
      }
      full = Math.max(full, viewport.height);
      setOpen(keyboardOpen(full, viewport.height));
    };
    viewport.addEventListener("resize", check);
    return () => viewport.removeEventListener("resize", check);
  }, []);
  return open;
}

interface NavEntry {
  nav: Nav;
  /** この画面を開いてから、何回移動した先か。0 なら、戻る先が無い。 */
  index: number;
}

/**
 * 画面のいまの場所。移動するたびにブラウザの履歴に載せるので、ブラウザの「戻る」と、
 * 画面の戻るボタンの両方で、前の場所へ戻れる。
 */
function useNav() {
  const [entry, setEntry] = useState<NavEntry>(() => {
    // 読み込み直したときは、履歴に載っている場所から続ける。
    const kept = navOfState(window.history.state);
    if (kept) return kept;
    // URL が場所を指していなければ、最後に開いていたスレッドを開く。
    const nav = fromHash(window.location.hash) ?? fromHash(stored(LAST_KEY) ?? "") ?? HOME;
    return { nav, index: 0 };
  });

  // 進める先があるかを知るために、いちばん先まで進んだ番号を覚えておく。
  const [top, setTop] = useState(() => {
    let saved = 0;
    try {
      saved = Number(window.sessionStorage.getItem(TOP_KEY)) || 0;
    } catch {
      // 覚えておけない環境では、読み込み直すまでの分だけを数える。
    }
    // 新しく開いたときは、前の分を持ち越さない。
    return navOfState(window.history.state) ? Math.max(saved, entry.index) : 0;
  });
  const reach = (index: number) => {
    setTop(index);
    try {
      window.sessionStorage.setItem(TOP_KEY, String(index));
    } catch {
      // 上と同じ。
    }
  };

  const remember = (nav: Nav) => {
    if (nav.view === "thread" && nav.thread !== null) store(LAST_KEY, toHash(nav));
  };

  useEffect(() => {
    window.history.replaceState(entry, "", toHash(entry.nav));
    const onPop = (event: PopStateEvent) => {
      const next = navOfState(event.state) ?? {
        nav: fromHash(window.location.hash) ?? HOME,
        index: 0,
      };
      remember(next.nav);
      setEntry(next);
    };
    window.addEventListener("popstate", onPop);
    return () => window.removeEventListener("popstate", onPop);
    // 最初の 1 回だけ、いまの場所を履歴に書く。
  }, []);

  const go = (nav: Nav) => {
    if (sameNav(nav, entry.nav)) return;
    const next = { nav, index: entry.index + 1 };
    window.history.pushState(next, "", toHash(nav));
    remember(nav);
    setEntry(next);
    // 新しい場所へ移ると、その先に進める場所は無くなる。
    reach(next.index);
  };

  const onDeleted = useCallback((id: string) => {
    if (fromHash(stored(LAST_KEY) ?? "")?.thread === id) store(LAST_KEY, toHash(HOME));
    // 応答を待つ間に別のスレッドへ移った場合は、その選択を保つ。
    const current = navOfState(window.history.state);
    if (!current || !clearsSelection(current.nav.thread, id)) return;
    const nav = current.nav.view === "thread" ? HOME : { ...current.nav, thread: null };
    const next = { ...current, nav };
    window.history.replaceState(next, "", toHash(nav));
    setEntry(next);
  }, []);

  return {
    onDeleted,
    nav: entry.nav,
    go,
    back: () => window.history.back(),
    forward: () => window.history.forward(),
    canBack: entry.index > 0,
    canForward: entry.index < top,
  };
}

/** API と通知の 2 つの接続を、1 つの札にまとめる。悪いほうの状態を出す。 */
function LinkBadge({ api, socket }: { api: LinkState; socket: LinkState }) {
  const state: LinkState =
    api === "disconnected" || socket === "disconnected"
      ? "disconnected"
      : api === "connecting" || socket === "connecting"
        ? "connecting"
        : "connected";
  return (
    <span
      className={`link-badge link-${state}`}
      role="status"
      title={`API: ${LINK_LABEL[api]} / 通知: ${LINK_LABEL[socket]}`}
    >
      <span className="dot" aria-hidden="true" />
      <span className="link-text">{LINK_LABEL[state]}</span>
    </span>
  );
}

/** スレッドの題。押すと、その場で書き換えられる。 */
function ThreadTitle({ thread, onRenamed }: { thread: Thread; onRenamed: () => void }) {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(thread.title);
  const [failed, setFailed] = useState(false);

  const save = async (event: { preventDefault: () => void }) => {
    event.preventDefault();
    const title = draft.trim();
    if (title === "" || title === thread.title) {
      setEditing(false);
      return;
    }
    try {
      await renameThread(thread.thread_id, title);
      setEditing(false);
      setFailed(false);
      onRenamed();
    } catch {
      setFailed(true);
    }
  };

  if (!editing) {
    return (
      <button
        type="button"
        className="title-button"
        title="題を変える"
        onClick={() => {
          setDraft(thread.title);
          setEditing(true);
        }}
      >
        <span className="title-text">{thread.title}</span>
        <PencilIcon size={14} className="title-pencil" />
      </button>
    );
  }
  return (
    <form className="title-form" onSubmit={(event) => void save(event)}>
      <input
        type="text"
        autoFocus
        maxLength={60}
        aria-label="スレッドの題"
        aria-invalid={failed}
        value={draft}
        onChange={(event) => setDraft(event.target.value)}
        onKeyDown={(event) => event.key === "Escape" && setEditing(false)}
        onBlur={(event) => void save(event)}
      />
    </form>
  );
}

function PromoteThread({ id, refresh }: { id: string; refresh: () => void }) {
  const [state, setState] = useState<"idle" | "confirm" | "saving" | "error">("idle");
  async function promote() {
    setState("saving");
    try {
      await promoteThread(id);
      setState("idle");
    } catch {
      setState("error");
    } finally {
      refresh();
    }
  }
  if (state === "idle") {
    return (
      <div>
        <button type="button" className="button" onClick={() => setState("confirm")}>
          統括に変更…
        </button>
      </div>
    );
  }
  return (
    <section aria-label="統括への変更の確認">
      <p>
        このスレッドのエージェントが子スレッドを起動し、指示や停止を行えるようになります。
        会話とプロバイダはそのままです。フリーには戻せません。
      </p>
      {state === "error" && (
        <p className="problem" role="alert">変更を確認できませんでした。現在の役割を確認してください。</p>
      )}
      <div className="actions">
        <button type="button" className="button" disabled={state === "saving"} onClick={() => setState("idle")}>
          キャンセル
        </button>
        <button type="button" className="button button-primary" disabled={state === "saving"} onClick={promote}>
          {state === "saving" ? "変更中…" : "統括に変更する"}
        </button>
      </div>
    </section>
  );
}

function ThreadPane({
  thread,
  server,
  profiles,
  focusComposer,
  onOpenThread,
}: {
  thread: Thread;
  server: ServerView;
  profiles: string[];
  /** 入力欄へカーソルを置くスレッド（作ったばかりのもの）。 */
  focusComposer: boolean;
  onOpenThread: (threadId: string) => void;
}) {
  const [tab, setTab] = useState<DetailTab>("conversation");
  const policy = useRateLimit(thread, server);
  const titles = new Map(server.threads.map((t) => [t.thread_id, t.title]));
  // 設定にあるモデルと、これまでに使われたモデルを、切替の欄の候補にする。
  const options = server.health?.provider_options ?? {};
  const modelHints: Record<string, string[]> = {};
  for (const [name, option] of Object.entries(options)) modelHints[name] = [...option.models];
  for (const t of server.threads) {
    if (t.provider === null || t.model === null) continue;
    const known = (modelHints[t.provider] ??= []);
    if (!known.includes(t.model)) known.push(t.model);
  }
  const effortHints: Record<string, string[]> = {};
  for (const [name, option] of Object.entries(options)) effortHints[name] = option.efforts;
  const conflicts = server.conflicts.filter((conflict) =>
    conflict.thread_ids.includes(thread.thread_id),
  );
  const tabs: [DetailTab, string][] = [
    ["conversation", "会話"],
    ["diff", "Diff"],
    ["overview", "概要"],
  ];
  const archived = thread.status === "archived";
  const context = contextDisplay(thread.usage?.context);
  const shown = archived && tab !== "overview" ? "conversation" : tab;

  return (
    <section aria-label="スレッド" className="thread-pane">
      <header className="thread-head">
        <div className="thread-title-row">
          {archived ? (
            <strong>{thread.title}</strong>
          ) : (
            <ThreadTitle key={thread.thread_id} thread={thread} onRenamed={server.refresh} />
          )}
          <span className="chips">
            {archived && <span className="chip">過去ログ</span>}
            <span className={`chip activity-${thread.activity}`}>
              {ACTIVITY_LABEL[thread.activity]}
            </span>
            {context && !archived && (
              <span className="chip" title={context.detail}>文脈 {context.percent}</span>
            )}
            {thread.rate_limited && <span className="chip chip-warn">利用上限</span>}
            {thread.fallback_pending && <span className="chip chip-warn">自動の切替を予約中</span>}
            {policy.resume && <span className="chip chip-warn">{policy.resume}</span>}
            {conflicts.length > 0 && <span className="chip chip-warn">編集の衝突</span>}
          </span>
        </div>
        {policy.notice && (
          <div className="policy-notice" role="alert">
            {policy.notice}
            <button type="button" className="link" onClick={policy.dismiss}>閉じる</button>
          </div>
        )}
        <div role="tablist" aria-label="表示の切り替え" className="tabs">
          {tabs.filter(([id]) => !archived || id === "conversation" || id === "overview").map(([id, label]) => (
            <button
              key={id}
              type="button"
              role="tab"
              id={`tab-${id}`}
              aria-selected={shown === id}
              aria-controls={`panel-${id}`}
              className="tab"
              onClick={() => setTab(id)}
            >
              {label}
            </button>
          ))}
        </div>
      </header>
      <div
        role="tabpanel"
        id={`panel-${shown}`}
        aria-labelledby={`tab-${shown}`}
        className={`panel panel-${shown}`}
      >
        {conflicts.length > 0 && shown !== "diff" && (
          <div className="banner banner-inline" role="alert">
            ほかの作業場所でも、同じファイルが編集されています（{conflicts.length} 件）。
            <button type="button" className="link" onClick={() => setTab("diff")}>
              Diff で確かめる
            </button>
          </div>
        )}
        {shown === "conversation" ? (
          <Conversation
            policy={policy}
            key={thread.thread_id}
            thread={thread}
            approvals={server.approvals.filter((item) => item.thread_id === thread.thread_id)}
            latestSeq={server.threadSeq[thread.thread_id] ?? 0}
            live={server.streams[thread.thread_id]}
            syncEpoch={server.syncEpoch}
            providers={server.health?.providers ?? []}
            profiles={profiles}
            modelHints={modelHints}
            effortHints={effortHints}
            onOpenThread={onOpenThread}
            focusOnMount={focusComposer}
            onSettled={server.refresh}
          />
        ) : shown === "diff" ? (
          <Diff
            key={thread.thread_id}
            thread={thread}
            latestSeq={server.threadSeq[thread.thread_id] ?? 0}
            titles={titles}
          />
        ) : (
          <div className="overview">
            <RateLimitPolicy thread={thread} policy={policy} />
            <dl className="facts">
              <dt>役割</dt>
              <dd>{ROLE_LABEL[thread.role]}</dd>
              <dt>テンプレート</dt>
              <dd><ThreadTemplatePicker key={thread.thread_id} thread={thread} server={server} /></dd>
              <dt>プロバイダ</dt>
              <dd>{providerLabel(thread.provider)}</dd>
              <dt>モデル / 努力度</dt>
              <dd>{modelLine(thread.model, thread.effort)}</dd>
              <dt>状態</dt>
              <dd>{ACTIVITY_LABEL[thread.activity]}</dd>
              <dt>コンテキスト</dt>
              <dd>{context?.detail ?? "未取得"}</dd>
              <dt>作業フォルダ</dt>
              <dd className="mono">{thread.cwd}</dd>
            </dl>
            {thread.role === "free" && thread.parent_thread_id === null && thread.status !== "archived" && (
              <PromoteThread key={thread.thread_id} id={thread.thread_id} refresh={server.refresh} />
            )}
            <div className="usage" aria-label="トークンの使用量">
              <UsageLine title="このスレッドの累計" totals={thread.usage?.thread ?? null} />
            </div>
          </div>
        )}
      </div>
    </section>
  );
}

export function App() {
  const [theme, toggleTheme] = useTheme();
  const { nav, go, back, forward, canBack, canForward, onDeleted } = useNav();
  const server = useServer(onDeleted);
  const typing = useKeyboardOpen();
  const { view, mobile } = nav;
  const selected = nav.thread;
  const [picking, setPicking] = useState(false);
  const [created, setCreated] = useState<string | null>(null);
  const [rightOpen, setRightOpen] = useState(() => stored(RIGHT_KEY) !== "closed");
  const listed = server.threads.find((t) => t.thread_id === selected) ?? null;
  const [result, setResult] = useState<PrefetchResult | null>(null);
  useEffect(() => {
    setResult(null);
    if (selected === null || listed) return;
    let active = true;
    void prefetchThreadEvents(selected).then(
      ({ thread }) => {
        if (active) setResult({ id: selected, thread });
      },
      () => {
        if (active) setResult({ id: selected, thread: null });
      },
    );
    return () => { active = false; };
  }, [selected, listed]);
  const { thread, loading } = paneState(
    selected, listed, result, server.threadsLoaded, server.archivesLoaded,
  );
  const project = thread
    ? (server.projects.find((p) => p.project_id === thread.project_id) ?? null)
    : null;
  const profileNames = server.health?.profiles ?? [];

  const selectThread = (threadId: string) => {
    // 入力欄へカーソルを置くのは、作った直後の 1 回だけ。
    setCreated((current) => (current === threadId ? current : null));
    go({ view: "thread", thread: threadId, mobile: "main" });
  };
  // ほかの画面へ移っても、選んでいたスレッドは覚えておく。
  const openView = (next: View) => go({ ...nav, view: next, mobile: "main" });
  const [notify] = useState(() => createBrowserNotify());
  const openApprovals = useEffectEvent(() => openView("approvals"));
  useEffect(() => {
    notify.update(
      server.approvals, server.threads, server.threadsLoaded,
      document.visibilityState === "hidden" || !document.hasFocus(),
      openApprovals,
    );
  }, [notify, server.approvals, server.threads, server.threadsLoaded]);
  useEffect(() => notify.closeAll, [notify]);

  const onCreated = (next: Thread) => {
    setPicking(false);
    setCreated(next.thread_id);
    server.refresh();
    selectThread(next.thread_id);
  };
  const toggleRight = () => {
    store(RIGHT_KEY, rightOpen ? "closed" : "open");
    setRightOpen(!rightOpen);
  };

  const crumbs =
    view === "thread"
      ? thread
        ? [project?.name ?? "ワークスペース", thread.title]
        : []
      : [
          {
            notifications: "通知",
            approvals: "承認待ち",
          }[view],
        ];

  return (
    <div
      className="shell"
      data-mobile={mobile}
      data-right={rightOpen ? "open" : "closed"}
      data-keyboard={typing ? "open" : "closed"}
    >
      <header className="hdr">
        <div className="brand">
          <BrandMark className="brand-mark" />
          <h1>Agent Commander Zeus</h1>
        </div>
        <button
          type="button"
          className="icon-button back-button"
          disabled={!canBack}
          aria-label="前の画面へ戻る"
          title="前の画面へ戻る"
          onClick={back}
        >
          <ArrowLeftIcon size={18} />
        </button>
        <button
          type="button"
          className="icon-button forward-button"
          disabled={!canForward}
          aria-label="次の画面へ進む"
          title="次の画面へ進む"
          onClick={forward}
        >
          <ArrowRightIcon size={18} />
        </button>
        <div className="crumbs" aria-label="いまの場所">
          {crumbs.map((crumb, index) => (
            <span key={index} className="crumb">
              {crumb}
            </span>
          ))}
        </div>
        <div className="hdr-right">
          <QuotaRings
            quota={server.quota}
            refreshing={server.quotaRefreshing}
            onRefresh={server.refreshQuota}
          />
          <LinkBadge api={server.api} socket={server.socket} />
          <button
            type="button"
            className="icon-button"
            aria-label={theme === "dark" ? "ライトの配色にする" : "ダークの配色にする"}
            title={theme === "dark" ? "ライトの配色にする" : "ダークの配色にする"}
            onClick={toggleTheme}
          >
            {theme === "dark" ? <SunIcon size={18} /> : <MoonIcon size={18} />}
          </button>
          <button
            type="button"
            className="icon-button right-toggle"
            aria-pressed={rightOpen}
            aria-label="右のペインを開く・閉じる"
            title="右のペインを開く・閉じる"
            onClick={toggleRight}
          >
            <PanelIcon size={18} />
          </button>
        </div>
      </header>

      <div className="body">
        <div className="col col-side">
          <Sidebar
            server={server}
            view={view}
            selected={selected}
            onDeleted={onDeleted}
            onSelectThread={selectThread}
            onView={openView}
            onPickFolder={() => setPicking(true)}
            onCreated={onCreated}
          />
        </div>

        <main className="col col-main">
          {view === "notifications" ? (
            <Notifications server={server} onSelectThread={selectThread} />
          ) : view === "approvals" ? (
            <ApprovalsView
              notify={notify}
              approvals={server.approvals}
              threads={server.threads}
              onSettled={server.refresh}
              onOpenThread={selectThread}
              modeSwitch={
                <ApprovalModeSwitch
                  mode={server.approvalMode}
                  onChanged={server.refreshApprovalMode}
                />
              }
            />
          ) : thread ? (
            <ThreadPane
              key={thread.thread_id}
              thread={thread}
              server={server}
              profiles={profileNames}
              focusComposer={created === thread.thread_id}
              onOpenThread={selectThread}
            />
          ) : loading ? (
            <p role="status">読み込み中です。</p>
          ) : (
            <div className="welcome">
              <BrandMark size={40} className="brand-mark" />
              <p>左の一覧からスレッドを選ぶか、新しいスレッドを始めてください。</p>
              <button type="button" className="button button-primary" onClick={() => setPicking(true)}>
                新規スレッド
              </button>
            </div>
          )}
        </main>

        <div className="col col-right">
          <RightPane
            server={server}
            thread={view === "thread" ? thread : null}
            onSelectThread={selectThread}
          />
        </div>
      </div>

      <nav className="bottom-nav" aria-label="画面の切り替え">
        {(
          [
            ["sessions", "セッション"],
            ["main", "会話"],
            ["side", "設定"],
          ] as [MobilePane, string][]
        ).map(([id, label]) => (
          <button
            key={id}
            type="button"
            className="bottom-tab"
            aria-current={mobile === id ? "page" : undefined}
            onClick={() => go({ ...nav, mobile: id })}
          >
            {label}
            {id === "sessions" && server.approvals.length > 0 && (
              <span className="count count-warn">{server.approvals.length}</span>
            )}
          </button>
        ))}
      </nav>

      {picking && (
        <FolderPicker
          templates={server.templates}
          templateSets={server.templateSets}
          providers={server.health?.providers ?? []}
          defaultProvider={server.health?.default_provider ?? null}
          onCreated={onCreated}
          onClose={() => setPicking(false)}
        />
      )}
    </div>
  );
}
