// pushの検査の設定。探す語、作者欄で許すアドレス、尋ねてよいホスト。緩める向きは、窓で確かめてから行う。
import { useState } from "react";

import { change } from "./api.ts";
import { Confirm, useList, useOp } from "./opsParts.tsx";
import { Pick } from "./parts.tsx";
import { time } from "./words.ts";

const WORDS = "/api/v1/scan-words";
const KINDS: Record<string, string> = { personal: "登録した語", video: "動画に由来する語" };

interface Word { id: string; word: string; kind: string; added_at: string }

export function Checks() {
  return (
    <>
      <h2>pushの検査</h2>
      <ScanWords />
      <Listed title="作者欄で許すメールアドレス" label="メールアドレス" path="/api/v1/allowed-addresses" list="addresses" field="address"
        ok="このアドレスを許す" loosens={(one) => `作者やコミッターが「${one}」のコミットは、このアドレスを理由に止めなくなります。`} />
      <Listed title="確認の前に、今の番号を尋ねてよいホスト" label="ホスト" path="/api/v1/push-hosts" list="hosts" field="host"
        ok="尋ねてよいことにする" loosens={(one) => `pushを確かめる前に、ACZが「${one}」へつなぎます。`} />
    </>
  );
}

function ScanWords() {
  const { found, failed, reload } = useList<{ words: Word[]; most: number }>(WORDS);
  const [kind, setKind] = useState("personal");
  const [text, setText] = useState("");
  const [asked, setAsked] = useState<Word | null>(null);
  const { busy, act, said } = useOp();
  const words = text.split("\n").map((one) => one.trim()).filter(Boolean);
  const add = () => act(async () => {
    await change("POST", WORDS, { words: words.map((word) => ({ kind, word })) });
    setText("");
    reload();
  });
  const called = (one: Word) => `${KINDS[one.kind] ?? one.kind}（${time(one.added_at)}に足した）`;
  return (
    <div className="card" role="group" aria-label="探す語">
      <b>探す語</b>
      <p className="muted">足した語は、伏せ字で出します。足すことと消すことだけができます。{found && `${found.words.length}件／${found.most}件まで`}</p>
      {failed && <p className="said" role="status">取得できない：{failed}</p>}
      {found?.words.map((one) => (
        <p key={one.id}>{one.word}　{called(one)} <button onClick={() => setAsked(one)}>消す…</button></p>
      ))}
      <Pick label="語の種類" value={kind} from={Object.keys(KINDS)} words={(name) => KINDS[name]} onPick={setKind} />
      <textarea aria-label="足す語（1行に1つ）" placeholder="足す語（1行に1つ）" value={text} onChange={(e) => setText(e.target.value)} />
      <button disabled={busy || !words.length} onClick={add}>語を足す</button>
      {said}
      {asked && (
        <Confirm title="探す語を消す" ok="この語を消す" onClose={() => (setAsked(null), reload())}
          onOk={() => change("POST", `${WORDS}/${asked.id}/remove`, {})}>
          <p>{called(asked)}を消します。</p>
          <p className="bad">この語を含むpushを、見つけなくなります。語は伏せてあるので、戻すには、もう一度書く必要があります。</p>
        </Confirm>
      )}
    </div>
  );
}

/** 足すと緩み、消すと厳しくなる一覧 */
function Listed({ title, label, path, list, field, ok, loosens }: {
  title: string; label: string; path: string; list: string; field: string; ok: string; loosens: (one: string) => string;
}) {
  const { found, failed, reload } = useList<Record<string, string[]>>(path);
  const [text, setText] = useState("");
  const [asked, setAsked] = useState("");
  const { busy, act, said } = useOp();
  const remove = (one: string) => act(async () => {
    await change("POST", `${path}/remove`, { [field]: one });
    reload();
  });
  return (
    <div className="card" role="group" aria-label={title}>
      <b>{title}</b>
      {failed && <p className="said" role="status">取得できない：{failed}</p>}
      {found?.[list].length === 0 && <p className="muted">ありません。</p>}
      {found?.[list].map((one) => <p key={one}>{one} <button disabled={busy} onClick={() => remove(one)}>消す</button></p>)}
      <form onSubmit={(e) => (e.preventDefault(), setAsked(text.trim()))}>
        <input aria-label={label} placeholder={label} value={text} onChange={(e) => setText(e.target.value)} />
        <button disabled={!text.trim()}>{label}を足す…</button>
      </form>
      {said}
      {asked && (
        <Confirm title={`${label}を足す`} ok={ok} onClose={() => (setAsked(""), reload())}
          onOk={async () => (await change("POST", path, { [field]: asked }), setText(""))}>
          <p>{loosens(asked)}</p>
        </Confirm>
      )}
    </div>
  );
}
