// サーバーから読んだものと、変化の知らせ。知らせには中身がないので、変わったものを読み直す。
import { useSyncExternalStore } from "react";

import { Refused, ask, hasKey, remember, takeCode } from "./api.ts";
import { type Decision, type Inbox, PRODUCTS, type Product, type Turns } from "./inbox.ts";
import { byLast, merged, same, unsaved } from "./merge.ts";
import { type Seen, isStale, loadSeen, read } from "./state.ts";
import type { Approval, Event, Grant, Link, Lost, Notice, Place, Profile, Repository, Server, Talk, Turn, Work } from "./types.ts";

export interface View {
  /** 鍵がなければ `locked`。データがまだなければ `setup`。 */
  phase: "opening" | "locked" | "setup" | "open";
  why: string;
  /** 変化の知らせを受けている。 */
  joined: boolean;
  server: Server | null;
  places: Place[];
  /** 作業場所の一覧を、一度は読んだ。 */
  placed: boolean;
  profiles: Profile[];
  /** 覚えたブラウザが変わった回数。設定の一覧を読み直す */
  devices: number;
  /** 消去の様子が変わった回数。消去の一覧を読み直す */
  wipes: number;
  /** WMHかKBPの中身が変わったかもしれないと知らされた回数。「仕事」を読み直す */
  outside: number;
  repositories: Repository[];
  talks: Talk[];
  approvals: Approval[];
  grants: Grant[];
  works: Work[];
  notices: Notice[];
  unread: number;
  /** 「あなたの番」のWMHとKBPの分。製品ごとに、読めた順に入る */
  inbox: Inbox;
  /** WMHとKBPへ送った判断。新しい順 */
  decided: Decision[];
  /** このブラウザで、どこまで読んだか。 */
  seen: Seen;
  /** 開いている画面。 */
  page: Page;
  /** 会話の一覧を、一度は読んだ。 */
  listed: boolean;
  /** 開いている会話。 */
  picked: string | null;
  turns: Turn[];
  /** 開いた会話の、控えから戻して失われた番号 */
  lost: Lost[];
  events: Event[];
  /** 前に、まだ読んでいないものがある。 */
  older: { turns: boolean; events: boolean };
  /** 書いている途中で、まだ保存されていない文章。 */
  writing: { turn: number; text: string } | null;
  /** 開いた会話が変わったと知らされるたびに増える。会話の行にないものを読み直す印。 */
  beat: number;
  /** 読んだものを捨てた回数。消したか、控えから戻すと増える。前に読んだものは、部品が持つ分も捨てる */
  wave: number;
  /** 文字列を消したので、書きかけも捨てた。閉じるまで示す */
  wiped: boolean;
}

export type Page = "talks" | "permits" | "requests" | "jobs" | "places" | "notices" | "settings";

/** サーバーから読んだ中身。消したら、すべて捨てて読み直す */
const nothingRead = {
  places: [], placed: false, profiles: [], repositories: [], talks: [], listed: false, approvals: [], grants: [], works: [], notices: [], unread: 0, inbox: {}, decided: [],
};
const nothingOpen = { turns: [], lost: [], events: [], older: { turns: false, events: false }, writing: null };
let view: View = {
  phase: "opening", why: "", joined: false, server: null, devices: 0, wipes: 0, outside: 0, seen: { since: "", talks: {} }, page: "talks", picked: null, beat: 0, wave: 0, wiped: false,
  ...nothingRead, ...nothingOpen,
};
const listeners = new Set<() => void>();
const listen = (tell: () => void) => (listeners.add(tell), () => listeners.delete(tell));
export const useView = () => useSyncExternalStore(listen, () => view);

function set(part: Partial<View>) {
  view = { ...view, ...part };
  listeners.forEach((tell) => tell());
}

/** 読んでいる間に、消された。届いた返事には、消したものが入っているかもしれないので、使わない */
class Stale extends Error {}
async function get<T>(rest: string): Promise<T> {
  const { wave } = view;
  const read = await ask<T>("GET", `/api/v1/${rest}`);
  if (view.wave !== wave) throw new Stale("消した後なので、読み直す");
  return read;
}

const forgetting = new Set<() => void>();
/** 書きかけなど、部品の外に置くもの。文字列を消したときに捨てる */
export const onWipe = (forget: () => void) => void forgetting.add(forget);
/** 待っている間に、捨てられたかを見る */
export const wave = () => view.wave;

/** 同時に一つだけ読む。読む間に変わったら、終わってから読み直す。読めなければ、間を空ける。待つと、呼んだ後の中身が読めてから戻る。 */
function reader(read: () => Promise<void>): () => Promise<void> {
  let again = false;
  let reading: Promise<void> | null = null;
  const loop = async () => {
    while (again && view.phase === "open") {
      again = false;
      try {
        await read();
      } catch (error) {
        checkKey();
        if (error instanceof Refused) break;
        if (error instanceof Stale) {
          again = true;
          continue;
        }
        again = true;
        await new Promise((done) => setTimeout(done, 2000));
      }
    }
    reading = null;
  };
  return () => {
    again = true;
    if (!reading && view.phase === "open") reading = loop();
    return reading ?? Promise.resolve();
  };
}

/** 控えから戻すと、番号がもう一度使われる。消した後は、前に読んだものに、消した文が残る。どちらも、前に読んだものと合わせない */
const readServer = reader(async () => {
  const before = view.server;
  // 捨てるかを決める相手なので、読んでいる間に捨てられていても使う
  const server = await ask<Server>("GET", "/api/v1/state");
  if (!before || !isStale(before, server)) return set({ server });
  // 書きかけにも、消した文字列が入っているかもしれない。どれに入っているかは、サーバーにも分からない
  const wiped = before.erased.words !== server.erased.words;
  if (wiped) forgetting.forEach((forget) => forget());
  set({ server, wave: view.wave + 1, wiped: view.wiped || wiped, beat: view.beat + 1, ...nothingRead, ...nothingOpen });
  readContents();
});
export const seeWiped = () => set({ wiped: false });
const readProfiles = reader(async () => set(await get<Pick<View, "profiles">>("profiles")));
/** 応答のない一つが、もう一つを待たせないように、製品ごとに読む */
const readInbox = Object.fromEntries(PRODUCTS.map((product) => [product, reader(async () => {
  const [read] = (await get<{ products: Turns[] }>(`inbox?product=${product}`)).products;
  set({ inbox: { ...view.inbox, [product]: read } });
})])) as Record<Product, () => Promise<void>>;
const readTurns = () => Promise.all(PRODUCTS.map((product) => readInbox[product]())).then(() => undefined);
const decisions = async (query: string) => (await get<{ decisions: Decision[] }>(`decisions?${query}`)).decisions;
const readDecisions = reader(async () => {
  // 控えから戻ったと分かるのは、古い判断のこともある。終わっていないものは、新しい200件の外でも読む
  const [recent, open] = await Promise.all([decisions("limit=200"), decisions("open=true&limit=200")]);
  set({ decided: [...recent, ...open.filter((one) => !recent.some((other) => other.op === one.op))] });
});
/** 見ていた値を付けて変える画面は、変えた後、読み直しを待つ。知らせを待つと、続けて変えたときに、自分の変更を「ほかで変わった」にする */
export const reread = { server: () => readServer(), profiles: () => readProfiles(), repositories: () => readRepositories(), places: () => readPlaces(), inbox: () => readTurns(), decisions: () => readDecisions() };

const SEEN = "acz.seen";

/** 開いて見ている会話の返事は、読んだものとする。 */
function noted() {
  const talk = view.talks.find((one) => one.id === view.picked);
  if (!talk || document.hidden) return;
  const seen = read(talk, view.seen);
  if (seen === view.seen) return;
  localStorage.setItem(SEEN, JSON.stringify(seen));
  set({ seen });
}
const readPlaces = reader(async () => set(await get<{ workspaces: Place[] }>("workspaces").then(({ workspaces }) => ({ places: workspaces, placed: true }))));
const readRepositories = reader(async () => set(await get<Pick<View, "repositories">>("repositories")));
const readWorks = reader(async () => set(await get<Pick<View, "works">>("works")));
const readNotices = reader(async () => set(await get<Pick<View, "notices" | "unread">>("notices?limit=100")));
/** 一覧を読む間に変わった会話。古い行で上書きするので、後で読み直す。 */
const touched = new Set<string>();
const readTalks = reader(async () => {
  touched.clear();
  set({ talks: byLast((await get<{ threads: Talk[] }>("threads")).threads), listed: true });
  noted();
  touched.forEach((id) => void readTalk(id));
});
const readApprovals = reader(async () => {
  const [waiting, recent, { grants }] = await Promise.all([
    get<Pick<View, "approvals">>("approvals?waiting=true&limit=500"),
    get<Pick<View, "approvals">>("approvals?limit=50"),
    get<Pick<View, "grants">>("push-grants"),
  ]);
  // 後から読んだ方を使う。古い順
  const approvals = merged(waiting.approvals, recent.approvals, (one) => one.id);
  set({ approvals, grants });
  // 登録のないリポジトリからのpushは、受けたときに登録される
  if (approvals.some(({ push }) => push && !view.repositories.some((one) => one.id === push.repository))) void readRepositories();
});

const rows = new Map<string, () => Promise<void>>();
function readTalk(id: string) {
  const read = rows.get(id) ?? reader(async () => {
    let row: Talk;
    try {
      row = await get<Talk>(`threads/${id}`);
    } catch (error) {
      // 消した会話は、一覧から外す
      if (error instanceof Refused && error.code === "not_found") return set({ talks: view.talks.filter((one) => one.id !== id) });
      throw error;
    }
    const old = view.talks.find((one) => one.id === id);
    if (old && same(old, row)) return;
    set({ talks: byLast([row, ...view.talks.filter((one) => one.id !== id)]) });
    noted();
  });
  rows.set(id, read);
  touched.add(id);
  return read();
}

const readPicked = reader(async () => {
  const id = view.picked;
  if (!id) return;
  const last = view.events.at(-1)?.seq;
  // 先に応答を読む。後にすると、終わったと分かったのに、終わりの記録がない間ができる
  const turns = await get<{ turns: Turn[]; more: boolean; lost: Lost[] }>(`threads/${id}/turns`);
  const found = await get<{ events: Event[]; more: boolean }>(`threads/${id}/events${last === undefined ? "" : `?after=${last}&limit=500`}`);
  if (view.picked !== id) return void readPicked();
  const events = merged(view.events, found.events, (one) => one.seq);
  const fresh = view.turns.length === 0;
  const { writing } = view;
  const over = turns.turns.some((one) => one.number === writing?.turn && !["waiting", "sent"].includes(one.state));
  const saved = events.filter((one) => one.kind === "agent" && one.turn === writing?.turn).map((one) => one.text).join("");
  set({
    turns: merged(view.turns, turns.turns, (one) => one.number),
    lost: turns.lost,
    events,
    older: { turns: fresh ? turns.more : view.older.turns, events: last === undefined ? found.more : view.older.events },
    writing: writing && !over ? { ...writing, text: unsaved(saved, writing.text) } : null,
  });
  if (last !== undefined && found.more) void readPicked();
});

/** 前の応答と記録を読み足す。 */
export async function readOlder() {
  const { picked: id, turns, events, older } = view;
  const none = Promise.resolve(null);
  // 読んでいる間に消されたら、初めから読み直しているので、足さない
  const both = Promise.all([
    older.turns ? get<{ turns: Turn[]; more: boolean }>(`threads/${id}/turns?before=${turns[0].number}`) : none,
    older.events ? get<{ events: Event[]; more: boolean }>(`threads/${id}/events?before=${events[0].seq}`) : none,
  ]);
  const read = await both.catch((error: Error) => {
    if (error instanceof Stale) return null;
    throw error;
  });
  if (!read || view.picked !== id) return;
  const [before, said] = read;
  set({
    turns: merged(before?.turns ?? [], view.turns, (one) => one.number),
    events: merged(said?.events ?? [], view.events, (one) => one.seq),
    older: { turns: before?.more ?? false, events: said?.more ?? false },
  });
}

function readContents() {
  for (const read of [readPlaces, readProfiles, readRepositories, readTalks, readApprovals, readWorks, readNotices, readTurns, readDecisions, readPicked]) void read();
}

/** 消した回数を先に読む。後に読むと、消す前に読んだ中身を、消した後のものと取り違える */
async function readAll() {
  const { wave } = view;
  await readServer();
  if (view.wave !== wave) return;
  // 切れていた間の変化も、開いている「仕事」に読み直させる
  set({ outside: view.outside + 1 });
  readContents();
}

let line: WebSocket | null = null;
let failed = 0;
let next: number | undefined;

const watch = () => line?.readyState === WebSocket.OPEN && line.send(JSON.stringify({ watch: view.picked }));

export const go = (page: Page) => set({ page });

/** 会話を開く。`null` は、一覧に戻る。 */
export function pick(id: string | null) {
  if (id !== null) go("talks");
  if (id === view.picked) return;
  set({ picked: id, ...nothingOpen });
  noted();
  watch();
  void readPicked();
}

/** 消した会話は、知らせを待たずに、一覧から外して、閉じる */
export function forget(id: string) {
  set({ talks: view.talks.filter((one) => one.id !== id) });
  if (view.picked === id) pick(null);
}

/** 作ったばかりの会話は、一覧の知らせを待たずに、読んでから開く。 */
export async function open(id: string) {
  await readTalk(id);
  pick(id);
}

type Change =
  | { kind: "thread"; thread: string }
  | { kind: "link"; thread: string; link: Link | null }
  | { kind: "text"; thread: string; turn: number; text: string }
  | { kind: "hello" | "resync" | "erased" | "approvals" | "decisions" | "outside" | "notices" | "workspaces" | "repositories" | "works" | "settings" | "profiles" | "browsers" | "erasures" };

function hear(change: Change) {
  switch (change.kind) {
    case "hello":
      failed = 0;
      set({ joined: true });
      watch();
      return void readAll();
    case "resync":
      set({ beat: view.beat + 1 });
      return void readAll();
    case "erased":
      return void readServer();
    case "thread":
      if (change.thread === view.picked) {
        set({ beat: view.beat + 1 });
        void readPicked();
      }
      return void readTalk(change.thread);
    case "link":
      set({ talks: view.talks.map((one) => (one.id === change.thread ? { ...one, link: change.link } : one)) });
      return void readTalk(change.thread);
    case "text": {
      if (change.thread !== view.picked) return;
      const before = view.writing?.turn === change.turn ? view.writing.text : "";
      return set({ writing: { turn: change.turn, text: before + change.text } });
    }
    case "approvals":
      return void readApprovals();
    case "notices":
      return void readNotices();
    case "decisions":
      return void (set({ outside: view.outside + 1 }), readDecisions(), readTurns());
    case "outside":
      return void (set({ outside: view.outside + 1 }), readTurns());
    case "workspaces":
      // Gitのフォルダを登録すると、リポジトリも増える
      return void (readPlaces(), readRepositories());
    case "repositories":
      return void readRepositories();
    case "works":
      return void readWorks();
    case "settings":
      // 製品をつないだり外したりしたときも
      return void (readServer(), readTurns());
    case "profiles":
      return void readProfiles();
    case "browsers":
      return set({ devices: view.devices + 1 });
    case "erasures":
      return set({ wipes: view.wipes + 1 });
  }
}

/** 変化の知らせにつなぐ。切れたら、間を空けて、札を取り直す。 */
async function join() {
  leave();
  let mine: WebSocket;
  try {
    const { ticket } = await ask<{ ticket: string }>("POST", "/api/v1/tickets", {});
    const at = location.origin.replace(/^http/, "ws");
    mine = new WebSocket(`${at}/api/v1/changes?ticket=${ticket}`);
  } catch {
    return hasKey() ? later() : lock("");
  }
  line = mine;
  mine.onmessage = (said) => line === mine && hear(JSON.parse(said.data));
  mine.onclose = () => line === mine && later();
}

function leave() {
  const before = line;
  line = null;
  before?.close();
  clearTimeout(next);
}

function later() {
  leave();
  set({ joined: false });
  next = window.setTimeout(join, Math.min(15_000, 500 * 2 ** failed++));
}

function lock(why: string) {
  leave();
  set({ phase: "locked", why, joined: false, ...nothingRead, ...nothingOpen });
}

/** 鍵が使えなくなっていれば、開き方を示す。 */
export const checkKey = () => view.phase === "open" && !hasKey() && lock("");

/** 画面を開く。リンクの符号は、まだ鍵がないか、鍵が使えないときだけ使う。 */
export async function start() {
  const code = takeCode();
  // 開いたままの画面に、新しいリンクを入れたとき
  addEventListener("hashchange", () => location.reload());
  // 眠っていた間に切れても、分からないことがある
  let hidden = 0;
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) hidden = Date.now();
    else if (view.phase === "open" && (!view.joined || Date.now() - hidden > 60_000)) void join();
    noted();
  });
  // 応答の途中の記録は、知らされない
  setInterval(() => {
    const now = view.talks.find((one) => one.id === view.picked);
    if (view.joined && !document.hidden && (now?.sent != null || view.writing)) void readPicked();
  }, 2000);
  try {
    if (hasKey() && code) await get("state").catch(() => undefined);
    if (!hasKey() && code) await remember(code);
  } catch (error) {
    return lock((error as Error).message);
  }
  if (!hasKey()) return lock("");
  // データがまだなければ、場所を決める画面だけを出す。聞けなければ、ふつうに開いて、つなぎ直す
  if (await get<{ ready: boolean }>("setup").then(({ ready }) => !ready, () => false)) return set({ phase: "setup" });
  set({ phase: "open", seen: loadSeen(localStorage.getItem(SEEN), new Date().toISOString()) });
  localStorage.setItem(SEEN, JSON.stringify(view.seen));
  await join();
}
