import type { Stream } from "./stream";
import { policyBody } from "./rateLimit.ts";
// サーバーの API の型と呼び出し。画面を配ったのと同じ起点だけを相手にする。

export type ThreadRole = "coordinator" | "worker" | "reviewer" | "free";
export type ThreadActivity = "running" | "waiting_approval" | "stopped" | "idle";

export type RateLimitAction = "manual" | "auto_resume" | "auto_fallback";

export interface Thread {
  template_id?: string | null;
  template_name?: string | null;
  thread_id: string;
  project_id: string;
  parent_thread_id: string | null;
  role: ThreadRole;
  title: string;
  cwd: string;
  status: "active" | "idle" | "archived";
  activity: ThreadActivity;
  /** 処理待ちの入力の数。 */
  queued: number;
  open_approvals: number;
  /** このスレッドが使うプロバイダ。決まっていなければ `null`。 */
  provider: string | null;
  /** 直近のプロバイダの実行の状態。 */
  run_status: "running" | "idle" | "rate_limited" | "stopped" | "failed" | null;
  /** プロバイダが利用上限に達しているか。 */
  rate_limited: boolean;
  /** 自動で別のプロバイダへ切り替える予約があるか。 */
  fallback_pending: boolean;
  /** サーバーの更新前はこれらの項目が届かない。 */
  rate_limit_action?: RateLimitAction;
  auto_resume_weekly_limit_percent?: number;
  resume_scheduled_at?: number | null;
  /** いま使っているモデルと努力度。決まっていなければ `null`。 */
  model: string | null;
  effort: string | null;
  /** 使用量の累計。 */
  usage: {
    thread: UsageTotals | null;
    context?: { used: number; limit: number } | null;
  };
}

/** 使用量の累計。報告が一度も無かった欄は `null`。 */
export interface UsageTotals {
  input_tokens: number | null;
  output_tokens: number | null;
  cache_read_tokens: number | null;
  cache_write_tokens: number | null;
  cost_usd: number | null;
}

/** 契約の利用枠 1 つ。分からない値は `null`。 */
export interface QuotaWindow {
  label: string;
  window_mins: number | null;
  used_percent: number | null;
  resets_at_ms: number | null;
  status: "ok" | "warning" | "exhausted" | "unknown";
}

export interface ProviderQuota {
  provider: string;
  /** まだ何も分かっていなければ `null`。 */
  snapshot: { windows: QuotaWindow[]; observed_at_ms: number; source: string } | null;
  /** 直近に読みに行って失敗したときの理由。 */
  error: string | null;
}

/** メッセージに添えたファイルの記録。 */
export interface AttachmentMeta {
  id: string;
  mime: string;
  filename: string;
  bytes: number;
}

/** 別々の作業場所が、同じファイルを編集していること。 */
export interface EditConflict {
  path: string;
  thread_ids: string[];
}

export interface WorkingDiff {
  available: boolean;
  files: { code: string; path: string }[];
  diff: string;
  truncated: boolean;
  conflicts: EditConflict[];
}

export interface Project {
  is_git_repo: boolean;
  project_id: string;
  name: string;
  root_path: string;
}

/** 問いの選択肢。文字列だけでも、説明つきでも書ける。 */
export type QuestionOption = string | { label: string; description?: string };

export interface Question {
  question: string;
  options?: QuestionOption[];
  recommended?: string;
}

export interface ApprovalPayload {
  title?: string;
  summary?: string | null;
  /** 問いの並び（問いのとき）。 */
  questions?: Question[];
  /** 採用する内容の説明（採用の伺いのとき）。 */
  adoption?: unknown;
  /** 許可を求めている操作（ツールの許可のとき）。 */
  request?: { type: "shell"; command: string } | { type: "file"; op: string; path: string };
  reasons?: { rule: string; detail: string }[];
}

export interface ApprovalItem {
  item_id: string;
  thread_id: string;
  kind: "tool_permission" | "question";
  version: number;
  state: "open" | "answered" | "cancelled";
  payload_json: ApprovalPayload;
  created_at: number;
}

export interface ThreadEvent {
  seq: number;
  thread_id: string;
  kind: string;
  payload_json: Record<string, unknown>;
  created_at: number;
}

export interface Health {
  status: string;
  version: string;
  caller: { via: "local" } | { via: "tailscale"; login: string };
  /** 有効になっているプロバイダ。 */
  providers: string[];
  default_provider: string | null;
  /** プロバイダごとの、既定のモデルと努力度、選べる候補。 */
  provider_options?: Record<string, ProviderOptions>;
  /** 役割プロファイルの名前。 */
  profiles: string[];
}

/** プロバイダ 1 つの、既定のモデルと努力度、画面で選べる候補。 */
export interface ProviderOptions {
  model: string | null;
  effort: string | null;
  models: string[];
  efforts: string[];
}

export type NotificationLevel = "info" | "warn" | "action";

export interface NotificationItem {
  notification_id: string;
  thread_id: string;
  thread_title: string | null;
  level: NotificationLevel;
  title: string;
  body: string;
  created_at: number;
  read_at: number | null;
}

export interface NotificationsResponse {
  notifications: NotificationItem[];
  unread_count: number;
}

export type ServerEvent =
  | { type: "thread.archived"; thread_id: string; archived: boolean }
  | { type: "thread.deleted"; thread_id: string }
  | { type: "project.deleted"; project_id: string; archived_threads: number }
  | { type: "notification.created"; notification_id: string; thread_id: string; level: NotificationLevel }
  | { type: "notification.read"; notification_id: string | null }
  | { type: "hello"; version: string }
  | { type: "resync" }
  | { type: "thread.event"; thread_id: string; seq: number; kind: string }
  | ({ type: "thread.delta"; thread_id: string } & Stream)
  | { type: "thread.stream_cleared"; thread_id: string; generation: number }
  | { type: "thread.rate_limited"; thread_id: string; provider: string }
  | { type: "workspace.conflicts"; conflicts: EditConflict[] }
  | { type: "thread.status"; thread_id: string; activity: ThreadActivity; generation: number }
  | { type: "quota.updated"; provider: string }
  | { type: "thread.created"; thread_id: string }
  | { type: "thread.renamed"; thread_id: string; title: string }
  | { type: "approval.mode"; mode: ApprovalMode }
  | { type: "approval.created"; item_id: string; thread_id: string }
  | { type: "approval.resolved"; item_id: string; thread_id: string; state: string };

/** サーバーが返したエラー。`code` は画面にそのまま出してよい識別子。 */
export class ApiError extends Error {
  readonly status: number;
  readonly code: string;

  constructor(status: number, code: string) {
    super(code);
    this.status = status;
    this.code = code;
  }
}

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const response = await fetch(path, { credentials: "same-origin", ...init });
  if (!response.ok) {
    let code = `HTTP ${response.status}`;
    try {
      const body = (await response.json()) as { error?: unknown };
      if (typeof body.error === "string") code = body.error;
    } catch {
      // 本文が JSON でなければ、状態コードだけを伝える。
    }
    throw new ApiError(response.status, code);
  }
  // 画面より古いサーバーは、知らない口に画面の HTML を返す。
  if (!(response.headers.get("content-type") ?? "").includes("json")) {
    throw new ApiError(response.status, "server_outdated");
  }
  return (await response.json()) as T;
}

const getJson = <T>(path: string, signal?: AbortSignal) => request<T>(path, { signal });

const postJson = <T>(path: string, body: unknown) =>
  request<T>(path, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });

const query = (params: Record<string, string>) => new URLSearchParams(params).toString();

export const fetchHealth = (signal?: AbortSignal) => getJson<Health>("/api/health", signal);

export const fetchProjects = async (signal?: AbortSignal) =>
  (await getJson<{ projects: Project[] }>("/api/projects", signal)).projects;

export const fetchThreads = async (signal?: AbortSignal, includeArchived = true) =>
  (await getJson<{ threads: Thread[] }>("/api/threads?include_archived=" + includeArchived, signal)).threads;

export const fetchOpenApprovals = async (signal?: AbortSignal) =>
  (await getJson<{ approvals: ApprovalItem[] }>("/api/approvals?state=open", signal)).approvals;

export interface NewThread {
  /** 題。省くと、最初の発言から付く。 */
  title?: string;
  cwd: string;
  role?: ThreadRole;
  provider?: string;
}

export const archiveThread = (id: string) =>
  request<{ thread: Thread }>(`/api/threads/${encodeURIComponent(id)}/archive`, { method: "POST" });

export const unarchiveThread = (id: string) =>
  request<{ thread: Thread }>(`/api/threads/${encodeURIComponent(id)}/unarchive`, { method: "POST" });

export const deleteThread = (id: string) =>
  request<{ deleted: true; thread_id: string }>(`/api/threads/${encodeURIComponent(id)}`, {
    method: "DELETE",
  });

export const deleteWorkspace = (id: string) =>
  request<{ deleted: true; project_id: string; archived_threads: number }>(
    `/api/projects/${encodeURIComponent(id)}`, { method: "DELETE" },
  );

export const createThread = async (body: NewThread) =>
  (await postJson<{ thread: Thread }>("/api/threads", body)).thread;

/** スレッドの題を変える。 */
export const renameThread = async (threadId: string, title: string) =>
  (
    await request<{ thread: Thread }>(`/api/threads/${encodeURIComponent(threadId)}`, {
      method: "PATCH",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ title }),
    })
  ).thread;

/** スレッドを止める。処理中のターンと、処理待ちの入力を捨てる。 */
export const stopThread = (threadId: string) =>
  postJson<{ thread: Thread }>(`/api/threads/${encodeURIComponent(threadId)}/stop`, {});

/** 登録済みのワークスペースの候補。 */
export interface KnownProject {
  name: string;
  path: string;
  is_git_repo: boolean;
}

export interface FolderEntry {
  name: string;
  path: string;
  is_git_repo: boolean;
}

/** サーバーのある PC の、フォルダの一覧。ファイルは含まない。 */
export interface FolderListing {
  known_projects: KnownProject[];
  roots: { name: string; path: string }[];
  /** いま開いているフォルダ。開いていなければ `null`。 */
  current: FolderEntry | null;
  /** 戻れる親のフォルダ。見せてよい範囲の端では `null`。 */
  parent: string | null;
  entries: FolderEntry[];
  /** 数が多くて、途中で切ったか。 */
  truncated: boolean;
}

export const browseFolders = (path: string | null, signal?: AbortSignal) =>
  getJson<FolderListing>(
    path === null ? "/api/fs/browse" : `/api/fs/browse?${query({ path })}`,
    signal,
  );

type EventCursor = { tail: true } | { before: number } | { after: number };

export const fetchEvents = async (threadId: string, cursor: EventCursor) => {
  const all: ThreadEvent[] = [];
  const path = "/api/threads/" + encodeURIComponent(threadId) + "/events?";
  for (;;) {
    const params = "after" in cursor ? query({ after_seq: String(cursor.after) })
      : "before" in cursor ? query({ before_seq: String(cursor.before), limit: "200" })
      : "tail=true&limit=200";
    const { thread, events, limit, stream, has_more_before } = await getJson<{
      thread: Thread;
      events: ThreadEvent[];
      limit: number;
      has_more_before: boolean;
      stream?: Pick<Stream, "generation" | "text"> | null;
    }>(path + params);
    all.push(...events);
    if (!("after" in cursor) || !events.length || events.length < limit) {
      return {
        thread,
        events: all,
        hasMoreBefore: has_more_before,
        stream: stream ? { ...stream, offset: 0 } : undefined,
      };
    }
    cursor = { after: events[events.length - 1].seq };
  }
};

export const postMessage = (threadId: string, text: string, attachmentIds: string[] = [], delivery?: "queue" | "now") =>
  postJson<{ event: ThreadEvent; delivery?: "queued" | "staged" | "steered" | "unknown" }>(`/api/threads/${encodeURIComponent(threadId)}/messages`, {
    text,
    delivery,
    ...(attachmentIds.length > 0 ? { attachment_ids: attachmentIds } : {}),
  });

export const ATTACHMENT_MAX_BYTES = 25 * 1024 * 1024;
export const ATTACHMENT_MAX_COUNT = 8;

export type AttachmentKind = "image" | "audio" | "video" | "pdf" | "office" | "text";
type Format = readonly [AttachmentKind, string];

export const ATTACHMENT_TYPES: Readonly<Record<string, Format>> = {
  ".png": ["image", "image/png"],
  ".jpg": ["image", "image/jpeg"],
  ".jpeg": ["image", "image/jpeg"],
  ".webp": ["image", "image/webp"],
  ".gif": ["image", "image/gif"],
  ".pdf": ["pdf", "application/pdf"],
  ".mp3": ["audio", "audio/mpeg"],
  ".wav": ["audio", "audio/wav"],
  ".m4a": ["audio", "audio/mp4"],
  ".aac": ["audio", "audio/aac"],
  ".ogg": ["audio", "audio/ogg"],
  ".opus": ["audio", "audio/opus"],
  ".flac": ["audio", "audio/flac"],
  ".mp4": ["video", "video/mp4"],
  ".webm": ["video", "video/webm"],
  ".docx": ["office", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"],
  ".xlsx": ["office", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"],
  ".pptx": ["office", "application/vnd.openxmlformats-officedocument.presentationml.presentation"],
  ".odt": ["office", "application/vnd.oasis.opendocument.text"],
  ".ods": ["office", "application/vnd.oasis.opendocument.spreadsheet"],
  ".odp": ["office", "application/vnd.oasis.opendocument.presentation"],
  ".md": ["text", "text/markdown"],
  ".txt": ["text", "text/plain"],
  ".csv": ["text", "text/csv"],
  ".tsv": ["text", "text/tab-separated-values"],
  ".json": ["text", "application/json"],
  ".toml": ["text", "application/toml"],
  ".yaml": ["text", "application/yaml"],
  ".yml": ["text", "application/yaml"],
  ".xml": ["text", "application/xml"],
  ".log": ["text", "text/plain"],
  ".rs": ["text", "text/plain"],
  ".ts": ["text", "text/plain"],
  ".tsx": ["text", "text/plain"],
  ".js": ["text", "text/plain"],
  ".jsx": ["text", "text/plain"],
  ".mjs": ["text", "text/plain"],
  ".cjs": ["text", "text/plain"],
  ".py": ["text", "text/plain"],
  ".sql": ["text", "text/plain"],
  ".sh": ["text", "text/plain"],
  ".ps1": ["text", "text/plain"],
  ".css": ["text", "text/plain"],
  ".ini": ["text", "text/plain"],
  ".cfg": ["text", "text/plain"],
};

export const ATTACHMENT_ACCEPT = Object.keys(ATTACHMENT_TYPES).join(",");

function attachmentFormat(filename: string, mime: string): Format | undefined {
  const dot = filename.lastIndexOf(".");
  if (dot >= 0) return ATTACHMENT_TYPES[filename.slice(dot).toLowerCase()];
  return Object.values(ATTACHMENT_TYPES).find(([kind, type]) => kind === "image" && type === mime);
}

export function classifyAttachment(filename: string, mime: string): AttachmentKind | null {
  return attachmentFormat(filename, mime)?.[0] ?? null;
}

const tooLarge = "添付ファイルは 1 件 25 MiB までです。";

export function attachmentProblem(file: Pick<File, "name" | "type" | "size">, count: number) {
  if (!classifyAttachment(file.name, file.type)) return "この種類のファイルは添付できません。";
  if (file.size > ATTACHMENT_MAX_BYTES) return tooLarge;
  if (count >= ATTACHMENT_MAX_COUNT) return `添付できるファイルは ${ATTACHMENT_MAX_COUNT} 件までです。`;
  return null;
}

export function formatAttachmentSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const mib = bytes >= 1024 * 1024;
  const size = bytes / (mib ? 1024 * 1024 : 1024);
  return `${Number(size.toFixed(1))} ${mib ? "MiB" : "KiB"}`;
}

export class AttachmentError extends Error {}

export async function uploadAttachment(threadId: string, file: File) {
  const mime = attachmentFormat(file.name, file.type)?.[1] ?? "application/octet-stream";
  try {
    const response = await request<{ attachment: AttachmentMeta }>(
      `/api/threads/${encodeURIComponent(threadId)}/attachments`,
      {
        method: "POST",
        headers: {
          "Content-Type": mime,
          "X-Attachment-Filename": encodeURIComponent(file.name),
        },
        body: file,
      },
    );
    return response.attachment;
  } catch (error) {
    if (error instanceof ApiError) {
      if (error.status === 415) throw new AttachmentError("対応していないファイル形式です。");
      if (error.status === 413) throw new AttachmentError(tooLarge);
      if (error.status === 400) throw new AttachmentError("添付ファイルの名前や内容を確認してください。");
    }
    throw error;
  }
}

/** 保存したファイルの URL。画面を配ったのと同じ起点から読む。 */
export const attachmentUrl = (id: string) => `/api/attachments/${encodeURIComponent(id)}`;

export const fetchQuota = async (signal?: AbortSignal) =>
  (await getJson<{ providers: ProviderQuota[] }>("/api/quota", signal)).providers;

/** 利用枠をすぐに読みに行く。 */
export const refreshQuota = async () =>
  (await postJson<{ providers: ProviderQuota[] }>("/api/quota/refresh", {})).providers;

export const promoteThread = (threadId: string) =>
  postJson<{ role: "coordinator" }>(`/api/threads/${encodeURIComponent(threadId)}/promote`, {
    confirm: true,
  });

/**
 * スレッドのプロバイダ・モデル・努力度を切り替える。
 * 別のプロバイダへ切り替えるときは、いまの会話を新しいプロバイダへ引き継ぐ。
 */
export const switchProvider = (
  threadId: string,
  provider: string | null,
  options: { model?: string; effort?: string; profile?: string } = {},
) =>
  postJson<{ handoff: boolean }>(
    `/api/threads/${encodeURIComponent(threadId)}/switch-provider`,
    { ...(provider === null ? {} : { provider }), ...options },
  );

/**
 * 会話を巻き戻す。`toSeq` より後の会話を取り消す。記録は消えず、ファイルの変更も戻らない。
 */
export const rewindThread = (threadId: string, toSeq: number) =>
  postJson<{ discarded_turns: number }>(`/api/threads/${encodeURIComponent(threadId)}/rewind`, {
    to_seq: toSeq,
  });

/** スレッドを分岐する。`atSeq` までの会話を写した、新しいスレッドを作る。 */
export const forkThread = async (threadId: string, atSeq: number) =>
  (
    await postJson<{ thread: Thread }>(`/api/threads/${encodeURIComponent(threadId)}/fork`, {
      at_seq: atSeq,
    })
  ).thread;

export const setRateLimitPolicy = async (threadId: string, action: RateLimitAction, percent?: number) =>
  (await request<{ thread: Thread }>(`/api/threads/${encodeURIComponent(threadId)}/rate-limit-policy`, {
    method: "PATCH",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(policyBody(action, percent)),
  })).thread;

/** 自動の切替と自動再開の予約を取り消す。 */
export const holdThread = (threadId: string) =>
  postJson<{ cancelled: boolean }>(`/api/threads/${encodeURIComponent(threadId)}/hold`, {});

export const fetchDiff = (threadId: string, signal?: AbortSignal) =>
  getJson<WorkingDiff>(`/api/threads/${encodeURIComponent(threadId)}/diff`, signal);

export const fetchConflicts = async (signal?: AbortSignal) =>
  (await getJson<{ conflicts: EditConflict[] }>("/api/workspace/conflicts", signal)).conflicts;

/** 承認・問いに回答する。`version` は、画面が見ていた版。 */
export const respondApproval = (itemId: string, version: number, resolution: unknown) =>
  postJson<{ approval: ApprovalItem }>(`/api/approvals/${encodeURIComponent(itemId)}/respond`, {
    version,
    resolution,
  });

/**
 * コマンド実行の承認モード。下へ行くほど、確認が減る。
 * どのモードでも、規則が拒否する操作は拒否のまま。
 */
export type ApprovalMode = "request_review" | "default" | "auto" | "turbo" | "full_access";

export const fetchApprovalMode = async (signal?: AbortSignal) =>
  (await getJson<{ mode: ApprovalMode }>("/api/approval-mode", signal)).mode;

/** 承認モードを切り替える。次の許可の要求から効く。 */
export const setApprovalMode = async (mode: ApprovalMode) =>
  (await postJson<{ mode: ApprovalMode }>("/api/approval-mode", { mode })).mode;

export const fetchNotifications = (signal?: AbortSignal) =>
  getJson<NotificationsResponse>("/api/notifications?unread_only=false&limit=100", signal);

export const markNotificationRead = (id: string) =>
  postJson<{ notification: NotificationItem; unread_count: number }>(
    `/api/notifications/${encodeURIComponent(id)}/read`, {},
  );

export const markAllNotificationsRead = () =>
  postJson<{ updated: number; unread_count: number }>("/api/notifications/read-all", {});

/** 画面を配ったのと同じ起点の `/ws` の URL。 */
export function websocketUrl(): string {
  const scheme = window.location.protocol === "https:" ? "wss:" : "ws:";
  return `${scheme}//${window.location.host}/ws`;
}

export interface SavedInstruction {
  body: string;
  revision: number;
}

function instructionUrl(projectId: string | null) {
  return projectId === null
    ? "/api/instructions/global"
    : `/api/instructions/projects/${encodeURIComponent(projectId)}`;
}

export const fetchInstruction = (projectId: string | null, signal: AbortSignal) =>
  getJson<SavedInstruction>(instructionUrl(projectId), signal);

export const saveInstruction = (projectId: string | null, change: SavedInstruction) =>
  postJson<SavedInstruction>(instructionUrl(projectId), change);

export interface ThreadTemplate {
  template_id: string;
  name: string;
}

export interface TemplateSet {
  set_id: string;
  name: string;
}

export type LaunchInput = { cwd: string } & (
  | { template_id: string; set_id?: null }
  | { set_id: string; template_id?: null }
);

const putJson = <T>(path: string, body: unknown) =>
  request<T>(path, {
    method: "PUT",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });

export const fetchTemplates = (signal?: AbortSignal) =>
  getJson<{ templates: ThreadTemplate[]; sets: TemplateSet[] }>("/api/templates", signal);

export const launchTemplate = (body: LaunchInput) =>
  postJson<{ threads: Thread[]; primary_thread_id: string }>("/api/templates/launch", body);
export const setThreadTemplate = (threadId: string, templateId: string | null) =>
  putJson<{ thread: Thread }>("/api/threads/" + encodeURIComponent(threadId) + "/template", {
    template_id: templateId,
  });
