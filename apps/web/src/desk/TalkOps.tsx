// 会話そのものを変える操作。新しい会話で続ける、担当を替える、保管する。どれも、行う前に、起きることを数と名前で出す。
// 続きの会話の知らせと、保管した会話の並びも、ここにある。
import { useState } from "react";

import { Refused, change } from "./api.ts";
import { open, pick, useView } from "./live.ts";
import { ActorFields, type Seat, seated } from "./NewTalk.tsx";
import { LETTERS, type Leaving, type Value, deniedFor, staying } from "./ops.ts";
import { OpDialog, Part, useLook, useOp } from "./opsParts.tsx";
import { Dialog, Pick } from "./parts.tsx";
import type { Done, Talk, Turn } from "./types.ts";
import { clock, nameOf, providerName } from "./words.ts";

type Kind = "continue" | "replace" | "archive";

export function TalkOps({ talk }: { talk: Talk }) {
  const { server } = useView();
  const [dialog, setDialog] = useState<Kind | null>(null);
  const close = () => setDialog(null);
  // 担当を移せるのは、まだ続きのない会話だけ
  const moves = !!server?.connected.wmh && !talk.continued_by;
  return (
    <div className="ops">
      {talk.archived_at ? <p className="muted">保管した会話です。戻す操作はありません。</p> : (
        <>
          {moves && talk.actor && <button onClick={() => setDialog("continue")}>新しい会話で続ける…</button>}
          {moves && <button onClick={() => setDialog("replace")}>担当を替える…</button>}
          <button onClick={() => setDialog("archive")}>この会話を保管する…</button>
        </>
      )}
      {/* 行った後、会話の様子が変わっても、窓は閉じない */}
      {dialog === "archive" && <ArchiveDialog talk={talk} onClose={close} />}
      {(dialog === "continue" || dialog === "replace") && <SucceedDialog talk={talk} keep={dialog === "continue"} onClose={close} />}
    </div>
  );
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
  const go = () => act(async () => {
    await change("POST", path, { letters: found!.letters.map((one) => one.id), inputs: found!.inputs, unrecorded: found!.unrecorded });
    onClose();
  });
  const ends = found?.letters.length ?? 0;
  const background = backgroundWords(talk);
  return (
    <OpDialog title="この会話を保管しますか" onClose={onClose} said={said}
      more={(failed || said) && <button onClick={() => (clear(), reload())}>読み直す</button>}
      ok={found && <button className="danger" disabled={busy || found.answering} onClick={go}>{ends ? `保管する（依頼と質問${ends}件を終わりにする）` : "保管する"}</button>}>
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
            talk.actor && `担当（${talk.actor.name ?? "名前は取得できない"}）を、この会話から外す`,
          ]} />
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
  const [made, setMade] = useState<{ thread: string; inputs: string[]; count: number } | null>(null);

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
    if (done.inputs_left > 0) return setMade({ thread, inputs: remaining.map((one) => one.body ?? ""), count: done.inputs_left });
    onClose();
    await open(thread);
  }, (error) => {
    if (!(error instanceof Refused) || !error.needs.includes("accept")) return undefined;
    setTold(true);
    preview.reload();
    return `見た後に、残るものか失われるものが変わりました。${error.message.split("。承知なら")[0]}。よければ、もう一度押してください。`;
  });

  if (made) {
    return (
      <Dialog title="続きの会話を作りました" onClose={onClose}>
        <div className="op-body">
          <p>前の会話に、まだ送っていない入力が{made.count}件残っています。続きの会話には届きません。要る文は、写して続きの会話に送ってください。</p>
          <Part title="残った入力" all={made.inputs.map((text) => <span className="op-quote">{text}</span>)} />
        </div>
        <div className="foot">
          <button data-first onClick={onClose}>前の会話に戻る</button>
          <button className="main" onClick={() => (onClose(), void open(made.thread))}>続きの会話を開く</button>
        </div>
      </Dialog>
    );
  }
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
          <p>「{nameOf(talk)}」を止めて、{keep ? `同じ担当（${talk.actor?.name ?? "名前は取得できない"}）が` : "別の担当の"}新しい会話が続けます。会話の中身は渡しません。</p>
          {found.answering && <p className="stop">応答中です。止めるので、今の応答は途中で終わります。</p>}
          {background && <p className="bad">{background}。</p>}
          <Part title="続きの会話へ移るもの" all={[
            ...found.letters.map((one) => `終わっていない${LETTERS[one.kind] ?? "もの"}：${named(one.peer)}${one.mine ? "へ送った" : "から受けた"}`),
            "現在地（写す）",
            "「送ってよい先」（今の値を写す。後で前の会話を厳しくしても、続きの会話は変わらない）",
          ]} />
          <Part title="前の会話に残り、届かない入力" all={remaining.map((one) => <span className="op-quote">{one.body}</span>)} />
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

/** 続きの会話がある会話の上に出す帯。 */
export function Continued({ talk, turns }: { talk: Talk; turns: Turn[] }) {
  const { talks } = useView();
  const next = talk.continued_by;
  if (!next) return null;
  const left = staying(turns).length;
  return (
    <div className="banners">
      <div className="banner" role="status">
        <p>
          <strong>この会話の続きは「{nameOf(talks.find((one) => one.id === next))}」にあります</strong>
          {left > 0 && `残った入力 ${left}件は、続きの会話には届きません。要る文は、写して続きの会話に送ってください。`}
        </p>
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
