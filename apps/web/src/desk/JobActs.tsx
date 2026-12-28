// 「仕事」から変える欄。見せたものの版と位置のまま送り、結果の分からない間は、次を出さない。
import { type ReactNode, createContext, useContext, useEffect, useRef, useState } from "react";

import { ask, change } from "./api.ts";
import { Assess } from "./Assess.tsx";
import { type Decision, decisionWords, marks } from "./inbox.ts";
import {
  type Ai, ENDS, EXTERNAL, FIELDS, type Form, type Judging, LINES_NAME, NEEDS_REASON, NOT_JUDGING, type Shown, WAYS, type Way, aiFrom, allows, formOf, givable, heldWords, inputOfAssess, inputOfEdit, inputOfNew, lineNotes, lockedLines, opensWords, presets, recommendedLine, recommendedOf, recommendedTrouble, unknownAi, visibilityInput, waysOf,
} from "./jobacts.ts";
import { type Grant, KIND_NAMES, type Kind, type Page, canWords, kindOf, listPath } from "./jobs.ts";
import { reread, useView } from "./live.ts";
import { Confirm, useList, useOp } from "./opsParts.tsx";
import { visible } from "./permit.ts";
import { useArmed } from "./steady.tsx";
import { aiName } from "./words.ts";

export type Item = Shown & { ref: string; rev: number; state: string; ai?: Ai; external?: string };
type Sent = Decision & { items?: { ref: string; rev?: number }[] | null };
/** 見せたもの。送るときは、この版と位置のまま */
type Seen = { ref: string; rev: number; position: string | null };
/** 続けて送るときは、`next` が、直前の返事から次の中身を作る。送らずに残すものがあれば、その言葉を返す */
type Send = (body: Record<string, unknown>, next?: (out: Sent) => Record<string, unknown> | string | undefined) => Promise<Sent | null>;

type Holds = { held: boolean; hold: (work: () => Promise<unknown>) => Promise<unknown>; reread: () => unknown };
const Held = createContext<Holds>({ held: false, hold: (work) => work(), reread: () => undefined });

/** 一つの詳細。中のどれが送っている間も、読み直すまで操作のボタンを押せない。版が替わる途中で欄を開くと、古い版になる */
export function Holding({ reload, children }: { reload: () => unknown; children: ReactNode }) {
  const [sending, setSending] = useState(0);
  const hold = async (work: () => Promise<unknown>) => {
    setSending((n) => n + 1);
    try {
      await work();
    } finally {
      setSending((n) => n - 1);
    }
  };
  return <Held.Provider value={{ held: sending > 0, hold, reread: reload }}>{children}</Held.Provider>;
}

/** 判断を送る。結果の言葉を出し、変わっていれば読み直してもらう */
function useSend(reload: () => unknown, refused?: () => void) {
  const { busy, act, clear, said: trouble } = useOp();
  const [sent, setSent] = useState<Sent | null>(null);
  /** 送らずに残したもの */
  const [left, setLeft] = useState("");
  const { decided } = useView();
  const { hold } = useContext(Held);
  const whenDone = useRef<(out?: Sent) => void>(undefined);
  // 待たされた操作は、後で分かった様子を出し、行われたら、すぐ行われたときと同じに扱う
  const now = sent?.state === "pending" ? decided.find((one) => one.op === sent.op) ?? sent : sent;
  const late = sent?.state === "pending" && now?.state === "done";
  useEffect(() => {
    if (late) whenDone.current?.();
  }, [late]);
  // 競合は、版が同じでも（相手が控えから戻ったなど）、読み直して決め直してもらう
  const conflict = now?.state === "conflict";
  useEffect(() => {
    if (!conflict) return;
    refused?.();
    if (sent?.state === "pending") reload();
  }, [conflict]);
  /** `done` は、行われたと分かった時に呼ぶ。待たされた後では、返事を渡さない。`busy` は、読み直した中身が出るまで */
  const send = async (first: Record<string, unknown>, done?: (out?: Sent) => void, next?: Parameters<Send>[1]) => {
    let out: Sent | null = null;
    setSent(null);
    setLeft("");
    whenDone.current = done;
    await hold(() => act(async () => {
      try {
        for (let body: Record<string, unknown> | undefined = first; body;) {
          out = await change<Sent>("POST", "/api/v1/decisions", body);
          setSent(out);
          if (out.state === "done") done?.(out);
          await reread.decisions();
          const after: Record<string, unknown> | string | undefined = next?.(out);
          if (typeof after === "string") setLeft(after);
          body = typeof after === "string" ? undefined : after;
        }
      } finally {
        await reload();
      }
    }));
    return out as Sent | null;
  };
  const rest = left && <p className="warn">{left}</p>;
  const said = <>{now && <p className={now.state === "done" ? "muted" : "warn"} role="status">{decisionWords(now)}</p>}{now?.warnings?.map((one, n) => <p className="warn" key={n}>{visible(one.message)}{one.next && `　直す操作：${visible(one.next)}`}</p>)}{rest}{trouble}</>;
  return { busy, send, said, rest, forget: () => (setSent(null), setLeft(""), clear()) };
}

const body = (what: string, seen: Seen, input: unknown, more: object = {}) => ({ what, ref: seen.ref, expect: seen.rev, position: seen.position, input, ...more });

function useActors() {
  const { outside } = useView();
  const read = useList<Page>("/api/v1/outside/list?kind=actor&state=active&limit=200", outside);
  const page = read.found?.page;
  const failed = read.failed ?? (read.found && !page ? read.found.why ?? "WMHをつないでいない" : null);
  return { actors: page?.items ?? [], failed, cut: !!page?.limited };
}

/** 担当を選ぶ欄。読めなければ、選べないと書く。自動処理の担当は、頼んでも誰も作業しないので、出さない。
 * `current` は今の担当。選べないものでも、外れて見えないように出し、ほかを選んだ後で戻せるようにする */
function ActorPick({ label, value, pick, none, current, name }: { label: string; value: string; pick: (ref: string) => void; none: string; current?: string; name?: (ref: string) => string }) {
  const { actors, failed, cut } = useActors();
  const choosable = actors.filter((one) => one.actor_kind !== "automation");
  const kept = [...new Set([current, value])].filter((ref): ref is string => !!ref && !choosable.some((one) => one.ref === ref));
  const called = (ref: string) => {
    const found = actors.find((one) => one.ref === ref);
    return found ? visible(found.title) : name?.(ref) ?? "";
  };
  return (
    <>
      <label>{label}
        <select aria-label={label} value={value} onChange={(e) => pick(e.target.value)}>
          <option value="">{none}</option>
          {kept.map((ref) => <option key={ref} value={ref}>{ref === current ? `今の担当：${called(ref)}` : "（今は選べない担当）"}</option>)}
          {choosable.map((one) => <option key={one.ref} value={one.ref}>{visible(one.title)}</option>)}
        </select>
      </label>
      {failed && <p className="warn">担当の一覧を取得できない：{failed}</p>}
      {cut && <p className="muted">担当が多いので、ここで選べるのは一部。</p>}
    </>
  );
}

/** 題や本文の欄 */
function Fields({ kind, form, set, locked, item }: { kind: Kind; form: Form; set: (part: Partial<Form>) => void; locked: boolean; item?: Shown }) {
  const picked = kind === "question" ? recommendedLine(form, item) : undefined;
  const trouble = kind === "question" ? recommendedTrouble(form, item) : null;
  return (
    <>
      {FIELDS[kind].map(({ key, name, rows }) => (
        <label key={key}>{name}
          {rows > 1 ? <textarea aria-label={name} rows={rows} value={form[key]} onChange={(e) => set({ [key]: e.target.value })} />
            : <input aria-label={name} value={form[key]} onChange={(e) => set({ [key]: e.target.value })} />}
        </label>
      ))}
      {locked ? <p className="muted">{LINES_NAME[kind].split("（")[0]}に改行を含むものがあるので、ここでは直せない。</p> : (
        <label>{LINES_NAME[kind]}<textarea aria-label={LINES_NAME[kind]} rows={3} value={form.lines} onChange={(e) => set({ lines: e.target.value })} /></label>
      )}
      {kind === "question" && <label>推奨の番号（なくてもよい）<input aria-label="推奨の番号（なくてもよい）" inputMode="numeric" value={recommendedOf(form, item)} onChange={(e) => set({ recommended: e.target.value })} /></label>}
      {picked !== undefined && <p className="muted">推奨する選択肢：「{visible(picked)}」</p>}
      {trouble && <p className="warn">{visible(trouble)}</p>}
    </>
  );
}

/** 起票。位置は、欄を開くときに、一覧と一緒に受け取る。`picked` は、今開いている詳細 */
export function NewRecord({ kind, picked, made }: { kind: Kind; picked: string | undefined; made: (ref: string) => void }) {
  /** 今開いている詳細。この欄がなくなったら `null` */
  const looking = useRef<string | undefined | null>(picked);
  useEffect(() => {
    looking.current = picked;
    return () => void (looking.current = null);
  }, [picked]);
  const [opened, setOpened] = useState<{ position: string | null } | null>(null);
  const [form, setForm] = useState(() => formOf(kind));
  const { act, said: trouble, busy: reading } = useOp();
  const { busy, send, said } = useSend(() => undefined, () => setOpened(null));
  const { outside, decided } = useView();
  const goals = useList<Page>(`${listPath("goal", "all", "", null)}&limit=200`, outside);
  const way = (kind === "question" ? "question.ask" : `${kind}.add`) as Way;
  const input = inputOfNew(kind, form);
  const set = (part: Partial<Form>) => setForm({ ...form, ...part });
  const open = () => act(async () => {
    const read = await ask<Page & { position: string | null }>("GET", `${listPath(kind, "all", "", null)}&limit=1`);
    if (read.state !== "read") throw new Error(`一覧を取得できないので、起票できない：${read.why ?? ""}`);
    setOpened({ position: read.position });
  });
  const waiting = decided.filter((one) => one.what === way && one.state === "pending");
  return (
    <>
      {waiting.map((one) => <p className="warn" key={one.op}>{decisionWords(one)}。結果が分かるまで、次の起票は送れない。</p>)}
      <p><button disabled={reading} aria-expanded={!!opened} onClick={() => (opened ? setOpened(null) : open())}>{WAYS[way][0]}…</button></p>
      {trouble}
      {opened && (
        <form className="judge" aria-label={WAYS[way][0]} onSubmit={async (e) => {
          e.preventDefault();
          if (!input) return;
          // 待たされた後で行われても、欄を空にする。残すと、もう一度押して二つできる。
          // 作ったものは、すぐ行われて、その間に別の所へ移っていないときだけ開く。利用者が見ている所を替えない
          const from = looking.current;
          await send({ what: way, position: opened.position, input }, (done) => {
            setOpened(null);
            setForm(formOf(kind));
            const ref = done?.items?.[0]?.ref;
            if (ref && looking.current === from) made(ref.split("@")[0]!);
          });
        }}>
          <Fields kind={kind} form={form} set={set} locked={false} />
          {kind !== "goal" && (
            <label>{kind === "task" ? "目標（なくてもよい）" : "結ぶ目標（なくてもよい）"}
              <select aria-label="結ぶ目標" value={form.goal} onChange={(e) => set({ goal: e.target.value })}>
                <option value="">結ばない</option>
                {(goals.found?.page?.items ?? []).map((one) => <option key={one.ref} value={one.ref}>{visible(one.title)}</option>)}
              </select>
            </label>
          )}
          {kind === "question" ? <ActorPick label="宛先" value={form.to} pick={(to) => set({ to })} none="決めない" />
            : <ActorPick label="担当" value={form.assignee} pick={(assignee) => set({ assignee })} none="決めない" />}
          {kind === "task" && <label><input type="checkbox" checked={form.ready} onChange={(e) => set({ ready: e.target.checked })} />すぐ依頼できるようにする</label>}
          <p className="muted">{WAYS[way][1]}</p>
          <button className="main" disabled={busy || !input || waiting.length > 0}>{WAYS[way][0]}</button>
        </form>
      )}
      {said}
    </>
  );
}

/** 緩める前に、一緒に変わる記録を出す */
interface Tried {
  state: string; why: string | null;
  changes: { items: { ref: string; title: string | null; ai?: Ai; external?: string; opens: string[] }[]; loosens: boolean; hidden: number; seen: unknown; refused: { code: string; why: string } | null; given: Grant[] } | null;
}
const rehearse = (what: string, seen: Seen, input: unknown) => ask<Tried>("POST", "/api/v1/decisions/try", { what, ref: seen.ref, expect: seen.rev, input });
function passed(tried: Tried) {
  if (!tried.changes) throw new Error(`確かめられないので、行わない：${tried.why ?? ""}`);
  if (tried.changes.refused) throw new Error(`行えない：${tried.changes.refused.why}`);
  return tried.changes;
}

function Visibility({ item, seen, send, busy }: { item: Item; seen: Seen; send: Send; busy: boolean }) {
  const { server } = useView();
  const providers = server?.providers ?? [];
  const before = { ai: item.ai ?? { all: "deny" }, external: item.external ?? "none" };
  const [chosen, setChosen] = useState(() => Object.fromEntries(providers.map((name) => [name, allows(before.ai, name)])));
  const [other, setOther] = useState(before.ai.all === "allow");
  const [external, setExternal] = useState(before.external);
  const [linked, setLinked] = useState(false);
  const [reason, setReason] = useState("");
  const [shown, setShown] = useState<{ input: unknown; changes: NonNullable<Tried["changes"]> } | null>(null);
  const { act, said, busy: looking } = useOp();
  const input = visibilityInput(before, { ai: aiFrom(chosen, other, before.ai), external }, linked, reason);
  const look = () => act(async () => {
    const changes = passed(await rehearse("visibility", seen, input));
    // 厳しくするのは、すぐ行う。緩むときは、一緒に変わる記録を見せてから
    if (!changes.loosens) await send(body("visibility", seen, input));
    else setShown({ input, changes });
  });
  return (
    <>
    <form className="judge" aria-label="公開範囲" onSubmit={(e) => (e.preventDefault(), input && look())}>
      {providers.map((name) => <label key={name}><input type="checkbox" checked={chosen[name]!} onChange={(e) => setChosen({ ...chosen, [name]: e.target.checked })} />{aiName(name)}に送ってよい</label>)}
      {unknownAi(before.ai, providers).map(([name, value]) => <p className="muted" key={name}>{aiName(name)}：{value === "allow" ? "送ってよい" : "送らない"}（この画面の知らないAIなので、ここでは変えられない）</p>)}
      <label><input type="checkbox" checked={other} onChange={(e) => setOther(e.target.checked)} />これから増えるAIにも送ってよい</label>
      <label>外への公開<select aria-label="外への公開" value={external} onChange={(e) => setExternal(e.target.value)}>{EXTERNAL.map(([value, name]) => <option key={value} value={value}>{name}</option>)}</select></label>
      <label><input type="checkbox" checked={linked} onChange={(e) => setLinked(e.target.checked)} />結んだ記録にも当てはめる</label>
      <label>わけ（なくてもよい）<input aria-label="わけ（なくてもよい）" value={reason} onChange={(e) => setReason(e.target.value)} /></label>
      <button className="main" disabled={busy || looking || !input}>公開範囲を変える</button>
      {said}
    </form>
      {shown && (
        <Confirm title="公開範囲を緩めますか" ok="緩める" onClose={() => setShown(null)} onOk={() => send(body("visibility", seen, shown.input, { seen: shown.changes.seen }))}>
          <p>次の記録の、送れる先が増えます。</p>
          <ul>
            {shown.changes.items.map((one) => (
              <li key={one.ref}>
                <b>{visible(one.title ?? "（題がない）")}</b> <span className="tag">{KIND_NAMES[kindOf(one.ref)]}</span>
                <p className="muted">今：{marks(one).join("、") || "どのAIにも送ってよい"}</p>
                <p>新しく送れるようになる先：{one.opens.length ? visible(opensWords(one.opens)) : "なし"}</p>
              </li>
            ))}
          </ul>
          {!!shown.changes.hidden && <p className="warn">このほかに、ここに示せない記録が{shown.changes.hidden}件、一緒に変わる。</p>}
        </Confirm>
      )}
    </>
  );
}

function Give({ item, seen, send, busy }: { item: Item; seen: Seen; send: Send; busy: boolean }) {
  const kind = kindOf(item.ref);
  const [to, setTo] = useState("");
  const [rights, setRights] = useState<string[]>([]);
  const [delegate, setDelegate] = useState(false);
  const [shown, setShown] = useState<{ given: Grant[]; rights: string[] } | null>(null);
  const { act, said, busy: looking } = useOp();
  const { actors } = useActors();
  const who = visible(actors.find((one) => one.ref === to)?.title ?? "相手");
  const input = (right: string) => ({ right, to, ...(delegate ? { may_delegate: true } : {}) });
  const look = () => act(async () => {
    const first = passed(await rehearse("grant.give", seen, input(rights[0]!)));
    const rest = rights.filter((right) => !first.given.some((one) => one.right === right));
    if (!rest.length) throw new Error("選んだものは、もう任せてある");
    if (rest[0] !== rights[0]) passed(await rehearse("grant.give", seen, input(rest[0]!)));
    setShown({ given: first.given, rights: rest });
  });
  /** 一つずつ送る。任せると対象の版が上がるので、次は返事の版で送る */
  const give = () => {
    const [first, ...rest] = shown!.rights;
    let at = seen;
    return send(body("grant.give", at, input(first!)), (done) => {
      if (done.state !== "done") return rest.length ? `残りの${rest.length}件は、送っていない。結果を確かめてから、任せ直してください` : undefined;
      const right = rest.shift();
      at = { ...at, rev: done.items?.find((one) => one.ref === at.ref)?.rev ?? at.rev };
      return right ? body("grant.give", at, input(right)) : undefined;
    });
  };
  return (
    <>
    <form className="judge" aria-label="任せる" onSubmit={(e) => (e.preventDefault(), to && rights.length && look())}>
      <ActorPick label="相手" value={to} pick={setTo} none="選んでください" />
      <div role="group" aria-label="初めの組">{presets(kind).map(([name, all]) => <button type="button" key={name} onClick={() => setRights(all)}>{name}</button>)}</div>
      {givable(kind).map((right) => (
        <label key={right}><input type="checkbox" checked={rights.includes(right)} onChange={(e) => setRights(e.target.checked ? [...rights, right] : rights.filter((one) => one !== right))} />{canWords(right, item.ref)}</label>
      ))}
      <label><input type="checkbox" checked={delegate} onChange={(e) => setDelegate(e.target.checked)} />相手が、さらにほかへ任せてよい</label>
      <button className="main" disabled={busy || looking || !to || !rights.length}>内容を確かめる…</button>
      {said}
    </form>
      {shown && (
        <Confirm title="任せますか" ok="任せる" onClose={() => setShown(null)} onOk={give}>
          <p><b>{who}</b> が、「{visible(item.title)}」で次をできるようになります。</p>
          <ul>{shown.rights.map((right) => <li key={right}>{canWords(right, item.ref)}</li>)}</ul>
          {delegate && <p className="warn">{who} は、これをさらにほかへ任せられるようになります。</p>}
          <h3>もう任せてあるもの</h3>
          {shown.given.length ? <ul>{shown.given.map((one) => <li key={one.id}>{canWords(one.right, item.ref)}</li>)}</ul> : <p className="muted">この{KIND_NAMES[kind]}では、まだない。</p>}
        </Confirm>
      )}
    </>
  );
}

/** 任せたものの取り消し。見ていた対象の権利だけ */
export function Revoke({ grant, who, seen, reload }: { grant: Grant; who: string; seen: Seen; reload: () => unknown }) {
  const [asking, setAsking] = useState(false);
  const { send, said } = useSend(reload);
  const { decided } = useView();
  // 送って読み直す間は押せない。一覧の方が先に読み直されると、版はまだ前のもの
  const { held } = useContext(Held);
  if (heldWords(decided, seen.ref)) return null;
  return (
    <>
      <button disabled={held} onClick={() => setAsking(true)}>取り消す…</button>
      {asking && (
        <Confirm title="任せたものを取り消しますか" ok="取り消す" onClose={() => setAsking(false)} onOk={() => send(body("grant.revoke", seen, { grant: grant.id }))}>
          <p><b>{who}</b> は、次ができなくなります。</p>
          <p>{canWords(grant.right, grant.target)}</p>
        </Confirm>
      )}
      {said}
    </>
  );
}

/** 実行中のまま残った実行を「不明」にする */
export function RunSettle({ run }: { run: string }) {
  const { outside, decided } = useView();
  const read = useList<{ state: string; why: string | null; position: string | null; item: Item | null }>(`/api/v1/outside?ref=${encodeURIComponent(run)}`, outside);
  const [reason, setReason] = useState("");
  const [asking, setAsking] = useState<Seen | null>(null);
  const { reread: again, held } = useContext(Held);
  const { send, said } = useSend(() => Promise.all([read.reload(), again()]));
  const found = read.found;
  const failed = read.failed ?? (found && found.state !== "read" ? found.why ?? "WMHをつないでいない" : null);
  if (failed) return <p className="warn">実行の様子を取得できない：{failed}</p>;
  const item = found?.item;
  if (!item || item.state !== "running") return <>{said}</>;
  const stop = heldWords(decided, run);
  return (
    <>
      <p>実行中のまま残っている実行がある：{visible(item.title)}</p>
      {stop ? <p className="warn">{stop}</p> : <button disabled={held} onClick={() => setAsking({ ref: run, rev: item.rev, position: found!.position })}>{WAYS["run.settle"][0]}…</button>}
      {asking && (
        <Confirm title="この実行を「不明」にしますか" ok="不明にする" onClose={() => setAsking(null)}
          onOk={async () => {
            if (!reason.trim()) throw new Error("わけを書いてください");
            await send(body("run.settle", asking, { to: "unknown", reason }));
          }}>
          <p>{WAYS["run.settle"][1]}動いていないと分かっているときだけ行ってください。</p>
          <label>わけ<textarea aria-label="わけ" rows={2} value={reason} onChange={(e) => setReason(e.target.value)} /></label>
        </Confirm>
      )}
      {said}
    </>
  );
}

/** 一つの対象に行える操作。開いたときの版と位置のまま送る。書いた文は、読み直しても残す */
/** `name` は、結んだ記録の名前 */
export function Acts({ item, position, reload, name }: { item: Item; position: string | null; reload: () => unknown; name: (ref: string) => string }) {
  const { decided } = useView();
  const kind = kindOf(item.ref) as Kind;
  const [open, setOpen] = useState<{ way: string; seen: Seen } | null>(null);
  const [typed, setTyped] = useState<Partial<Form>>({});
  const [judging, setJudging] = useState<Judging>(NOT_JUDGING);
  const [reason, setReason] = useState("");
  const [endRuns, setEndRuns] = useState(false);
  const [ending, setEnding] = useState(false);
  /** 読み直した。残った文は、前に読んだ中身を見て書いたもの */
  const [carried, setCarried] = useState(false);
  // 断られた欄は、古くなったものとして扱う
  const { busy, send: post, said, rest, forget } = useSend(reload, () => setOpen((was) => was && { ...was, seen: { ...was.seen, rev: -1 } }));
  const { held } = useContext(Held);
  const armed = useArmed(`${item.ref} ${item.rev}`);
  /** 行われたら、送った欄はすぐ閉じる。後で閉じると、その間に開いた欄を閉じてしまう */
  const send: Send = (sending, next) => post(sending, () => (setOpen(null), setTyped({}), setReason(""), setJudging(NOT_JUDGING)), next);
  /** 別の欄を開くときは、前の結果の言葉を消す */
  const pick = (way: string) => (forget(), setTyped({}), setReason(""), setJudging(NOT_JUDGING), setCarried(false), setOpen(open?.way === way ? null : { way, seen: { ref: item.ref, rev: item.rev, position } }));
  const stop = heldWords(decided, item.ref);
  if (stop) return <><p className="warn">{stop}</p>{rest}</>;
  const ways: [string, string][] = [
    ...waysOf(kind, item.state).filter((way) => way !== "goal.assess" || !!item.detail?.criteria?.length).map((way) => [way, WAYS[way][0]] as [string, string]),
    ...(kind === "question" ? [] : [["grant.give", WAYS["grant.give"][0]] as [string, string]]),
    ["visibility", "公開範囲"],
  ];
  const changed = !!open && open.seen.rev !== item.rev;
  const way = open?.way as Way;
  const before = formOf(kind, item);
  const form = { ...before, ...typed };
  const edit = open && way.endsWith(".edit") ? inputOfEdit(kind, before, form, item) : null;
  let fields: ReactNode = null;
  if (open && !changed) {
    const seen = open.seen;
    const key = `${way} ${seen.rev}`;
    if (way.endsWith(".edit")) {
      fields = (
        <form className="judge" aria-label="直す" onSubmit={(e) => (e.preventDefault(), edit && send(body(way, seen, edit)))}>
          <Fields kind={kind} form={form} set={(part) => setTyped({ ...typed, ...part })} locked={lockedLines(kind, item)} item={item} />
          {kind !== "question" && <ActorPick label="担当" value={form.assignee} pick={(assignee) => setTyped({ ...typed, assignee })} none="決めない" current={before.assignee} name={name} />}
          <p className="muted">{WAYS[way][1]}</p>
          {lineNotes(kind, before, form, item).map((note, n) => <p className="warn" key={n}>{visible(note.words)}{note.refs.length > 0 && `：${note.refs.map(name).join("、")}`}</p>)}
          <button className="main" disabled={busy || !edit}>直す</button>
        </form>
      );
    } else if (way === "goal.assess") {
      const criteria = item.detail?.criteria ?? [];
      const input = inputOfAssess(judging, criteria.find((one) => one.id === judging.criterion));
      fields = (
        <form className="judge" aria-label={WAYS[way][0]} onSubmit={(e) => (e.preventDefault(), input && send(body(way, seen, input)))}>
          <Assess goal={item.ref} criteria={criteria} typed={judging} set={setJudging} name={name} />
          <p className="muted">{WAYS[way][1]}</p>
          <button className="main" disabled={busy || !input}>評価を記録する</button>
        </form>
      );
    } else if (way === "task.ready" || way === "goal.start") {
      fields = <form className="judge" aria-label={WAYS[way][0]} onSubmit={(e) => (e.preventDefault(), send(body(way, seen, {})))}><p className="muted">{WAYS[way][1]}</p><button className="main" disabled={busy}>{WAYS[way][0]}</button></form>;
    } else if (NEEDS_REASON.has(way)) {
      const input = { reason, ...(endRuns && way === "task.cancel" ? { end_runs: true } : {}) };
      fields = (
        <>
        <form className="judge" aria-label={WAYS[way][0]} onSubmit={(e) => (e.preventDefault(), reason.trim() && (ENDS[way] ? setEnding(true) : send(body(way, seen, input))))}>
          <label>わけ<textarea aria-label="わけ" rows={2} value={reason} onChange={(e) => setReason(e.target.value)} /></label>
          {way === "task.cancel" && <label><input type="checkbox" checked={endRuns} onChange={(e) => setEndRuns(e.target.checked)} />動いている実行も終わりにする</label>}
          <p className="muted">{WAYS[way][1]}</p>
          <button className="main" disabled={busy || !reason.trim()}>{ENDS[way] ? "内容を確かめる…" : WAYS[way][0]}</button>
        </form>
          {ending && (
            <Confirm title={ENDS[way]!} ok={WAYS[way][0]} onClose={() => setEnding(false)} onOk={() => send(body(way, seen, input))}>
              <p>「{visible(item.title)}」：{WAYS[way][1]}</p>
            </Confirm>
          )}
        </>
      );
    } else if (way === ("grant.give" as Way)) fields = <Give key={key} item={item} seen={seen} send={send} busy={busy} />;
    else fields = <Visibility key={key} item={item} seen={seen} send={send} busy={busy} />;
  }
  return (
    <section aria-label="操作">
      <div role="group" aria-label="操作">
        {ways.map(([name, words]) => <button key={name} aria-pressed={open?.way === name} disabled={!armed || held} onClick={() => pick(name)}>{words}…</button>)}
      </div>
      {changed && <p className="warn">開いた後に、変わった。読み直すまで、送れない。<button disabled={held} onClick={() => (setCarried(Object.keys(typed).length > 0 || !!reason || judging.evidence !== undefined || judging.note !== undefined), setOpen({ way: open!.way, seen: { ref: item.ref, rev: item.rev, position } }))}>読み直す</button></p>}
      {open && !changed && carried && <p className="warn">前に読んだ内容を見て書いた文が残っている。送る前に確かめてください。</p>}
      {fields}
      {said}
    </section>
  );
}
