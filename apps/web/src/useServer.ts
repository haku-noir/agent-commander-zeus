import { changesArchives } from "./threadActions";
import { coalesce } from "./threadLoading";
import { mergeStream, type Stream } from "./stream";
import { useCallback, useEffect, useRef, useState } from "react";

import {
  type ApprovalItem,
  type EditConflict,
  type Health,
  type Project,
  type ProviderQuota,
  type NotificationItem,
  type NotificationsResponse,
  fetchNotifications,
  fetchTemplates,
  type ThreadTemplate,
  type TemplateSet,
  type ApprovalMode,
  type ServerEvent,
  type Thread,
  fetchConflicts,
  fetchHealth,
  fetchOpenApprovals,
  fetchProjects,
  fetchApprovalMode,
  fetchQuota,
  fetchThreads,
  refreshQuota as requestQuotaRefresh,
  websocketUrl,
} from "./api";

export type LinkState = "connecting" | "connected" | "disconnected";

export interface ServerView {
  api: LinkState;
  socket: LinkState;
  health: Health | null;
  projects: Project[];
  threads: Thread[];
  threadsLoaded: boolean;
  archivesLoaded: boolean;
  approvals: ApprovalItem[];
  /** スレッドと承認の一覧を読み直す。 */
  refresh: () => void;
  refreshWithArchives: () => void;
  applyRateLimit: (id: string, change: Pick<Thread, "rate_limit_action" | "auto_resume_weekly_limit_percent"
    | "resume_scheduled_at" | "fallback_pending">) => void;
  /** スレッドごとの、知らせで分かった最新のイベントの番号。 */
  threadSeq: Record<string, number>;
  /** スレッドごとの、プロバイダが書いている途中の文章。 */
  streams: Record<string, Stream>;
  syncEpoch: number;
  /** 別々の作業場所が同じファイルを編集している、いまの衝突。 */
  conflicts: EditConflict[];
  /** プロバイダごとの利用枠。 */
  quota: ProviderQuota[];
  /** 利用枠を読みに行っている最中か。 */
  quotaRefreshing: boolean;
  /** 利用枠をすぐに読みに行く。 */
  refreshQuota: () => void;
  /** コマンド実行の承認モード。まだ読めていなければ `null`。 */
  approvalMode: ApprovalMode | null;
  /** 承認モードを読み直す。 */
  refreshApprovalMode: () => void;
  templates: ThreadTemplate[];
  templateSets: TemplateSet[];
  notifications: NotificationItem[];
  unreadNotifications: number;
  refreshNotifications: () => void;
  notificationError: boolean;
}

const HEALTH_INTERVAL_MS = 15_000;
const RECONNECT_MIN_MS = 1_000;
const RECONNECT_MAX_MS = 15_000;

const visibility = () => (document.visibilityState === "visible" ? "visible" : "hidden");

function withArchives(active: Thread[], all: Thread[]) {
  const ids = new Set(active.map((thread) => thread.thread_id));
  return [...active, ...all.filter((t) => t.status === "archived" && !ids.has(t.thread_id))];
}

/** サーバーとの接続状態と、一覧の内容を持つ。 */
export function useServer(onDeleted: (id: string) => void): ServerView {
  const [api, setApi] = useState<LinkState>("connecting");
  const [socket, setSocket] = useState<LinkState>("connecting");
  const [health, setHealth] = useState<Health | null>(null);
  const [projects, setProjects] = useState<Project[]>([]);
  const [threads, setThreads] = useState<Thread[]>([]);
  const [approvals, setApprovals] = useState<ApprovalItem[]>([]);
  const [threadSeq, setThreadSeq] = useState<Record<string, number>>({});
  const [streams, setStreams] = useState<Record<string, Stream>>({});
  const [syncEpoch, setSyncEpoch] = useState(0);
  const [conflicts, setConflicts] = useState<EditConflict[]>([]);
  const [quota, setQuota] = useState<ProviderQuota[]>([]);
  const [quotaRefreshing, setQuotaRefreshing] = useState(false);
  const [threadsLoaded, setThreadsLoaded] = useState(false);
  const [archivesLoaded, setArchivesLoaded] = useState(false);

  const loadQuota = useCallback(async () => {
    try {
      setQuota(await fetchQuota());
    } catch {
      // 読めないときは、前に読めた内容を出し続ける。
    }
  }, []);

  const [catalog, setCatalog] = useState<{ templates: ThreadTemplate[]; sets: TemplateSet[] } | null>(null);
  const templateRequest = useRef<AbortController | null>(null);
  const loadTemplates = useCallback(() => {
    templateRequest.current?.abort();
    const request = new AbortController();
    templateRequest.current = request;
    fetchTemplates(request.signal)
      .then((result) => {
        if (request.signal.aborted) return;
        setCatalog(result);
      })
      // 読めないときは、前に読めた内容を出し続ける。
      .catch(() => undefined);
  }, []);

  const [inbox, setInbox] = useState<NotificationsResponse | null>(null);
  const [notificationError, setNotificationError] = useState(false);
  const notificationRequest = useRef<AbortController | null>(null);
  const loadNotifications = useCallback(() => {
    notificationRequest.current?.abort();
    const request = new AbortController();
    notificationRequest.current = request;
    fetchNotifications(request.signal)
      .then((result) => {
        if (request.signal.aborted) return;
        setInbox(result);
        setNotificationError(false);
      })
      .catch(() => {
        if (!request.signal.aborted) setNotificationError(true);
      });
  }, []);

  const [approvalMode, setApprovalMode] = useState<ApprovalMode | null>(null);
  const loadApprovalMode = useCallback(() => {
    // 読めないときは、前に読めた内容を出し続ける。
    fetchApprovalMode()
      .then(setApprovalMode)
      .catch(() => undefined);
  }, []);

  const refreshQuota = useCallback(() => {
    setQuotaRefreshing(true);
    requestQuotaRefresh()
      .then(setQuota)
      .catch(() => undefined)
      .finally(() => setQuotaRefreshing(false));
  }, []);

  // 通常の状態更新では、過去ログの取得を毎分 1 回に抑える。
  const archiveRequest = useRef<AbortController | null>(null);
  const nextArchiveRefresh = useRef(0);
  const [{ refresh, cancel }] = useState(() => coalesce(async (signal) => {
    try {
      const [nextHealth, nextProjects, nextThreads, nextApprovals] = await Promise.all([
        fetchHealth(signal),
        fetchProjects(signal),
        fetchThreads(signal, false),
        fetchOpenApprovals(signal),
      ]);
      if (signal.aborted) return;
      setHealth(nextHealth);
      setProjects(nextProjects);
      setThreads((current) => withArchives(nextThreads, current));
      setThreadsLoaded(true);
      setApprovals(nextApprovals);
      setApi("connected");

      if (Date.now() >= nextArchiveRefresh.current && !archiveRequest.current) {
        const archive = new AbortController();
        setArchivesLoaded(false);
        archiveRequest.current = archive;
        fetchThreads(archive.signal, true).then((all) => {
          if (archive.signal.aborted) return;
          setArchivesLoaded(true);
          nextArchiveRefresh.current = Date.now() + 60_000;
          setThreads((current) => withArchives(current.filter((t) => t.status !== "archived"), all));
        }).catch(() => undefined).finally(() => {
          if (archiveRequest.current === archive) archiveRequest.current = null;
        });
      }
    } catch {
      if (!signal.aborted) {
        setApi("disconnected");
      }
    }
  }));

  const refreshWithArchives = useCallback(() => {
    // 変更前の応答で、次の取得が先送りされるのを防ぐ。
    archiveRequest.current?.abort();
    archiveRequest.current = null;
    nextArchiveRefresh.current = 0;
    void refresh();
  }, [refresh]);

  // 画面が見えている間だけ、定期的に読み直す。
  useEffect(() => {
    void refresh();
    void loadQuota();
    loadApprovalMode();
    loadNotifications();
    loadTemplates();
    fetchConflicts()
      .then(setConflicts)
      .catch(() => undefined);
    const timer = window.setInterval(() => {
      if (document.visibilityState === "visible") void refresh();
    }, HEALTH_INTERVAL_MS);
    const onVisible = () => {
      if (document.visibilityState === "visible") {
        void refresh();
        void loadQuota();
        loadApprovalMode();
        loadNotifications();
      }
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", onVisible);
      cancel();
      archiveRequest.current?.abort();
      archiveRequest.current = null;
      notificationRequest.current?.abort();
      templateRequest.current?.abort();
    };
  }, [cancel, refresh, loadQuota, loadApprovalMode, loadNotifications, loadTemplates]);

  // WebSocket は切れたら間隔を広げながらつなぎ直す。
  useEffect(() => {
    let closed = false;
    let ws: WebSocket | null = null;
    let timer: number | undefined;
    let delay = RECONNECT_MIN_MS;

    // 画面が見えているかをサーバーへ伝える。見えている画面が無い間、サーバーは定期的な読み直しをしない。
    const reportVisibility = () => {
      if (ws?.readyState === WebSocket.OPEN) {
        ws.send(JSON.stringify({ type: "client.visibility", state: visibility() }));
      }
    };

    const connect = () => {
      setSocket("connecting");
      ws = new WebSocket(websocketUrl());
      ws.onmessage = (message) => {
        let event: ServerEvent;
        try {
          event = JSON.parse(String(message.data)) as ServerEvent;
        } catch {
          return;
        }
        if (closed) return;
        if (changesArchives(event.type)) {
          if (event.type === "thread.deleted") onDeleted(event.thread_id);
          refreshWithArchives();
          return;
        }
        if (event.type === "hello" || event.type === "resync") {
          loadNotifications();
          loadTemplates();
          setStreams({});
          setSyncEpoch((epoch) => epoch + 1);
          void refresh();
        }
        if (event.type === "hello") {
          delay = RECONNECT_MIN_MS;
          setSocket("connected");
          reportVisibility();
        } else if (event.type === "notification.created" || event.type === "notification.read") {
          loadNotifications();
        } else if (event.type === "approval.created" || event.type === "approval.resolved") {
          void refresh();
        } else if (event.type === "approval.mode") {
          setApprovalMode(event.mode);
        } else if (event.type === "quota.updated") {
          void loadQuota();
        } else if (event.type === "workspace.conflicts") {
          setConflicts(event.conflicts);
        } else if (
          event.type === "thread.delta" || event.type === "thread.stream_cleared" ||
          event.type === "thread.status"
        ) {
          const { thread_id, generation } = event;
          const part = event.type === "thread.delta" ? event : { generation, offset: 0, text: "" };
          setStreams((current) => ({
            ...current, [thread_id]: mergeStream(current[thread_id], part),
          }));
          if (event.type === "thread.status") void refresh();
        } else if (event.type === "thread.event") {
          const { thread_id, seq } = event;
          setThreadSeq((current) =>
            (current[thread_id] ?? 0) >= seq ? current : { ...current, [thread_id]: seq },
          );
          void refresh();
        } else {
          void refresh();
        }
      };
      ws.onclose = () => {
        if (closed) return;
        setSocket("disconnected");
        timer = window.setTimeout(connect, delay);
        delay = Math.min(delay * 2, RECONNECT_MAX_MS);
      };
      ws.onerror = () => ws?.close();
    };
    connect();
    document.addEventListener("visibilitychange", reportVisibility);

    return () => {
      closed = true;
      document.removeEventListener("visibilitychange", reportVisibility);
      window.clearTimeout(timer);
      ws?.close();
    };
  }, [refresh, refreshWithArchives, onDeleted, loadQuota, loadNotifications, loadTemplates]);

  const refreshNow = useCallback(() => void refresh(), [refresh]);

  return {
    api,
    socket,
    health,
    projects,
    threads,
    threadsLoaded,
    archivesLoaded,
    approvals,
    refresh: refreshNow,
    applyRateLimit(id, change) {
      // 操作前に始まった一覧の取得で、保存結果や取り消した予約を巻き戻さない。
      cancel();
      setThreads((current) => current.map((t) => t.thread_id === id ? { ...t, ...change } : t));
      void refresh();
    },
    refreshWithArchives,
    threadSeq,
    streams,
    syncEpoch,
    conflicts,
    quota,
    quotaRefreshing,
    refreshQuota,
    approvalMode,
    refreshApprovalMode: loadApprovalMode,
    templates: catalog?.templates ?? [],
    templateSets: catalog?.sets ?? [],
    notifications: inbox?.notifications ?? [],
    unreadNotifications: inbox?.unread_count ?? 0,
    refreshNotifications: loadNotifications,
    notificationError,
  };
}
