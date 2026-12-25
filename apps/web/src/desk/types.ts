// サーバーの答えの形。使う欄だけを書く。一覧は `crates/server/README.md`。

export interface Hold { reason: string; peer: string | null; until: string | null }
export interface Link { now: "idle" | "answering" | "stopping" | "closing"; kept: string | null; running: number | null }

export interface Talk {
  id: string; title: string | null; workspace: string; provider: string | null; model: string | null; effort: string | null;
  created_at: string; archived_at: string | null; last_at: string | null;
  sent: number | null; waiting: number; unknown: number; holds: Hold[]; link: Link | null;
}

export interface Input { id: string; kind: string; body: string | null; from_thread: string | null; steer: string | null; withdrawn: boolean }

export interface Turn {
  number: number; state: string; why: string | null; preparing: boolean; undone: boolean; end_note: string | null;
  order: number | null; line: number | null; actual_model: string | null; inputs: Input[]; added: string[];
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
    tool?: string; act?: unknown; outside?: unknown; reasons?: string[]; raw?: unknown; refs?: Ref[]; first_host?: boolean;
    question?: string; choices?: string[];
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
  version: string; providers: string[]; started: string; approval_mode: string; auto_resume: boolean;
  push: { broker: boolean; hook: boolean; grant_seconds: number }; withheld: { name: string; why: string }[];
}

export interface Done { items: { ref: string }[]; again: boolean }
