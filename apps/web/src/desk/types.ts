// サーバーの答えの形。使う欄だけを書く。一覧は `crates/server/README.md`。

/** 控えから戻して失われた番号の範囲 */
export interface Lost { first: number; last: number }
export interface Hold { reason: string; peer: string | null; until: string | null; why?: string }
export interface Link { now: "idle" | "answering" | "stopping" | "closing"; kept: string | null; running: number | null }

export interface Talk {
  id: string; title: string | null; workspace: string; profile: string; provider: string | null; model: string | null; effort: string | null;
  rev: number; created_at: string; archived_at: string | null; last_at: string | null; answered_at: string | null;
  sent: number | null; waiting: number; unknown: number; approvals: number; holds: Hold[]; link: Link | null;
  /** WMHにつないでいなければ、欄ごとない。 */
  actor?: { ref: string; name: string | null } | null;
  /** 担当を続けるか替えた先の会話 */
  continued_by?: string | null;
  registering?: { name: string; state: string; code: string | null; message: string | null; trouble: string | null } | null;
}

export interface RunAs {
  provider?: string | null; model?: string | null; effort?: string | null;
  others: { provider: string; model: string | null; effort: string | null }[]; env: string[]; web_search: boolean;
}
export interface Profile {
  id: string; name: string; rev: number; archived: boolean; run: RunAs;
  instructions: string; with_kbp: string; permissions: Record<string, string[]>;
}

export interface Given {
  how: "given" | "omitted" | "opened"; section: string | null; ref: string | null; title: string | null; range: string | null;
  bytes: number | null; count: number; reason: string | null; text: string | null;
}

export interface TurnDetail {
  items: Given[]; files: string[];
  usage: { provider: string; model: string | null; input: number | null; cached: number | null; output: number | null }[];
}

export interface Input { id: string; kind: string; body: string | null; from_thread: string | null; steer: string | null; withdrawn: boolean; at: string; answers_ask?: boolean; attachments?: Attachment[] }
export interface Attachment { id: string; name: string; media_type: string; bytes: number }

export interface Turn {
  number: number; state: string; why: string | null; preparing: boolean; undone: boolean; end_note: string | null;
  order: number | null; line: number | null; model: string | null; actual_model: string | null; effort: string | null;
  inputs: Input[]; added: string[];
  created_at: string; sent_at: string | null; received_at: string | null; ended_at: string | null;
}

export interface Event {
  seq: number; id: string; turn: number; kind: string; text: string | null; data: Record<string, unknown> | null;
  result: { head: string; tail: string; size: number } | null;
}

export interface Finding { kind: string; place: string; seen: boolean }
export interface Ref { name: string; before: string | null; after: string | null; step: string }

export interface Approval {
  id: string; thread: string; turn: number; kind: string; state: string; answer: string | null; created_at: string;
  subject: {
    tool?: string; act?: unknown; outside?: unknown; reasons?: string[]; raw?: unknown; refs?: Ref[]; first_host?: boolean; by_hook?: boolean;
    question?: string; choices?: string[];
    from?: { places: string[]; unknown: boolean };
  };
  push: {
    repository: string; remote: string; commits: string[] | null; findings: Finding[] | null;
    send_state: string | null; send_words: string | null;
  } | null;
}

export interface Grant {
  id: string; repository: string; remote: string; branch: string; thread: string | null; expires_at: string;
  pushes: { approval: string; at: string; send_state: string | null }[];
}

export interface Place { id: string; name: string; kind: string; path: string; repository: string | null; frozen: boolean }
export interface Repository { id: string; audience: string | null; push_policy: string | null; push_refs: string[] | null; frozen_at: string | null }
export interface Notice { id: string; kind: string; thread: string | null; body: unknown; at: string; read: boolean }

export interface Unreached { path: string; why: string }
export interface Work {
  kind: "look" | "freeze" | "thaw" | "check" | "push"; of: string; at: string; state: "running" | "done" | "failed";
  step: string | null; why: string | null;
  result: {
    places?: { path: string; unsaved: number | null }[] | number; gone?: Unreached[]; done?: boolean;
    unreached?: Unreached[]; more?: number; still_running?: string[];
  } | null;
}

export interface Server {
  version: string; generation: string;
  /** 消した回数。`words` は、利用者が文字列を消した回数。`places` は、会話を消したときなども */
  erased: { words: number; places: number };
  connected: { wmh: boolean; kbp: boolean }; kbp_unsearched: boolean; providers: string[]; started: string; approval_mode: string; auto_resume: boolean; pass_names: string[];
  /** Tailscaleの口の、ブラウザから見た場所。開いていなければ `null` */
  remote: string | null;
  push: { broker: boolean; hook: boolean; grant_seconds: number }; withheld: { name: string; why: string }[];
}

export interface Done { items: { ref: string }[]; again: boolean }

export interface Actor { ref: string; name: string | null; last?: string }

/** 替える前に確かめた結果。番号はTurnの番号。 */
export interface SwitchView {
  /** 応答した順。 */
  first_blocked: number | null; blocked: number[];
  /** 利用者が見て渡すと選び、替えるときに許す番号。 */
  allow: number[];
  /** 見ても渡せないもの。 */
  unverified: number[];
  until: number | null; leave_out: [number, number][]; thread_denied: boolean; pending: boolean;
  /** `opened` は、渡したものでなく、エージェントが開いたもの。 */
  sources: { turn: number; title: string; kind?: string; opened?: boolean }[]; files: string[]; outside: boolean;
  /** 今の値を確かめ直せず、最後に確かめた値で見たもの。 */
  unconfirmed: { product: string; count: number; oldest: string | null }[];
  check: string;
  /** 製品に尋ねず、覚えている値で答えたときだけある。 */
  remembered?: { count: number; oldest: string | null };
}

/** 現在地の一つの版。`items` は、欄の名前ごと。 */
export interface NoteLine { id: number; text: string; about?: string }
export interface Note {
  version: number; seen: string; author: string | null; at: string | null; bytes: number; limit: number; unrecorded: number;
  items: Record<string, NoteLine[] | undefined>; versions: { version: number; author: string; at: string }[];
}
