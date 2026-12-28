// 会話そのものを変える操作。新しい会話で続ける、担当を替える、保管する、残った入力を送る。どれも、行う前に、起きることを
// 数と名前で出す。開いている窓の置き場、続きの会話の知らせ、保管した会話の並びも、ここにある。
import { type ReactNode, useEffect, useState } from "react";

import { Refused, change } from "./api.ts";
import { CloseDialog } from "./Dialogs.tsx";
import { EraseDialog } from "./Erase.tsx";
import { open, pick, useView } from "./live.ts";
import { ActorFields, type Seat, seated } from "./NewTalk.tsx";
import { LETTERS, type Leaving, type Value, deniedFor, staying, tighten } from "./ops.ts";
import { OpDialog, Part, openOp, useAsked, useLook, useOp } from "./opsParts.tsx";
import { Mark, Pick } from "./parts.tsx";
import { ForkDialog, RewindDialog } from "./TurnOps.tsx";
import type { Done, Input, Talk, Turn } from "./types.ts";
import { ValueDialog } from "./ValueDialog.tsx";
import { clock, nameOf, providerName, shownName } from "./words.ts";

export function TalkOps({ talk }: { talk: Talk }) {
  const { server } = useView();
  // 担当を移せるのは、まだ続きのない会話だけ
  const moves = !!server?.connected.wmh && !talk.continued_by;
  const ask = (what: "continue" | "replace" | "archive" | "erase" | "value") => () => openOp({ thread: talk.id, what });
  return (
    <div className="ops">
      <button onClick={ask("value")}>送ってよい先を変える…</button>
      {talk.archived_at ? <p className="muted">保管した会話です。戻す操作はありません。</p> : (
        <>
          {moves && talk.actor && <button onClick={ask("continue")}>新しい会話で続ける…</button>}
          {moves && <button onClick={ask("replace")}>担当を替える…</button>}
          <button onClick={ask("archive")}>この会話を保管する…</button>
        </>
      )}
      <button onClick={ask("erase")}>この会話を消す…</button>
    </div>
  );
}

/** 開いている操作の窓。行った後に会話の様子が変わっても、幅が変わって欄が消えても、窓は閉じない。 */
export function TalkDialogs({ talk }: { talk: Talk }) {
  const asked = useAsked();
  // 会話を替えたら、閉じる
  useEffect(() => () => openOp(null), []);
  if (asked?.thread !== talk.id) return null;
  const close = () => openOp(null);
  switch (asked.what) {
    case "continue":
    case "replace": return <SucceedDialog talk={talk} keep={asked.what === "continue"} onClose={close} />;
    case "archive": return <ArchiveDialog talk={talk} onClose={close} />;
    case "erase": return <EraseDialog talk={talk} onClose={close} />;
    case "value": return <ValueDialog talk={talk} onClose={close} />;
    case "close": return <CloseDialog talk={talk} onClose={close} />;
    case "rewind": return <RewindDialog talk={talk} to={asked.turn} onClose={close} />;
    case "fork": return <ForkDialog talk={talk} at={asked.turn} onClose={close} />;
    case "resume": return <ResumeDialog talk={talk} reason={asked.reason} peer={asked.peer} onClose={close} />;
    case "send": return <SendDialog talk={talk} {...asked} onClose={close} />;
    case "carry":
    case "made": return <CarryDialog talk={talk} made={asked.what === "made"} next={asked.next} onClose={close} />;
  }
}

/** 失われる裏の処理。なければ空 */
function backgroundWords(talk: Talk): string {
  const { kept, running } = talk.link ?? {};
  if (kept === "working") return `裏の処理（${running === null || running === undefined ? "数は取得できない" : `${running}件`}）が失われる`;
  if (kept === "booked") return "後で始める予約が失われる";
  return kept === "unknown" ? "裏の処理が残っているかもしれず、あれば失われる" : "";
}

/** 会話の名前と、入力の本文 */
function useNames() {
  const { talks, turns } = useView();
  const bodies = new Map(turns.flatMap((turn) => turn.inputs).map((one) => [one.id, one.body]));
  return { named: (id: string) => `「${nameOf(talks.find((one) => one.id === id))}」`, body: (id: string) => bodies.get(id) };
}

function ArchiveDialog({ talk, onClose }: { talk: Talk; onClose: () => void }) {
  const path = `/api/v1/threads/${talk.id}/archive`;
  const { found, failed, reload } = useLook<Leaving>(path);
  const { busy, act, said, clear } = useOp();
  const { named, body } = useNames();
  /** 担当を「活動の終わり」にする。初めは、残す */
  const [chosen, setRetire] = useState(false);
  const retire = chosen && !!found?.retire;
  const go = () => act(async () => {
    await change("POST", path, { letters: found!.letters.map((one) => one.id), inputs: found!.inputs, unrecorded: found!.unrecorded, retire });
    onClose();
  });
  const ends = found?.letters.length ?? 0;
  const also = [ends > 0 && `依頼と質問${ends}件`, retire && "担当"].filter(Boolean).join("と、");
  const background = backgroundWords(talk);
  return (
    <OpDialog title="この会話を保管しますか" onClose={onClose} said={said}
      more={(failed || said) && <button onClick={() => (clear(), reload())}>読み直す</button>}
      ok={found && <button className="danger" disabled={busy || found.answering} onClick={go}>{also ? `保管する（${also}を終わりにする）` : "保管する"}</button>}>
      {!found && !failed && <p className="muted">確かめています。</p>}
      {failed && <p className="said" role="status">保管できない：{failed}</p>}
      {found && (
        <>
          <p>「{nameOf(talk)}」を一覧から外します。<strong>戻す操作はありません。</strong>中身は残り、「保管した会話」から読めます。</p>
          {found.answering && <p className="bad">応答中は保管できません。先に停止してください。</p>}
          {background && <p className="bad">{background}。</p>}
          <Part title="終わりになる依頼と質問" all={found.letters.map((one) => (one.mine
            ? `こちらから${named(one.peer)}への${LETTERS[one.kind] ?? "送ったもの"}：取り下げる`
            : `${named(one.peer)}からの${LETTERS[one.kind] ?? "受けたもの"}：断ったと相手に知らせる`))} />
          <Part title="取り下げる、まだ送っていない入力" all={found.inputs.map((id, n) => (
            body(id) ? <span className="op-quote">{body(id)}</span> : `入力 ${n + 1}`))} />
          <Part title="そのほか" all={[
            found.unrecorded > 0 && `記録先のない「決まったこと」${found.unrecorded}件は、記録されないまま残る`,
            talk.actor && `担当（${shownName(talk.actor.name, "名前は取得できない")}）を、この会話から外す`,
          ]} />
          {found.retire && (
            <fieldset className="op-part">
              <legend>担当（{shownName(talk.actor?.name, "名前は取得できない")}）</legend>
              <label><input type="radio" name="retire" checked={!chosen} onChange={() => setRetire(false)} />残す</label>
              <label><input type="radio" name="retire" checked={chosen} onChange={() => setRetire(true)} />「活動の終わり」にする</label>
              {chosen && <p className="bad">終わりにした担当は、ACZからは、もう選べません。WMHに断られても、会話の保管は戻らず、知らせが出ます。</p>}
            </fieldset>
          )}
        </>
      )}
    </OpDialog>
  );
}

function SucceedDialog({ talk, keep, onClose }: { talk: Talk; keep: boolean; onClose: () => void }) {
  const { turns, server } = useView();
  const base = `/api/v1/threads/${talk.id}`;
  const preview = useLook<Leaving>(`${base}/archive`);
  const value = useLook<{ own: Value; whole: Value }>(`${base}/value`);
  const { busy, act, said, clear } = useOp();
  const { named } = useNames();
  const [title, setTitle] = useState("");
  const [picked, setProvider] = useState(talk.provider ?? "");
  const [seat, setSeat] = useState<Seat>({ actor: "new", name: "" });
  /** 一度承知として送るか、断りの文で知らせを読んだ。後は、承知を付けて送る。返事がなくて押し直すとき、中身を変えない */
  const [told, setTold] = useState(false);

  const found = preview.found;
  const own = value.found?.own;
  const providers = server?.providers ?? [];
  const allowed = own ? providers.filter((one) => !deniedFor(own, one)) : [];
  const denied = own ? providers.filter((one) => deniedFor(own, one)) : [];
  const provider = allowed.includes(picked) ? picked : (allowed[0] ?? "");
  const remaining = staying(turns);
  const background = backgroundWords(talk);
  const unrecorded = keep ? 0 : (found?.unrecorded ?? 0);
  const losses = remaining.length > 0 || !!background || unrecorded > 0;

  const go = () => act(async () => {
    const accept = losses || told;
    setTold(accept);
    const done = await change<Done & { inputs_left: number }>("POST", `${base}/${keep ? "continue" : "replace"}`, {
      ...(title.trim() ? { title } : {}),
      ...(provider !== talk.provider ? { provider } : {}),
      ...(keep ? {} : seated(seat)),
      accept,
    });
    const thread = done.items[0].ref.split("/").at(-1)!;
    // 残った入力があれば、そのまま、続きの会話へ送るかを聞く
    if (done.inputs_left > 0) return openOp({ thread: talk.id, what: "made", next: thread });
    onClose();
    await open(thread);
  }, (error) => {
    if (!(error instanceof Refused) || !error.needs.includes("accept")) return undefined;
    setTold(true);
    preview.reload();
    return `見た後に、残るものか失われるものが変わりました。${error.message.split("。承知なら")[0]}。よければ、もう一度押してください。`;
  });

  const failed = preview.failed ?? value.failed;
  const ready = !!found && !!own;
  return (
    <OpDialog title={keep ? "新しい会話で続けますか" : "担当を替えますか"} onClose={onClose} said={said}
      more={failed && <button onClick={() => (clear(), preview.reload(), value.reload())}>読み直す</button>}
      ok={ready && <button className="main" disabled={busy || !provider} onClick={go}>
        {background ? "裏の処理を失い、" : ""}{keep ? "止めて、新しい会話で続ける" : "止めて、担当を替える"}</button>}>
      {!ready && !failed && <p className="muted">確かめています。</p>}
      {failed && <p className="said" role="status">確かめられない：{failed}</p>}
      {ready && (
        <>
          <p>「{nameOf(talk)}」を止めて、{keep ? `同じ担当（${shownName(talk.actor?.name, "名前は取得できない")}）` : "別の担当"}が、新しい会話で続けます。会話の中身は渡しません。</p>
          {found.answering && <p className="stop">応答中です。止めるので、今の応答は途中で終わります。</p>}
          {background && <p className="bad">{background}。</p>}
          <Part title="続きの会話へ移るもの" all={[
            ...found.letters.map((one) => `終わっていない${LETTERS[one.kind] ?? "もの"}：${named(one.peer)}${one.mine ? "へ送った" : "から受けた"}`),
            "現在地（写す）",
            "「送ってよい先」（今の値を写す。後で前の会話を厳しくしても、続きの会話は変わらない）",
          ]} />
          <Part title="前の会話に残る入力（移した後に、選んで送れる）" all={remaining.map((one) => <Quoted input={one} />)} />
          <Part title="そのほか" all={[
            unrecorded > 0 && `記録先のない「決まったこと」が${unrecorded}件ある（新しい会話の現在地にも写す）`,
            talk.approvals > 0 && "答え待ちの問いと許可：止める応答のものは取り下げる。終わった応答の問いは残り、答えは続きの会話に届く",
          ]} />
          <div className="field">
            <label>題</label>
            <input aria-label="題" placeholder="書かなくてもよい" value={title} onChange={(e) => setTitle(e.target.value)} />
            <label>プロバイダ</label>
            {provider ? <Pick label="プロバイダ" value={provider} from={allowed} words={providerName} onPick={setProvider} /> : <p className="bad">選べるプロバイダがありません。</p>}
            {!keep && <ActorFields profile={talk.profile} seat={seat} onSeat={setSeat} without={false} />}
          </div>
          {denied.length > 0 && <p className="muted">{denied.map(providerName).join("、")}は、この会話を送れない設定なので、選べません。</p>}
        </>
      )}
    </OpDialog>
  );
}

/** 入力の、本文と添付の名前 */
function Quoted({ input }: { input: { body: Input["body"]; attachments?: { name: string }[] } }) {
  const files = input.attachments?.map((one) => one.name) ?? [];
  return (
    <span className="op-quote">
      {input.body || "本文なし"}
      {files.length > 0 && `\n添付：${files.join("、")}`}
    </span>
  );
}

/** 送れない先を、言葉にする */
function deniedWords(value: Value, providers: string[]): string {
  const names = (denied: boolean) => providers.filter((one) => deniedFor(value, one) === denied).map(providerName).join("、");
  if (value.all === "deny") return names(false) ? `${names(false)}のほかには送れない` : "どこにも送れない";
  return `${names(true)}に送れない`;
}

/** 前の会話に残った入力を、続きの会話へ送る。`made` は、担当を移した直後。 */
function CarryDialog({ talk, made, next, onClose }: { talk: Talk; made: boolean; next?: string; onClose: () => void }) {
  const { talks, turns, server } = useView();
  // 続きがさらに続いていれば、今の先
  let to = next ?? talk.continued_by ?? "";
  for (let more = talks.find((one) => one.id === to)?.continued_by; more; more = talks.find((one) => one.id === to)?.continued_by) to = more;
  const later = talks.find((one) => one.id === to);
  const mine = useLook<{ own: Value }>(`/api/v1/threads/${talk.id}/value`);
  const theirs = useLook<{ own: Value }>(`/api/v1/threads/${to}/value`);
  const { busy, act, said } = useOp();
  const [off, setOff] = useState<string[]>([]);
  const all = staying(turns);
  const chosen = all.filter((one) => !off.includes(one.id)).map((one) => one.id);
  /** 値がそろうまでは `undefined`、送れるなら `null`、送れないなら、続きの会話を厳しくする値 */
  const short = mine.found && theirs.found ? tighten(theirs.found.own, mine.found.own) : undefined;
  const failed = mine.failed ?? theirs.failed;
  const send = () => act(async () => {
    await change("POST", `/api/v1/threads/${talk.id}/carry`, { inputs: chosen });
    onClose();
    await open(to);
  });
  const tightenLater = () => act(async () => {
    await change("PUT", `/api/v1/threads/${to}/value`, { ai: short, seen: theirs.found!.own });
    theirs.reload();
  });
  return (
    <OpDialog title={made ? "続きの会話を作りました" : "残った入力を、続きの会話に送りますか"} onClose={onClose} said={said} cancel={made ? "前の会話に残す" : undefined}
      more={made && <button onClick={() => (onClose(), void open(to))}>送らずに、続きの会話を開く</button>}
      ok={all.length > 0 && <button className="main" disabled={busy || !chosen.length || short !== null} onClick={send}>{chosen.length}件を送る</button>}>
      {all.length === 0 ? <p>残った入力はありません。</p> : (
        <>
          <p>前の会話に、まだ送っていない入力が{all.length}件残っています。選んだものを、前の会話から取り下げて、「{nameOf(later)}」に送ります。順番は変わりません。</p>
          {failed && <p className="said" role="status">確かめられない：{failed}</p>}
          {short && (
            <div className="op-part">
              <p className="stop"><Mark tone="stop" />前の会話は、続きの会話より厳しい「送ってよい先」になっています。このままでは送れません。</p>
              <p>続きの会話も同じだけ厳しくすると、{deniedWords(short, server?.providers ?? [])}会話になります。</p>
              {later?.provider && deniedFor(short, later.provider) && <p className="bad">続きの会話の今のプロバイダ（{providerName(later.provider)}）にも、送れなくなります。</p>}
              <button disabled={busy} onClick={tightenLater}>続きの会話も同じだけ厳しくする</button>
            </div>
          )}
          <ul className="op-pick">
            {all.map((one) => (
              <li key={one.id}>
                <label>
                  <input type="checkbox" checked={!off.includes(one.id)} onChange={(e) => setOff(e.target.checked ? off.filter((id) => id !== one.id) : [...off, one.id])} />
                  <Quoted input={one} />
                </label>
              </li>
            ))}
          </ul>
        </>
      )}
    </OpDialog>
  );
}

/** 続きのある会話で、残った利用者の入力が送られる前の窓。何が送られるかを示し、続きの会話へ送る道も出す。 */
function HereDialog({ talk, title, onClose, said, ok, says, children }: {
  talk: Talk; title: string; onClose: () => void; said?: ReactNode; ok: ReactNode; says: (count: number) => string; children?: ReactNode;
}) {
  const all = staying(useView().turns);
  return (
    <OpDialog title={title} onClose={onClose} said={said} ok={ok}
      more={all.length > 0 && <button onClick={() => openOp({ thread: talk.id, what: "carry" })}>続きの会話に送る…</button>}>
      <p>この会話には、続きの会話があります。{says(all.length)}</p>
      <Part title="この会話で送られる入力" all={all.map((one) => <Quoted input={one} />)} />
      {children}
    </OpDialog>
  );
}

function ResumeDialog({ talk, reason, peer, onClose }: { talk: Talk; reason: string; peer: string | null; onClose: () => void }) {
  const { server } = useView();
  const { busy, act, said } = useOp();
  const seat = !server?.connected.wmh ? "" : talk.actor ? `（担当：${shownName(talk.actor.name, "名前は取得できない")}）` : "（担当なし）";
  const release = () => act(async () => {
    await change("POST", `/api/v1/threads/${talk.id}/release`, { reason, peer });
    onClose();
  });
  return (
    <HereDialog talk={talk} title="前の会話を再開しますか" onClose={onClose} said={said}
      ok={<button className="main" disabled={busy} onClick={release}>再開して、ここで送る</button>}
      says={(count) => `再開すると、残った利用者の入力${count}件が、この会話${seat}で送られます。`} />
  );
}

/** 書いた入力を送る前。「やめる」では、書いた文は入力欄に残る。 */
function SendDialog({ talk, text, files, now, go, onClose }: {
  talk: Talk; text: string; files: string[]; now: boolean; go: () => void; onClose: () => void;
}) {
  return (
    <HereDialog talk={talk} title="この会話に送りますか" onClose={onClose}
      ok={<button className="main" onClick={() => (onClose(), go())}>ここで送る</button>}
      // 差し込みは今の応答に渡るので、「先に」とは言わない
      says={(count) => `残っている入力${count}件も、${now ? "" : "先に"}この会話で送られます。`}>
      <Part title="今書いた文" all={[<Quoted input={{ body: text, attachments: files.map((name) => ({ name })) }} />]} />
    </HereDialog>
  );
}

/** 続きの会話がある会話の上に出す帯。狭い画面では1行にして、押すと開く。 */
export function Continued({ talk, turns }: { talk: Talk; turns: Turn[] }) {
  const { talks } = useView();
  const next = talk.continued_by;
  const [unfolded, setUnfolded] = useState(false);
  if (!next) return null;
  const left = staying(turns).length;
  return (
    <div className="banners">
      <div className={unfolded ? "banner fold open" : "banner fold"} role="status">
        <button className="link fold-line" aria-expanded={unfolded} onClick={() => setUnfolded(!unfolded)}>
          続きがあります。{left > 0 && `残った入力${left}件`}
        </button>
        <p>
          <strong>この会話の続きは「{nameOf(talks.find((one) => one.id === next))}」にあります</strong>
          {left > 0 && `残った入力 ${left}件は、まだ続きの会話に送っていません。`}
        </p>
        {left > 0 && <button onClick={() => openOp({ thread: talk.id, what: "carry" })}>残った入力 {left}件を、続きの会話に送る…</button>}
        <button onClick={() => void open(next)}>続きの会話を開く</button>
      </div>
    </div>
  );
}

/** 一覧の下の、保管した会話。閉じてある。選ぶと、読むだけで開く。 */
export function Archived({ narrow }: { narrow: string }) {
  const { talks, picked } = useView();
  const word = narrow.trim().toLocaleLowerCase();
  const shown = talks
    .filter((talk) => talk.archived_at && (!word || (talk.title ?? "").toLocaleLowerCase().includes(word)))
    .sort((a, b) => b.archived_at!.localeCompare(a.archived_at!));
  if (!shown.length) return null;
  return (
    <details className="archived">
      <summary>保管した会話　{shown.length}件</summary>
      <ul>
        {shown.map((talk) => (
          <li key={talk.id}>
            <button className="row" aria-current={talk.id === picked ? "true" : undefined} onClick={() => pick(talk.id)}>
              <span className="top"><span className="title" title={nameOf(talk)}>{nameOf(talk)}</span><time>{clock(talk.archived_at!)}</time></span>
              <span className="sub">{providerName(talk.provider)}</span>
            </button>
          </li>
        ))}
      </ul>
    </details>
  );
}
