// 会話の一覧と、開いた会話。どの文も、文字として出す。
import { useEffect, useRef, useState } from "react";

import { ask, change } from "./api.ts";
import { pick, readOlder, useView } from "./live.ts";
import { answered, joined } from "./merge.ts";
import { Fold, Pick, useAct } from "./parts.tsx";
import { Permit } from "./Permits.tsx";
import type { Done, Event, Talk, Turn } from "./types.ts";
import { FIXED, holdWords, inputWords, json, keptWords, linkWords, time, turnWords, whyWords } from "./words.ts";

export const nameOf = (talk?: Talk) => talk?.title ?? "題のない会話";

function mark(talk: Talk, asked: number): string {
  if (asked) return "答え待ち";
  if (talk.unknown) return "決めてください";
  if (talk.sent !== null || (talk.link && talk.link.now !== "idle")) return linkWords(talk.link?.now ?? "answering");
  if (talk.holds.length) return holdWords(talk.holds[0].reason);
  return talk.waiting ? "待ち" : "";
}

export function Talks() {
  const { talks, picked, approvals } = useView();
  return (
    <div className={picked ? "talks open" : "talks"}>
      <aside>
        <NewTalk />
        <ul className="list" aria-label="会話の一覧">
          {talks.map((talk) => {
            const asked = approvals.filter((one) => one.thread === talk.id && one.state === "waiting").length;
            return (
              <li key={talk.id}>
                <button className={talk.id === picked ? "row on" : "row"} onClick={() => pick(talk.id)}>
                  <span>{nameOf(talk)}</span>
                  <small>{mark(talk, asked)} {time(talk.last_at ?? talk.created_at)}</small>
                </button>
              </li>
            );
          })}
        </ul>
      </aside>
      {picked ? <Opened key={picked} id={picked} /> : <p className="empty">会話を選ぶか、作ってください。</p>}
    </div>
  );
}

function NewTalk() {
  const { places, server } = useView();
  const [to, setTo] = useState({ workspace: "", provider: "", title: "" });
  const { busy, act, said } = useAct();
  const workspace = to.workspace || places[0]?.id;
  const provider = to.provider || server?.providers[0] || "";
  if (!workspace) return <p className="empty">先に「作業場所」で、フォルダを登録してください。</p>;
  const make = () => act(async () => {
    const done = await change<Done>("POST", "/api/v1/threads", { workspace, provider, title: to.title });
    setTo({ ...to, title: "" });
    pick(done.items[0].ref.split("/").at(-1)!);
  });
  return (
    <form className="card" onSubmit={(e) => (e.preventDefault(), void make())}>
      <Pick label="作業場所" value={workspace} from={places.map((one) => one.id)} words={(id) => places.find((one) => one.id === id)!.name} onPick={(value) => setTo({ ...to, workspace: value })} />
      <Pick label="プロバイダ" value={provider} from={server?.providers ?? []} onPick={(value) => setTo({ ...to, provider: value })} />
      <input aria-label="題" placeholder="題（なくてもよい）" value={to.title} onChange={(e) => setTo({ ...to, title: e.target.value })} />
      <button disabled={busy}>会話を作る</button>
      {said}
    </form>
  );
}

function Opened({ id }: { id: string }) {
  const { talks, turns, events, older, writing, approvals, places } = useView();
  const talk = talks.find((one) => one.id === id);
  const { busy, act, said } = useAct();
  const end = useRef<HTMLDivElement>(null);
  const near = useRef(true);
  useEffect(() => {
    if (near.current) end.current?.scrollIntoView();
  }, [turns, events, writing]);
  if (!talk) return <p className="empty">読んでいます。</p>;
  const at = `/api/v1/threads/${id}`;
  // 記録を読んでいない応答は、まだ出さない
  const from = older.events ? (events[0]?.turn ?? 0) : 0;
  const waiting = approvals.filter((one) => one.thread === id && one.state === "waiting");
  const settle = (turn: number, input: string | null, resend: boolean) => () => act(() => change("POST", `${at}/resolve`, { turn, input, resend }));
  const unsure = (turn: number, input: string | null) => (
    <p className="ask">
      届いたか分かりません。
      <button disabled={busy} onClick={settle(turn, input, true)}>もう一度送る</button>
      <button disabled={busy} onClick={settle(turn, input, false)}>届いたものとする</button>
    </p>
  );
  const { link } = talk;
  return (
    <section className="talk" aria-label="開いた会話">
      <header>
        <button className="back" onClick={() => pick(null)}>一覧へ</button>
        <h2>{nameOf(talk)}</h2>
        <small>{places.find((one) => one.id === talk.workspace)?.name} / {talk.provider} / {link ? linkWords(link.now) : "CLIは閉じている"}</small>
        <Settings talk={talk} />
        {link?.kept && <p>{keptWords(link.kept)}{link.running ? `（${link.running}件）` : ""}。<button disabled={busy} onClick={() => act(() => change("POST", `${at}/close`, {}))}>失われてもよいので、CLIを閉じる</button></p>}
        {talk.holds.map((hold) => (
          <p className="ask" key={hold.reason + hold.peer}>
            止めている理由：{holdWords(hold.reason)}{hold.until && `（${time(hold.until)}まで）`}
            {!FIXED.includes(hold.reason) && <button disabled={busy} onClick={() => act(() => change("POST", `${at}/release`, { reason: hold.reason, peer: hold.peer }))}>外して続ける</button>}
          </p>
        ))}
        {said}
      </header>
      <div className="log" onScroll={({ currentTarget: log }) => (near.current = log.scrollHeight - log.scrollTop - log.clientHeight < 80)}>
        {(older.events || older.turns) && <button disabled={busy} onClick={() => act(readOlder)}>前を読む</button>}
        {answered(turns).filter((one) => one.number >= from || one.order === null).map((turn) => (
          <article key={turn.number} aria-label={`応答${turn.number}`} className={turn.undone ? "turn undone" : "turn"}>
            <small>{turn.number}　{turn.preparing ? "準備中" : turnWords(turn.state)}{turn.why && `：${whyWords(turn.why)}`}{turn.actual_model && `　${turn.actual_model}`}</small>
            {turn.added.map((text, n) => <div className="added" key={n}><b>ACZが添えた文（あなたの文ではありません）</b><pre>{text}</pre></div>)}
            {turn.inputs.map((input) => (
              <div className={input.kind === "user" ? "said-by-user" : "said-by-acz"} key={input.id}>
                <b>{inputWords(input.kind)}{input.withdrawn && "（取り下げた）"}{input.steer && "（差し込み）"}</b>
                <pre>{input.body}</pre>
                {turn.state === "waiting" && !input.withdrawn && <button disabled={busy} onClick={() => act(() => change("POST", `${at}/inputs/${input.id}/withdraw`, {}))}>取り下げる</button>}
                {turn.state === "waiting" && !input.withdrawn && input.from_thread && talk.holds.some((hold) => hold.reason === "confirm_send") && <button disabled={busy} onClick={() => act(() => change("POST", `${at}/inputs/${input.id}/withhold`, {}))}>送らずに、届けられなかったと知らせる</button>}
                {input.steer === "unknown" && unsure(turn.number, input.id)}
              </div>
            ))}
            {turn.state === "unknown" && unsure(turn.number, null)}
            {joined(events.filter((one) => one.turn === turn.number), writing?.turn === turn.number ? writing.text : "").map((one) => <Line key={one.seq} event={one} talk={id} />)}
            {turn.end_note && <p className="note">{turn.end_note}</p>}
          </article>
        ))}
        {waiting.map((one) => <Permit key={one.id} permit={one} />)}
        <div ref={end} />
      </div>
      <Write talk={talk} turns={turns} />
    </section>
  );
}

function Settings({ talk }: { talk: Talk }) {
  const [to, setTo] = useState({ title: talk.title ?? "", model: talk.model ?? "", effort: talk.effort ?? "" });
  // 題を書き始めたときに見ていた番号。直すまでの間に変わっていれば、断られる
  const [from, setFrom] = useState<number | null>(null);
  const { server } = useView();
  const { busy, act, said } = useAct();
  const save = () => act(async () => {
    const title = from !== null && to.title ? { title: to.title, rev: from, generation: server?.generation } : {};
    await change("PATCH", `/api/v1/threads/${talk.id}`, { ...title, model: to.model || null, effort: to.effort || null });
    setFrom(null);
    return "変えた。モデルと努力度は、次の応答から効く";
  });
  const field = (name: keyof typeof to, label: string) => (
    <label>{label}<input value={to[name]} onChange={(e) => (name === "title" && from === null && setFrom(talk.rev), setTo({ ...to, [name]: e.target.value }))} /></label>
  );
  return (
    <details>
      <summary>題とモデル</summary>
      <p>{field("title", "題")}{field("model", "モデル（空なら初めの値）")}{field("effort", "努力度（空なら初めの値）")}<button disabled={busy} onClick={save}>変える</button></p>
      {said}
    </details>
  );
}

const QUIET = ["ruled", "completed", "self_began", "began_unknown", "limit", "compaction", "ask_gone"];

function Line({ event: { id, kind, text, data, result }, talk }: { event: Event; talk: string }) {
  const [whole, setWhole] = useState("");
  const { busy, act, said } = useAct();
  if (kind === "agent") return <pre className="agent">{text}</pre>;
  if (kind === "tool_call") return <Fold title={`道具：${String(data?.name ?? "")}`}>{json(data?.input)}</Fold>;
  if (result) {
    const cut = result.tail !== "" || result.size > new Blob([result.head]).size;
    return (
      <details>
        <summary>結果{data?.failed ? "（失敗）" : ""}　{result.size}バイト</summary>
        <pre>{whole || result.head}{!whole && cut && `\n…\n${result.tail}`}</pre>
        {cut && !whole && <button disabled={busy} onClick={() => act(async () => setWhole((await ask<{ text: string }>("GET", `/api/v1/threads/${talk}/results/${id}`)).text))}>全部を読む</button>}
        {said}
      </details>
    );
  }
  if (QUIET.includes(kind)) return data?.answer === "deny" ? <p className="note">規則が断った：{String(data.reason ?? "")}</p> : null;
  return <pre className="note">{data?.failed === true && "（失敗）"}{text ?? `${kind} ${json(data ?? "")}`}</pre>;
}

function Write({ talk, turns }: { talk: Talk; turns: Turn[] }) {
  const [text, setText] = useState("");
  const { busy, act, said } = useAct();
  const at = `/api/v1/threads/${talk.id}`;
  const answering = talk.sent !== null || turns.some((one) => one.state === "sent");
  const send = (now: boolean) => act(async () => {
    const done = await change<{ steer: string | null; why: string | null }>("POST", `${at}/inputs`, { text, now });
    setText("");
    if (done.steer === "waiting") return `差し込まず、次の応答で読む：${done.why}`;
    if (done.steer === "unsure") return "差し込んだが、渡ったか分からない";
  });
  if (talk.archived_at) return <p className="empty">片付けた会話です。</p>;
  return (
    <footer>
      <textarea aria-label="入力" rows={3} value={text} readOnly={busy} onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => e.key === "Enter" && e.ctrlKey && !busy && text.trim() && void send(false)} />
      <button disabled={busy || !text.trim()} onClick={() => send(false)}>送る</button>
      {answering && <button disabled={busy || !text.trim()} onClick={() => send(true)}>今の応答に差し込む</button>}
      <button className="stop" disabled={busy} onClick={() => act(() => change("POST", `${at}/stop`, {}))}>停止</button>
      {said}
    </footer>
  );
}
