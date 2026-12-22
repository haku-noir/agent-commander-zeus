import { eventCache, prefetchThreadEvents } from "./eventCache";
import { mergeStream, type Stream } from "./stream";
import {
  type ClipboardEvent,
  type DragEvent,
  type FormEvent,
  type KeyboardEvent,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";

import {
  ATTACHMENT_ACCEPT,
  AttachmentError,
  type ApprovalItem,
  type AttachmentMeta,
  type Thread,
  type ThreadEvent,
  type UsageTotals,
  ApiError,
  fetchEvents,
  forkThread,
  postMessage,
  rewindThread,
  stopThread,
  switchProvider,
  uploadAttachment,
} from "./api";
import { Reservation, type RateLimit } from "./RateLimitPolicy";
import { drafts } from "./drafts";
import { ApprovalCard } from "./Approval";
import {
  AttachmentList,
  type PendingAttachment,
  PendingAttachments,
  addAttachments,
  attachmentsOf,
  filesOf,
} from "./Attachments";
import {
  ArrowUpIcon,
  BranchIcon,
  BrandMark,
  ChatIcon,
  CloseIcon,
  PaperclipIcon,
  ProviderIcon,
  StopIcon,
  UndoIcon,
  UserIcon,
} from "./icons";
import { MarkdownBody, ModeToggle } from "./MarkdownView";
import {
  ROLE_LABEL,
  formatClock,
  formatCost,
  formatTime,
  formatTokens,
  modelLine,
  providerLabel,
  providerProduct,
} from "./labels";
import { speakerOf, type SpeakerKind } from "./speaker";
import { groupTools, retained, scrollTarget } from "./timeline";

const text = (value: unknown) => (typeof value === "string" ? value : "");

/** 努力度の候補。サーバーが候補を返さなかったときに使う。 */
const EFFORT_HINTS = ["low", "medium", "high", "xhigh", "max"];
/** モデルの欄で「ほかのモデルを入力」を選んだことを表す値。 */
const CUSTOM_MODEL = "\u0000custom";

interface Line {
  /** 話者の札。無ければ、記録の一行として小さく出す。 */
  tag: string | null;
  kind?: SpeakerKind | "assistant";
  /** 話者の札の横に出す、補足の札。 */
  badge?: string;
  /** 発言したプロバイダ。プロバイダを切り替えた後も、発言ごとに印を出す。 */
  provider?: string;
  body: string;
  /** 本文を Markdown として出すか。 */
  markdown?: boolean;
  attachments?: AttachmentMeta[];
  detail?: string;
  /** ツールの実行か、その結果か。続けて並んだものは、1 つにまとめて出す。 */
  tool?: boolean;
  toolDetail?: unknown;
  /** 失敗したツールの結果か。 */
  failed?: boolean;
  /** ここまで巻き戻せる発言か（人が入力した発言）。 */
  rewindable?: boolean;
  /** ここから分岐できる発言か（プロバイダの発言）。 */
  forkable?: boolean;
}

/** 記録の 1 件を、会話の 1 行にする。会話に出さない種類は `null`。 */
function toLine(event: ThreadEvent): Line | null {
  const payload = event.payload_json;
  switch (event.kind) {
    case "user_message":
      return {
        ...speakerOf(payload.speaker),
        body: text(payload.text),
        markdown: true,
        attachments: attachmentsOf(payload.attachments),
      };
    case "assistant_message":
      return {
        tag: providerLabel(text(payload.speaker) || "agent"),
        kind: "assistant",
        provider: text(payload.speaker) || undefined,
        body: text(payload.text),
        markdown: true,
        forkable: true,
      };
    case "question_answered":
      return {
        tag: "あなた",
        kind: "user",
        body: `問い「${text(payload.title)}」に回答しました。`,
        detail: JSON.stringify(payload.resolution, null, 2),
      };
    case "tool_call":
      return {
        tag: null,
        body: `ツールの実行: ${text(payload.name)}`,
        toolDetail: payload.input,
        tool: true,
      };
    case "tool_result":
      return {
        tag: null,
        body: payload.is_error === true ? "ツールの結果（失敗）" : "ツールの結果",
        toolDetail: payload.output,
        tool: true,
        failed: payload.is_error === true,
      };
    case "rate_limit_reached":
      return { tag: null, body: `${providerLabel(text(payload.provider))} が利用上限に達しました。` };
    case "thread_promoted":
      return { tag: null, body: "このスレッドの役割をフリーから統括に変更しました。" };
    case "thread_spawned":
      return { tag: null, body: "統括がこのスレッドを起動しました。" };
    case "thread_stopped":
      return { tag: null, body: "スレッドを止めました。" };
    case "provider_selected":
      // 最初の選択と、プロバイダをまたぐ切替（引継ぎの行が出る）は、ここには出さない。
      return payload.reason === "reconfigure"
        ? {
            tag: null,
            body: `モデルと努力度を変えました（${modelLine(
              text(payload.model) || null,
              text(payload.effort) || null,
            )}）。次の入力から使います。`,
          }
        : null;
    case "handoff_injected":
      // 同じプロバイダの新しいセッションへ渡したとき（巻き戻し、分岐、再開の失敗）。
      if (payload.from_provider === payload.to_provider) {
        return {
          tag: null,
          body: `${providerLabel(text(payload.to_provider))} の新しいセッションに、ここまでの状況を渡しました${
            payload.fallback === true ? "（前のセッションを再開できなかったため）" : ""
          }。`,
          detail: text(payload.packet),
        };
      }
      return {
        tag: null,
        body: `${providerLabel(text(payload.from_provider))} から ${providerLabel(text(payload.to_provider))} へ引き継ぎました（${
          payload.mode === "delta" ? "離れていた間の差分" : "状況の全体"
        }${payload.fallback === true ? "、再開できなかったためやり直し" : ""}）。`,
        detail: text(payload.packet),
      };
    case "conversation_rewound":
      return {
        tag: null,
        body: `ここまで会話を巻き戻しました（発言 ${
          typeof payload.discarded_turns === "number" ? payload.discarded_turns : "?"
        } 件を取り消し）。ファイルの変更は戻していません。`,
      };
    case "history_restored":
      return { tag: null, body: `${providerLabel(text(payload.provider))} の履歴を指定位置まで複製して続けました。` };
    case "thread_forked":
      return {
        tag: null,
        body: `「${text(payload.from_title)}」から分岐しました。最初の入力時に、履歴の複製か引き継ぎで続けます。`,
      };
    case "auto_fallback_scheduled":
      return {
        tag: null,
        body: `まもなく ${providerLabel(text(payload.provider))} へ自動で切り替えます。`,
      };
    case "system_notice":
      return {
        tag: null,
        body: `${payload.level === "warning" ? "注意: " : ""}${text(payload.text)}`,
      };
    default:
      // 承認の登録と確定は、項目そのものを出すので、ここには出さない。
      return null;
  }
}

// Conversation はスレッドごとにマウントされる。再接続時も既読位置から再取得する。
function useEvents(threadId: string, latestSeq: number, syncEpoch: number, live?: Stream) {
  const [page, setPage] = useState(() => eventCache.get(threadId));
  const [snapshot, setSnapshot] = useState<{ epoch: number; stream?: Stream }>();
  const [syncFailed, setSyncFailed] = useState(false);
  const [retry, setRetry] = useState(0);
  const [loadingOlder, setLoadingOlder] = useState(false);
  const [olderFailed, setOlderFailed] = useState(false);
  const timeline = useRef<HTMLDivElement>(null);
  const prepend = useRef<{ height: number; top: number } | null>(null);

  useEffect(() => {
    let active = true;
    async function sync() {
      let current = eventCache.get(threadId);
      if (!current) {
        const tail = await prefetchThreadEvents(threadId);
        if (!active) return;
        current = eventCache.get(threadId);
        setPage(current);
        setSnapshot({ epoch: syncEpoch, stream: tail.stream });
        // 先読み中に届いた通知も拾う。
        if (latestSeq <= (current?.lastSeq ?? 0)) return;
      }
      const more = await fetchEvents(threadId, { after: current?.lastSeq ?? 0 });
      if (!active) return;
      setPage(eventCache.merge(threadId, more.events));
      setSnapshot({ epoch: syncEpoch, stream: more.stream });
    }
    setSyncFailed(false);
    void sync().catch(() => {
      if (active) setSyncFailed(true);
    });
    return () => { active = false; };
  }, [threadId, latestSeq, syncEpoch, retry]);

  async function loadOlder() {
    if (loadingOlder || page?.firstSeq === undefined) return;
    setLoadingOlder(true);
    setOlderFailed(false);
    try {
      const older = await fetchEvents(threadId, { before: page.firstSeq });
      const view = timeline.current;
      if (!view) return;
      prepend.current = { height: view.scrollHeight, top: view.scrollTop };
      setPage(eventCache.merge(threadId, older.events, older.hasMoreBefore));
    } catch {
      setOlderFailed(true);
    } finally {
      setLoadingOlder(false);
    }
  }

  const base = snapshot?.epoch === syncEpoch ? snapshot.stream : undefined;
  const merged = live ? mergeStream(base, live) : base;
  return {
    page, timeline, prepend, loadingOlder, olderFailed, loadOlder, syncFailed,
    retrySync: () => setRetry((count) => count + 1),
    streaming: merged?.offset === 0 ? merged.text : "",
  };
}

/** 話者の印。プロバイダの発言には、そのプロバイダの印を出す。 */
function Avatar({ line }: { line: Line }) {
  const icon =
    line.kind === "assistant" ? (
      <ProviderIcon provider={line.provider ?? null} size={20} />
    ) : line.kind === "auto" ? (
      <BrandMark size={18} />
    ) : line.kind === "user" ? (
      <UserIcon size={18} />
    ) : (
      <ChatIcon size={18} />
    );
  return (
    <span className={`avatar avatar-${line.kind ?? "user"}`} aria-hidden="true">
      {icon}
    </span>
  );
}

/** 会話の記録の 1 行（ツールの実行、切替の知らせなど）。 */
function Notice({ line }: { line: Line }) {
  const [open, setOpen] = useState(false);
  const detail = useMemo(() => open && line.tool
    ? JSON.stringify(line.toolDetail, null, 2) : line.detail, [open, line.tool, line.toolDetail, line.detail]);
  return (
    <div className="notice">
      {line.detail || line.toolDetail !== undefined ? (
        <details onToggle={(event) => setOpen(event.currentTarget.open)}>
          <summary>{line.body}</summary>
          {open && <pre className="command">{detail}</pre>}
        </details>
      ) : (
        line.body
      )}
    </div>
  );
}

/** 続けて並んだツールの実行と結果。1 つにまとめて、開閉できるようにする。 */
function ToolGroup({ lines }: { lines: { event: ThreadEvent; line: Line }[] }) {
  const failed = lines.filter(({ line }) => line.failed).length;
  return (
    <div className="notice tool-group">
      <details>
        <summary>
          複数のツールの実行と結果（{lines.length} 件{failed > 0 ? `、失敗 ${failed} 件` : ""}）
        </summary>
        <div className="tool-group-body">
          {lines.map(({ event, line }) => (
            <Notice key={event.seq} line={line} />
          ))}
        </div>
      </details>
    </div>
  );
}

/** 話者の印と名前の付いた発言 1 件。本文は、プレビューと原文を切り替えられる。 */
function Message({
  event,
  line,
  role,
  anchor,
  onRewind,
  onFork,
}: {
  event: ThreadEvent;
  line: Line;
  /** このスレッドの役割。プロバイダの発言に、札として出す。 */
  role: string;
  /** 新しく届いたときに、先頭から読めるように画面を合わせる発言か。 */
  anchor: boolean;
  /** この発言の手前まで巻き戻す。できないスレッドでは `null`。失敗したら、理由を返す。 */
  onRewind: ((event: ThreadEvent, line: Line) => Promise<string | null>) | null;
  /** この発言までを写して分岐する。失敗したら、理由を返す。 */
  onFork: (event: ThreadEvent) => Promise<string | null>;
}) {
  const [raw, setRaw] = useState(false);
  const [confirming, setConfirming] = useState(false);
  const [working, setWorking] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const badge = line.badge ?? (line.kind === "assistant" ? ROLE_LABEL[role] : undefined);
  const act = async (action: () => Promise<string | null>) => {
    setWorking(true);
    setProblem(null);
    const failure = await action();
    setWorking(false);
    setProblem(failure);
    if (failure === null) setConfirming(false);
  };
  return (
    <div
      className={`message message-${line.kind ?? "user"}`}
      data-anchor={anchor ? "true" : undefined}
    >
      <Avatar line={line} />
      <div className="message-main">
        <div className="message-head">
          <span className="speaker">{line.tag}</span>
          {badge && <span className={`role-badge role-${line.kind}`}>{badge}</span>}
          <time title={formatTime(event.created_at)}>{formatClock(event.created_at)}</time>
          <span className="message-tools">
            {line.rewindable && onRewind && (
              <button
                type="button"
                className="icon-button tool-button"
                aria-expanded={confirming}
                aria-label="この発言の手前まで、会話を巻き戻す"
                title="この発言の手前まで、会話を巻き戻す"
                disabled={working}
                onClick={() => setConfirming(!confirming)}
              >
                <UndoIcon size={15} />
              </button>
            )}
            {line.forkable && (
              <button
                type="button"
                className="icon-button tool-button"
                aria-label="この発言までを写して、新しいスレッドに分岐する"
                title="この発言までを写して、新しいスレッドに分岐する"
                disabled={working}
                onClick={() => void act(() => onFork(event))}
              >
                <BranchIcon size={15} />
              </button>
            )}
            {line.markdown && line.body !== "" && (
              <ModeToggle raw={raw} onChange={setRaw} label="発言の表示の形" />
            )}
          </span>
        </div>
        {confirming && onRewind && (
          <div className="rewind-confirm" role="group" aria-label="巻き戻しの確認">
            <p>
              この発言と、これより後の会話を取り消します。この発言の本文は、入力欄に戻します。
              作業フォルダのファイルの変更は戻りません。
            </p>
            <div className="actions">
              <button
                type="button"
                className="button button-primary"
                disabled={working}
                onClick={() => void act(() => onRewind(event, line))}
              >
                巻き戻す
              </button>
              <button type="button" className="button" onClick={() => setConfirming(false)}>
                やめる
              </button>
            </div>
          </div>
        )}
        {problem && (
          <p className="problem" role="alert">
            {problem}
          </p>
        )}
        {line.body !== "" &&
          (line.markdown ? (
            <MarkdownBody source={line.body} raw={raw} />
          ) : (
            <div className="message-body">{line.body}</div>
          ))}
        <AttachmentList attachments={line.attachments ?? []} />
        {line.detail && (
          <details>
            <summary>回答の内容</summary>
            <pre className="command">{line.detail}</pre>
          </details>
        )}
      </div>
    </div>
  );
}

export function UsageLine({ title, totals }: { title: string; totals: UsageTotals | null }) {
  const cell = (label: string, value: string) => (
    <span className={`usage-cell${value === "記録なし" ? " is-unknown" : ""}`}>
      {label} <b>{value}</b>
    </span>
  );
  return (
    <div className="usage-line">
      <span className="usage-title">{title}</span>
      {cell("入力", formatTokens(totals?.input_tokens ?? null))}
      {cell("出力", formatTokens(totals?.output_tokens ?? null))}
      {cell("キャッシュ読み", formatTokens(totals?.cache_read_tokens ?? null))}
      {cell("キャッシュ書き", formatTokens(totals?.cache_write_tokens ?? null))}
      {cell("換算額", formatCost(totals?.cost_usd ?? null))}
    </div>
  );
}

/** プロバイダ・モデル・努力度、または役割プロファイルを選んで切り替える欄。 */
function SwitchForm({
  thread,
  providers,
  profiles,
  modelHints,
  effortHints,
  busy,
  onSwitch,
}: {
  thread: Thread;
  providers: string[];
  /** 役割プロファイルの名前。選ぶと、その役割のプロバイダ・モデル・努力度を使う。 */
  profiles: string[];
  /** プロバイダごとの、選べるモデルの名前。 */
  modelHints: Record<string, string[]>;
  /** プロバイダごとの、選べる努力度。 */
  effortHints: Record<string, string[]>;
  busy: boolean;
  onSwitch: (
    provider: string | null,
    options: { model?: string; effort?: string; profile?: string },
  ) => void;
}) {
  const [provider, setProvider] = useState(thread.provider ?? providers[0] ?? "");
  const [profile, setProfile] = useState("");
  const [model, setModel] = useState("");
  const [customModel, setCustomModel] = useState("");
  const [effort, setEffort] = useState("");
  const same = profile === "" && provider === thread.provider;
  const byProfile = profile !== "";
  const chosenModel = model === CUSTOM_MODEL ? customModel.trim() : model;
  const changed = !same || chosenModel !== "" || effort !== "";
  // いまの指定は「変えない」が表すので、候補からは外す。
  const models = (modelHints[provider] ?? []).filter((name) => !same || name !== thread.model);
  const efforts = (effortHints[provider] ?? EFFORT_HINTS).filter(
    (name) => !same || name !== thread.effort,
  );
  const keep = (current: string | null) =>
    byProfile
      ? "役割の指定を使う"
      : same
        ? `変えない（${current ?? "既定"}）`
        : "前回の指定（無ければ既定）";

  const pickProvider = (next: string) => {
    setProvider(next);
    // 候補はプロバイダごとに違うので、選び直してもらう。
    setModel("");
    setEffort("");
  };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!changed || (profile === "" && provider === "")) return;
    // 役割を選んだときは、プロバイダ・モデル・努力度を、その役割の表から決める。
    onSwitch(
      byProfile ? null : provider,
      byProfile
        ? { profile }
        : {
            ...(chosenModel ? { model: chosenModel } : {}),
            ...(effort ? { effort } : {}),
          },
    );
  };

  return (
    <form className="switch-form" onSubmit={submit}>
      {profiles.length > 0 && (
        <label className="field">
          <span className="field-label">役割プロファイル</span>
          <select value={profile} onChange={(event) => setProfile(event.target.value)}>
            <option value="">使わない</option>
            {profiles.map((name) => (
              <option key={name} value={name}>
                {name}
              </option>
            ))}
          </select>
        </label>
      )}
      <label className="field">
        <span className="field-label">プロバイダ</span>
        <select
          value={provider}
          disabled={byProfile}
          onChange={(event) => pickProvider(event.target.value)}
        >
          {providers.map((name) => (
            <option key={name} value={name}>
              {providerProduct(name)}
              {name === thread.provider ? "（いま）" : ""}
            </option>
          ))}
        </select>
      </label>
      <label className="field">
        <span className="field-label">モデル</span>
        <select
          value={byProfile ? "" : model}
          disabled={byProfile}
          onChange={(event) => setModel(event.target.value)}
        >
          <option value="">{keep(thread.model)}</option>
          {models.map((name) => (
            <option key={name} value={name}>
              {name}
            </option>
          ))}
          <option value={CUSTOM_MODEL}>ほかのモデルを入力…</option>
        </select>
      </label>
      <label className="field">
        <span className="field-label">努力度</span>
        <select
          value={byProfile ? "" : effort}
          disabled={byProfile}
          onChange={(event) => setEffort(event.target.value)}
        >
          <option value="">{keep(thread.effort)}</option>
          {efforts.map((name) => (
            <option key={name} value={name}>
              {name}
            </option>
          ))}
        </select>
      </label>
      {!byProfile && model === CUSTOM_MODEL && (
        <label className="field switch-custom">
          <span className="field-label">モデルの名前</span>
          <input
            type="text"
            autoFocus
            spellCheck={false}
            autoCapitalize="off"
            value={customModel}
            onChange={(event) => setCustomModel(event.target.value)}
          />
        </label>
      )}
      <button
        type="submit"
        className="button button-primary switch-submit"
        disabled={busy || !changed || (profile === "" && provider === "")}
      >
        {same ? "設定を変える" : "引き継いで切り替える"}
      </button>
    </form>
  );
}

export function Conversation({
  thread,
  policy,
  approvals,
  latestSeq,
  live,
  syncEpoch,
  providers,
  profiles,
  modelHints,
  effortHints,
  focusOnMount,
  onSettled,
  onOpenThread,
}: {
  thread: Thread;
  policy: RateLimit;
  /** このスレッドの、回答待ちの項目。 */
  approvals: ApprovalItem[];
  /** このスレッドに追記された、最新のイベントの番号。 */
  latestSeq: number;
  /** プロバイダが書いている途中の文章。 */
  live?: Stream;
  syncEpoch: number;
  /** 有効になっているプロバイダ。 */
  providers: string[];
  /** 役割プロファイルの名前。 */
  profiles: string[];
  /** プロバイダごとの、選べるモデルの名前。 */
  modelHints: Record<string, string[]>;
  /** プロバイダごとの、選べる努力度。 */
  effortHints: Record<string, string[]>;
  /** 分岐して作ったスレッドを開く。 */
  onOpenThread: (threadId: string) => void;
  /** 開いたときに、入力欄へカーソルを置くか（作ったばかりのスレッド）。 */
  focusOnMount: boolean;
  onSettled: () => void;
}) {
  const {
    page, timeline, prepend, loadingOlder, olderFailed, loadOlder, streaming, syncFailed, retrySync,
  } = useEvents(thread.thread_id, latestSeq, syncEpoch, live);
  const draft = useSyncExternalStore(
    drafts.subscribe,
    () => thread.status === "archived" ? "" : drafts.read(thread.thread_id),
  );
  const [pending, setPending] = useState<PendingAttachment[]>([]);
  const [attachmentProblem, setAttachmentProblem] = useState<string | null>(null);
  const [dragging, setDragging] = useState(false);
  const [sending, setSending] = useState(false);
  const [failed, setFailed] = useState(false);
  // 新しい発言に合わせて画面を送るか。読み返している間は、送らない。
  const following = useRef(true);
  const placed = useRef(0);
  const picker = useRef<HTMLInputElement>(null);
  const input = useRef<HTMLTextAreaElement>(null);
  const [switching, setSwitching] = useState(false);
  const [switchFailed, setSwitchFailed] = useState(false);
  const [configuring, setConfiguring] = useState(false);
  const [stopping, setStopping] = useState(false);
  // 「待機」を選んだ上限の知らせは、状況が変わるまで畳んでおく。
  const [waiting, setWaiting] = useState(false);
  const others = providers.filter((name) => name !== thread.provider);
  const busy = thread.activity === "running" || thread.activity === "waiting_approval";

  useEffect(() => {
    if (!thread.rate_limited) setWaiting(false);
  }, [thread.rate_limited, thread.provider]);

  useEffect(() => {
    if (focusOnMount) input.current?.focus();
  }, [focusOnMount]);

  // 入力欄の高さを、書いた行数に合わせる。
  useEffect(() => {
    const area = input.current;
    if (!area) return;
    // 上限は、スタイルの側で決める（画面の高さに合わせる）。
    area.style.height = "auto";
    area.style.height = `${area.scrollHeight}px`;
  }, [draft]);

  // 切替の欄は、Esc で閉じる。
  useEffect(() => {
    if (!configuring) return;
    const onKey = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape") setConfiguring(false);
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [configuring]);

  const switchTo = async (
    provider: string | null,
    options: { model?: string; effort?: string; profile?: string } = {},
  ) => {
    setSwitching(true);
    setSwitchFailed(false);
    try {
      await switchProvider(thread.thread_id, provider, options);
      setConfiguring(false);
      onSettled();
    } catch {
      setSwitchFailed(true);
    } finally {
      setSwitching(false);
    }
  };
  const stop = async () => {
    setStopping(true);
    try {
      await stopThread(thread.thread_id);
      onSettled();
    } catch {
      setFailed(true);
    } finally {
      setStopping(false);
    }
  };

  const rewind = async (event: ThreadEvent, line: Line): Promise<string | null> => {
    try {
      await rewindThread(thread.thread_id, event.seq - 1);
    } catch (error) {
      return error instanceof ApiError && error.code === "thread_busy"
        ? "処理中は巻き戻せません。止めてから、もう一度試してください。"
        : "巻き戻せませんでした。";
    }
    // 取り消した発言を、書き直せるように入力欄へ戻す。書きかけがあれば、そのままにする。
    drafts.rewind(thread.thread_id, line.body);
    following.current = true;
    input.current?.focus();
    onSettled();
    return null;
  };
  const fork = async (event: ThreadEvent): Promise<string | null> => {
    try {
      const next = await forkThread(thread.thread_id, event.seq);
      onSettled();
      onOpenThread(next.thread_id);
      return null;
    } catch {
      return "分岐できませんでした。";
    }
  };

  const attach = (files: File[]) => {
    if (sending) return;
    if (files.length === 0) return;
    const result = addAttachments(pending, files);
    setPending(result.pending);
    setAttachmentProblem(result.problem);
  };
  const onPaste = (event: ClipboardEvent<HTMLTextAreaElement>) => {
    const files = filesOf(event.clipboardData);
    if (files.length === 0) return;
    // ファイルを貼ったときは、ファイルの名前が本文に入らないようにする。
    event.preventDefault();
    attach(files);
  };
  const onDrop = (event: DragEvent<HTMLDivElement>) => {
    event.preventDefault();
    setDragging(false);
    attach(filesOf(event.dataTransfer));
  };
  const onDragOver = (event: DragEvent<HTMLDivElement>) => {
    if (!event.dataTransfer.types.includes("Files")) return;
    event.preventDefault();
    setDragging(true);
  };

  const [deliveryNote, setDeliveryNote] = useState("");
  useEffect(() => {
    if (!deliveryNote) return;
    const timer = window.setTimeout(() => setDeliveryNote(""), 6000);
    return () => window.clearTimeout(timer);
  }, [deliveryNote]);
  const send = async (now = false) => {
    const body = draft.trim();
    if ((body === "" && pending.length === 0) || sending) return;
    setSending(true);
    setFailed(false);
    try {
      // ファイルを先に保存して、その ID をメッセージに添える。
      const ids: string[] = [];
      for (const item of pending) {
        ids.push((await uploadAttachment(thread.thread_id, item.file)).id);
      }
      const result = await postMessage(thread.thread_id, body, ids, busy ? (now ? "now" : "queue") : undefined);
      following.current = true;
      drafts.sent(thread.thread_id, draft);
      setDeliveryNote(result.delivery === "unknown" ? "受信を確認できません。自動再送はしていません。"
        : result.delivery === "steered" ? "実行中のセッションに送りました"
        : result.delivery === "staged" ? "プロバイダのキューに追加しました"
        : result.delivery === "queued" ? (now ? "即時送信できないため、次に処理します" : "処理待ちに追加しました") : "");
      setPending([]);
      setAttachmentProblem(null);
    } catch (error) {
      if (error instanceof AttachmentError) setAttachmentProblem(error.message);
      else setFailed(true);
    } finally {
      setSending(false);
    }
  };
  const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
      event.preventDefault();
      void send(event.shiftKey);
    }
  };

  // 巻き戻しで取り消した記録は出さない。続けて並んだツールの記録は、1 つにまとめる。
  const { lines, groups, lastSpoken } = useMemo(() => {
    const lines = retained(page?.events ?? [])
      .map((event) => ({ event, line: toLine(event) }))
      .filter((entry): entry is { event: ThreadEvent; line: Line } => entry.line !== null);
    const groups = groupTools(lines, ({ line }) => line.tool === true);
    const lastSpoken = lines.filter(({ line }) => line.tag !== null).at(-1);
    return { lines, groups, lastSpoken };
  }, [page?.events]);
  const anchorSeq =
    streaming === "" && lastSpoken?.line.kind === "assistant" ? lastSpoken.event.seq : null;

  // 新しい発言が届いたら、画面を送る。長い返事は、先頭で止める。
  useLayoutEffect(() => {
    const view = timeline.current;
    if (!view) return;
    if (prepend.current) {
      const { top, height } = prepend.current;
      prepend.current = null;
      view.scrollTop = top + view.scrollHeight - height;
      placed.current = view.scrollTop;
      following.current = false;
      return;
    }
    if (!following.current) return;
    const anchor = view.querySelector<HTMLElement>('[data-anchor="true"]');
    const top = scrollTarget({
      scrollHeight: view.scrollHeight,
      clientHeight: view.clientHeight,
      anchorTop: anchor ? anchor.offsetTop - 8 : null,
    });
    placed.current = top;
    view.scrollTop = top;
  }, [page, approvals.length, streaming, anchorSeq]);
  // 自分で読み返し始めたら、追いかけるのをやめる。一番下まで戻ったら、また追いかける。
  const onScroll = () => {
    const view = timeline.current;
    if (!view || Math.abs(view.scrollTop - placed.current) < 4) return;
    following.current = view.scrollHeight - view.clientHeight - view.scrollTop < 48;
    placed.current = view.scrollTop;
  };

  return (
    <div className="conversation">
      {(policy.resume || thread.fallback_pending || (thread.rate_limited && !waiting)) && (
        <div className="banner" role="alert">
          {thread.rate_limited && (
            <div>
              {providerLabel(thread.provider)} が利用上限に達しました。
              {!policy.resume && !thread.fallback_pending && others.length > 0 &&
                "別のプロバイダへ、いまの状況を引き継いで続けられます。"}
            </div>
          )}
          <Reservation thread={thread} policy={policy} switching={switching} />
          {thread.rate_limited && thread.status !== "archived" && <div className="actions">
            {others.map((name) => (
              <button
                key={name}
                type="button"
                className="button button-primary"
                disabled={switching || policy.busy}
                onClick={() => void switchTo(name)}
              >
                {providerProduct(name)} で続行
              </button>
            ))}
            {!policy.resume && !thread.fallback_pending && (
              <button type="button" className="button" disabled={policy.busy} onClick={() => setWaiting(true)}>
                待機
              </button>
            )}
          </div>}
        </div>
      )}
      <div className="timeline" style={{ overflowAnchor: "none" }} aria-live="polite" ref={timeline} onScroll={onScroll}>
        {page?.hasMoreBefore && (
          <button type="button" className="button" disabled={loadingOlder} onClick={loadOlder}>
            {loadingOlder ? "読み込み中です。" : "古い履歴を読み込む"}
          </button>
        )}
        {olderFailed && <p role="alert">古い履歴を読み込めませんでした。</p>}
        {syncFailed && (
          <button type="button" className="button" onClick={retrySync}>
            会話を取得できませんでした。再試行
          </button>
        )}
        {!page && !syncFailed && <p className="empty">読み込み中です。</p>}
        {page && !page.hasMoreBefore && lines.length === 0 && approvals.length === 0 && streaming === "" && (
          <p className="empty timeline-empty">
            まだ会話はありません。下の欄から最初の指示を送ると、その内容がスレッドの題になります。
          </p>
        )}
        {groups.map((group) => {
          if (group.type === "tools") {
            return <ToolGroup key={group.items[0].event.seq} lines={group.items} />;
          }
          const { event, line } = group.item;
          return line.tag === null ? (
            <Notice key={event.seq} line={line} />
          ) : (
            <Message
              key={event.seq}
              event={event}
              line={line}
              role={thread.role}
              anchor={event.seq === anchorSeq}
              onRewind={thread.status === "archived" || busy ? null : rewind}
              onFork={fork}
            />
          );
        })}
        {streaming !== "" && (
          <div className="message message-assistant message-streaming" data-anchor="true">
            <span className="avatar avatar-assistant" aria-hidden="true">
              <ProviderIcon provider={thread.provider} size={20} />
            </span>
            <div className="message-main">
              <div className="message-head">
                <span className="speaker">{providerLabel(thread.provider)}</span>
                <span className="role-badge">書いています…</span>
              </div>
              <div className="message-body">{streaming}</div>
            </div>
          </div>
        )}
      </div>

      {thread.status === "archived" ? (
        <div className="banner" role="status">インポート済み（閲覧専用）</div>
      ) : <div className="composer-area">
        {approvals.length > 0 && (
          <div className="pinned-approvals" aria-label="回答待ち">
            {approvals.map((item) => (
              <ApprovalCard key={item.item_id} item={item} onSettled={onSettled} />
            ))}
          </div>
        )}
        <div
          className={`composer${dragging ? " is-dragging" : ""}`}
          onDrop={onDrop}
          onDragOver={onDragOver}
          onDragLeave={() => setDragging(false)}
        >
          <PendingAttachments
            pending={pending}
            disabled={sending}
            onRemove={(key) => {
              setPending((current) => current.filter((item) => item.key !== key));
              setAttachmentProblem(null);
            }}
          />
          <textarea
            ref={input}
            rows={1}
            aria-label="このスレッドへ送るメッセージ"
            title="Ctrl+Enter または ⌘+Enter で送信。ファイルは貼り付けとドロップでも添付できます"
            placeholder="メッセージを入力"
            value={draft}
            onChange={(event) => drafts.write(thread.thread_id, event.target.value)}
            onKeyDown={onKeyDown}
            onPaste={onPaste}
          />
          {attachmentProblem && (
            <p className="problem" role="alert">
              {attachmentProblem}
            </p>
          )}
          {failed && (
            <p className="problem" role="alert">
              送れませんでした。接続を確かめて、もう一度試してください。
            </p>
          )}
          {deliveryNote && <small role="status">{deliveryNote}</small>}
          {busy && (
            <div className="delivery-actions">
              <button type="button" disabled={sending || (!draft.trim() && !pending.length)}
                title="現在の処理後に送信（Ctrl / ⌘ + Enter）" onClick={() => void send()}>
                キューに追加
              </button>
              <button type="button" disabled={sending || (!draft.trim() && !pending.length)}
                title="実行中の処理に追加。未対応時は次に処理（Ctrl / ⌘ + Shift + Enter）" onClick={() => void send(true)}>
                すぐに送信
              </button>
            </div>
          )}
          <div className="composer-bar">
            <input
              ref={picker}
              type="file"
              className="visually-hidden"
              accept={ATTACHMENT_ACCEPT}
              multiple
              tabIndex={-1}
              aria-hidden="true"
              onChange={(event) => {
                attach(Array.from(event.target.files ?? []));
                // 同じファイルを続けて選べるように、選択を空に戻す。
                event.target.value = "";
              }}
            />
            <button
              type="button"
              className="icon-button"
              aria-label="ファイルを添付（8 件まで、1 件 25 MiB まで）"
              title="ファイルを添付（8 件まで、1 件 25 MiB まで）"
              disabled={sending}
              onClick={() => picker.current?.click()}
            >
              <PaperclipIcon size={18} />
            </button>
            {providers.length > 0 && (
              <button
                type="button"
                className="pill"
                aria-expanded={configuring}
                aria-haspopup="dialog"
                title="プロバイダ・モデル・努力度・役割プロファイルを切り替える"
                onClick={() => setConfiguring(!configuring)}
              >
                <ProviderIcon provider={thread.provider} size={15} />
                <span className="pill-main">{providerLabel(thread.provider)}</span>
                <span className="pill-sub">{modelLine(thread.model, thread.effort)}</span>
              </button>
            )}
            {thread.queued > 0 && <span className="chip">処理待ち {thread.queued} 件</span>}
            <span className="composer-spacer" />
            {busy && (
              <button
                type="button"
                className="round-button round-stop"
                disabled={stopping}
                aria-label="止める"
                title="処理中のターンと、処理待ちの入力を止める"
                onClick={() => void stop()}
              >
                <StopIcon size={16} />
              </button>
            )}
            {!busy && <button
              type="button"
              className="round-button round-send"
              disabled={sending || (draft.trim() === "" && pending.length === 0)}
              aria-label={sending ? "送信中" : "送信"}
              title="送信"
              onClick={() => void send()}
            >
              <ArrowUpIcon size={17} />
            </button>}
          </div>
        </div>
      </div>}
      {configuring && thread.status !== "archived" && (
        <>
          <div className="pop-scrim" onClick={() => setConfiguring(false)} />
          {/* 入力欄に重ねて出す。 */}
          <div className="composer-pop" role="dialog" aria-label="AI モデルの切り替え">
            <div className="pop-head">
              <strong>AI モデルの切り替え</strong>
              <button
                type="button"
                className="icon-button"
                aria-label="閉じる"
                title="閉じる"
                onClick={() => setConfiguring(false)}
              >
                <CloseIcon size={16} />
              </button>
            </div>
            <SwitchForm
              key={thread.provider ?? ""}
              thread={thread}
              providers={providers}
              profiles={profiles}
              modelHints={modelHints}
              effortHints={effortHints}
              busy={switching}
              onSwitch={(provider, options) => void switchTo(provider, options)}
            />
            {switchFailed && (
              <p className="problem" role="alert">
                切り替えられませんでした。
              </p>
            )}
          </div>
        </>
      )}
    </div>
  );
}
