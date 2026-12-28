// 秘密を消す窓と、設定の画面の一覧（docs/DETAIL.md 11章「秘密を消す」「3製品から消す」、12章）。
// 消す文字列は、この窓の状態にだけ持つ。どこにも残さず、窓を閉じるか、消し始めたら捨てる。
import { useEffect, useState, useSyncExternalStore } from "react";

import { Refused, ask, newOperation, settle } from "./api.ts";
import { isAccepted } from "./erasing.ts";
import { useView } from "./live.ts";
import { Confirm, OpDialog, Part, useList, useOp } from "./opsParts.tsx";
import { visible } from "./permit.ts";
import {
  ALWAYS_LEFT, PRODUCTS, clean, counted, fieldWords, guardWords, isClosed, leftWords, listed, longWords, missed, missedWords, needs, nothing, placeWords, ready,
  resumeNote, sideHead, stateWords, verdict, type Erasure, type Extra, type Looked, type Product, type Side, type Warning,
} from "./wiping.ts";
import { nameOf, time } from "./words.ts";

/** 開いている窓。`of` は、続ける消去 */
let asked: { of: string | null; at: number } | null = null;
let opened = 0;
const watching = new Set<() => void>();
function show(next: typeof asked) {
  asked = next;
  watching.forEach((tell) => tell());
}
export const openWipe = (of: string | null = null) => show({ of, at: ++opened });

export function WipeDialog() {
  const now = useSyncExternalStore((tell) => (watching.add(tell), () => void watching.delete(tell)), () => asked);
  return now && <Wipe key={now.at} of={now.of} onClose={() => show(null)} />;
}

function useErasures() {
  const { wipes } = useView();
  return useList<{ erasures: Erasure[] }>("/api/v1/erasures", wipes);
}

function useNamed() {
  const { talks } = useView();
  return (id: string) => `「${visible(nameOf(talks.find((one) => one.id === id)))}」`;
}

const SHOWN = 30;
/** 長い並びは、初めの分と、残りの数 */
function Lines({ all }: { all: string[] }) {
  if (!all.length) return null;
  return (
    <ul>
      {all.slice(0, SHOWN).map((one, n) => <li key={n}>{one}</li>)}
      {all.length > SHOWN && <li>ほか{all.length - SHOWN}件</li>}
    </ul>
  );
}

const warned = (all: Warning[], named: (id: string) => string) => [...new Set(all
  .filter((one) => one.code !== "revoke_secret")
  .map((one) => `${visible(one.message)}${one.ref ? `（${placeWords(one.ref, named)}）` : ""}`))];

/** 製品ごとの様子。終わったと言えないものは、色を変える。`named` を渡すと、製品の知らせも出す */
function Sides({ erasure, named }: { erasure: Erasure; named?: (id: string) => string }) {
  return (
    <ul>
      {erasure.products.map((one) => (
        <li key={one.product}>
          <b>{PRODUCTS[one.product]}</b>：<span className={clean(one) ? undefined : "bad"}>{stateWords(one, erasure.now)}</span>
          {erasure.now === one.product && one.state !== "done" && erasure.now_seconds != null && <Spent key={`${erasure.op}:${one.product}`} product={one.product} seconds={erasure.now_seconds} />}
          {one.result?.why && <span className="muted">　{visible(one.result.why)}</span>}
          {one.state === "pending" && <Lines all={(one.result?.remaining ?? []).map(visible)} />}
          {named && <Lines all={warned(one.result?.warnings ?? [], named)} />}
        </li>
      ))}
    </ul>
  );
}

/** 経った時間。読んだ時点の秒数から、画面で数え続ける */
function Spent({ product, seconds }: { product: Product; seconds: number }) {
  const [since] = useState(() => Date.now() - seconds * 1000);
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const each = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(each);
  }, []);
  return <span className="muted">　{longWords(product, Math.max(seconds, Math.floor((now - since) / 1000)))}</span>;
}

/** 設定の画面の入り口と、終わっていない消去 */
export function Wipes() {
  const { found, failed, reload } = useErasures();
  const [closing, setClosing] = useState<string | null>(null);
  const unfinished = found?.erasures.filter(listed) ?? [];
  const ending = unfinished.find((one) => one.op === closing);
  return (
    <>
      <h2>秘密を消す</h2>
      <p>会話などに貼ってしまった鍵などを、WMH、KBP、ACZから消します。</p>
      <button onClick={() => openWipe()}>秘密を消す…</button>
      {failed && <p className="said" role="status">消去の一覧は取得できない：{failed}</p>}
      {unfinished.map((one) => (
        <div className="card" key={one.op} aria-label="終わっていない消去">
          <b>終わっていない消去</b>　<span className="muted">{time(one.at)}　わけ：{visible(one.reason)}</span>
          <Sides erasure={one} />
          <button onClick={() => openWipe(one.op)}>
            {one.now || one.products.every((side) => side.state === "done") ? "様子を見る" : "続きを消す…"}
          </button>
          <button disabled={one.now !== null} onClick={() => setClosing(one.op)}>一覧から閉じる…</button>
        </div>
      ))}
      {ending && <Closing erasure={ending} onDone={reload} onClose={() => setClosing(null)} />}
    </>
  );
}

/** 終わらない消去を閉じる。何が残るかを、もう一度示す */
function Closing({ erasure, onDone, onClose }: { erasure: Erasure; onDone: () => Promise<unknown>; onClose: () => void }) {
  const named = useNamed();
  return (
    <Confirm title="この消去を閉じますか" ok="残っていると知って閉じる" onClose={onClose}
      onOk={() => settle(`/api/v1/erasures/${erasure.op}/close`, {}).then(onDone)}>
      <Revoke />
      <p><strong>残っているかもしれないことを知って、閉じます。</strong>消した扱いにはなりません。設定の一覧と、起動したときの知らせに、出なくなります。</p>
      <p className="muted">{time(erasure.at)}に始めた消去。わけ：{visible(erasure.reason)}</p>
      <Sides erasure={erasure} named={named} />
      <Leftovers sides={erasure.products.map((one) => ({ outside: one.result?.outside }))} named={named} />
    </Confirm>
  );
}

const Revoke = () => (
  <p className="warn"><strong>AIに送った分は消せません。鍵やパスワードなら、発行した側で無効にしてください。</strong></p>
);

/** 伏せたまま複数行を扱えるブラウザか。扱えなければ、伏せる間は1行の欄にする */
const VEILS = CSS.supports("-webkit-text-security", "disc");

function Word({ value, onChange, disabled }: { value: string; onChange: (value: string) => void; disabled: boolean }) {
  const [shown, setShown] = useState(false);
  const field = {
    value, disabled, "aria-label": "消す文字列", autoComplete: "off", spellCheck: false, autoCapitalize: "off", autoCorrect: "off",
    onChange: (e: { target: { value: string } }) => onChange(e.target.value),
  };
  return (
    <>
      <label className="wipe-word">消す文字列
        {shown || VEILS ? <textarea rows={2} className={shown ? undefined : "wipe-veiled"} {...field} /> : <input type="password" {...field} />}
      </label>
      <label><input type="checkbox" checked={shown} onChange={(e) => setShown(e.target.checked)} />文字列を表示する</label>
    </>
  );
}

function Wipe({ of, onClose }: { of: string | null; onClose: () => void }) {
  const list = useErasures();
  const named = useNamed();
  const { busy, act, said } = useOp();
  const [word, setWord] = useState("");
  /** 見たものと、消すときの操作ID */
  const [seen, setSeen] = useState<{ look: Looked; op: string } | null>(null);
  const [ticked, setTicked] = useState<Record<string, string | undefined>>({});
  const [counts, setCounts] = useState<Partial<Record<Product, string>>>({});
  const [picked, setPicked] = useState<string[]>([]);
  const [refused, setRefused] = useState<string[]>([]);
  const [reason, setReason] = useState("");
  const [erasing, setErasing] = useState(false);
  const [closing, setClosing] = useState(false);
  const [started, setStarted] = useState<Erasure | null>(null);

  const op = started?.op ?? of;
  const row = list.found?.erasures.find((one) => one.op === op) ?? started ?? undefined;
  const following = started !== null
    || (row !== undefined && (row.now !== null || isClosed(row) || row.products.every((side) => side.state === "done")));
  const forget = () => (setSeen(null), setTicked({}), setCounts({}), setPicked([]), setRefused([]));
  // 進みを見始めたら、入力の形には戻らない。返事を聞けないまま始まっていても、入れた値は捨てる
  useEffect(() => {
    if (!following || !row) return;
    setStarted(row);
    setWord("");
    forget();
  }, [following]);
  if (following && row) return <Following erasure={row} onClose={onClose} />;

  const before = of ? row?.products : undefined;
  const look = () => act(async () => {
    forget();
    const found = await ask<Looked>("POST", "/api/v1/erasures/look", of ? { word, of } : { word });
    setSeen({ look: found, op: of ?? newOperation() });
  });
  const erase = () => act(async () => {
    setErasing(true);
    const body = { word, seen: seen!.look.seen, accept: needs(seen!.look, refused, before).map((one) => one.word), attachments: picked };
    // 同じ操作IDで送り直すので、返事がなくても、二度は始まらない
    const done = of
      ? await settle<Erasure>(`/api/v1/erasures/${of}/resume`, body)
      : await settle<Erasure>("/api/v1/erasures", { ...body, operation: seen!.op, reason: reason.trim() });
    setWord("");
    forget();
    await list.reload();
    setStarted(done);
  }, (error) => {
    if (!(error instanceof Refused)) return undefined;
    if (error.needs.length) {
      setRefused((all) => [...all, ...error.needs]);
      return error.message;
    }
    if (error.code !== "conflict") return undefined;
    forget();
    return `${error.message}。もう一度「探す」を押してください`;
  });
  const able = seen && ready(seen.look, before, { ticked, counts, reason, refused, picked });
  return (
    <OpDialog title="秘密を消す" onClose={onClose} said={said} cancel={busy && erasing ? "閉じる（消す操作は続く）" : "やめる"}
      ok={seen && <button className="danger" disabled={busy || !able} onClick={erase}>{of ? "続きを消す" : "消す"}</button>}>
      <Revoke />
      {of && !row && <p className="muted">{list.failed ? `取得できない：${list.failed}` : list.found ? "その消去はない" : "確かめています。"}</p>}
      {of && row && (
        <>
          <p>{time(row.at)}に始めた消去（わけ：{visible(row.reason)}）の続きです。文字列は残していないので、もう一度入れてください。</p>
          <Sides erasure={row} />
        </>
      )}
      <Word value={word} disabled={busy} onChange={(next) => (setWord(next), forget())} />
      <p><button disabled={busy || !word || (!!of && !row)} onClick={look}>探す</button></p>
      {busy && !seen && !erasing && <p className="muted" role="status">WMH、KBP、ACZを探しています。</p>}
      {seen && (
        <>
          {verdict(seen.look).map((one) => <p key={one}><strong>{one}</strong></p>)}
          {nothing(seen.look, before, picked) && <p>消すものがありません。</p>}
          {seen.look.products.map((one) => <Found key={one.product} side={one} named={named} />)}
          {/* 本当に消えているなら、続けずに閉じられる */}
          {row && seen.look.products.some((one) => missed(one)) && (
            <p>消えていると分かっているなら、この消去を一覧から閉じる。<button onClick={() => setClosing(true)}>一覧から閉じる…</button></p>
          )}
          {row && closing && <Closing erasure={row} onDone={list.reload} onClose={() => setClosing(false)} />}
          {/* 前に示して、今の返事にない所も落とさない */}
          <Leftovers named={named} sides={[
            ...seen.look.products,
            ...(before ?? []).map((one) => ({ outside: one.result?.outside?.filter((place) => place.earlier) })),
          ]} />
          {seen.look.guards.length > 0 && (
            <Part title="消すと変わる守り"
              all={seen.look.guards.map((one) => <span className={one.loosens ? "bad" : undefined}>{guardWords(one)}</span>)} />
          )}
          {seen.look.attachments.length > 0 && (
            <Attachments all={seen.look.attachments} named={named} picked={picked} onPick={setPicked} disabled={busy} />
          )}
          {counted(seen.look, before).length > 0 && (
            <fieldset className="op-part">
              <legend>短い文字列なので、関係のない文章も消えます。消える件数を、上で確かめて入れてください</legend>
              {counted(seen.look, before).map((one) => (
                <label key={one.product}>{PRODUCTS[one.product]}で消える件数
                  <input aria-label={`${PRODUCTS[one.product]}で消える件数`} inputMode="numeric" autoComplete="off" size={6} disabled={busy} value={counts[one.product] ?? ""}
                    onChange={(e) => setCounts({ ...counts, [one.product]: e.target.value })} />
                </label>
              ))}
            </fieldset>
          )}
          {needs(seen.look, refused, before).length > 0 && (
            <fieldset className="op-part">
              <legend>消すには、次の承知が要ります</legend>
              {needs(seen.look, refused, before).map((one) => (
                <label key={one.word}>
                  <input type="checkbox" disabled={busy} checked={isAccepted(one, ticked)}
                    onChange={(e) => setTicked({ ...ticked, [one.word]: e.target.checked ? one.of : undefined })} />
                  {one.text}
                  {one.why && <span className="muted">　わけ：{visible(one.why)}</span>}
                </label>
              ))}
            </fieldset>
          )}
          {!of && (
            <label className="wipe-reason">わけ（WMHとKBPにも渡って残ります。消す文字列や、その一部は書けません）
              <input aria-label="わけ" maxLength={240} autoComplete="off" disabled={busy} value={reason} onChange={(e) => setReason(e.target.value)} />
            </label>
          )}
        </>
      )}
    </OpDialog>
  );
}

/** 一つの製品で見つけた所。件数は、製品の中だけで出す */
function Found({ side, named }: { side: Side; named: (id: string) => string }) {
  const was = side.before;
  return (
    <section className="op-part" aria-label={`${PRODUCTS[side.product]}で見つけた所`}>
      <h3>{PRODUCTS[side.product]}：{sideHead(side)}</h3>
      {was && (
        <p className="muted">
          初めに見せた件数：{was.shown === null ? "分からない" : `${was.shown}件`}。前の様子：{stateWords(was, null)}
          {resumeNote(was) && `（${resumeNote(was)}）`}
        </p>
      )}
      {missed(side) && <p className="bad">{missedWords(side)}この製品は、消さない。</p>}
      <Lines all={(side.found ?? []).map((one) => `${placeWords(one.ref, named)}・${fieldWords(one.field)} ${one.count}件`)} />
      {!!side.remaining?.length && <><p>残っている所</p><Lines all={side.remaining.map(visible)} /></>}
      <Lines all={warned(side.warnings ?? [], named)} />
    </section>
  );
}

function Leftovers({ sides, named }: { sides: { outside?: Side["outside"] }[]; named: (id: string) => string }) {
  const { together, stays } = leftWords(sides.flatMap((one) => one.outside ?? []), named);
  return (
    <>
      {together.length > 0 && <Part title="一緒に消えるもの（つないだ製品の中）" all={together} />}
      <Part title="消えずに残るもの" all={[...stays, ALWAYS_LEFT]} />
    </>
  );
}

function Attachments({ all, named, picked, onPick, disabled }: {
  all: Extra[]; named: (id: string) => string; picked: string[]; onPick: (picked: string[]) => void; disabled: boolean;
}) {
  return (
    <fieldset className="op-part">
      <legend>文章ではない添付（中の文字列だけは消せないので、ファイルごと消すものを選びます）</legend>
      {all.map((one) => (
        <label key={one.id}>
          <input type="checkbox" disabled={disabled} checked={picked.includes(one.id)}
            onChange={(e) => onPick(e.target.checked ? [...picked, one.id] : picked.filter((id) => id !== one.id))} />
          {one.name ? visible(one.name) : "名前を示せない添付"}{one.thread && `（${named(one.thread)}）`}
          {one.found ? <span className="bad">　文字列が、そのまま入っている</span> : <span className="muted">　中は調べられない</span>}
        </label>
      ))}
    </fieldset>
  );
}

/** 消し始めた後。閉じても続く */
function Following({ erasure, onClose }: { erasure: Erasure; onClose: () => void }) {
  const named = useNamed();
  const running = erasure.now !== null;
  const results = erasure.products.map((one) => one.result);
  return (
    <OpDialog title="秘密を消す" onClose={onClose} cancel="閉じる">
      <Revoke />
      <p role="status">
        {running ? "消しています。WMH、KBP、ACZの順に消すので、会話から消えるのは最後です。この窓を閉じても、続きます。"
          : erasure.products.every(clean) ? "消し終えました。"
          : isClosed(erasure) ? "閉じた消去です。残っているかもしれない所があります。"
          : "済んでいない製品があります。設定の「秘密を消す」に残ります。"}
      </p>
      {!running && listed(erasure) && erasure.products.some((one) => one.state === "done" && !clean(one)) && (
        <p className="bad">また書かれた所や、確かめられない所は、続きでは消せません。もう一度「秘密を消す…」で探してください。</p>
      )}
      <Sides erasure={erasure} named={running ? undefined : named} />
      {!running && (
        <>
          <Leftovers sides={results.map((one) => ({ outside: one?.outside }))} named={named} />
        </>
      )}
    </OpDialog>
  );
}
