// 送らない場所の一覧と、足す・直す・外すの窓。変える前に、重なる会話と、読めるようになるものを出す。
import { useEffect, useState } from "react";

import { ask, change } from "./api.ts";
import { useView } from "./live.ts";
import { type Value, deniedFor, tighten, withDenied } from "./ops.ts";
import { OpDialog, Part, useLook, useOp } from "./opsParts.tsx";
import { nameOf, providerName } from "./words.ts";

const AT = "/api/v1/path-rules";
/** 規則がないときの値 */
const OPEN: Value = { all: "allow" };

interface Rule { path: string; ai: Value }
interface Near { id: string; title: string | null; provider: string | null; own: Value }
/** `inside` は作業フォルダが場所の中にある会話、`around` は作業フォルダが場所を中に含む会話 */
interface Around { path: string; rule: Rule | null; above: Rule[]; inside: Near[]; around: Near[] }
interface Open { path: string; remove?: boolean }

const names = (all: string[]) => all.map(providerName).join("、");

export function ClosedPlaces() {
  const { server } = useView();
  const [rules, setRules] = useState<Rule[]>();
  const [failed, setFailed] = useState("");
  const [again, setAgain] = useState(0);
  const [path, setPath] = useState("");
  const [open, setOpen] = useState<Open | null>(null);
  // ほかの画面で変えると、設定の知らせで `server` が読み直される
  useEffect(() => {
    let gone = false;
    ask<{ rules: Rule[] }>("GET", AT).then(
      (found) => gone || (setRules(found.rules), setFailed("")),
      (error: Error) => gone || setFailed(error.message),
    );
    return () => void (gone = true);
  }, [server, again]);
  const providers = server?.providers ?? [];
  const close = (saved: boolean) => {
    setOpen(null);
    if (saved) (setPath(""), setAgain(again + 1));
  };
  return (
    <>
      <h2>送らない場所</h2>
      <p>この場所の中身は、選んだプロバイダへ送りません。そのプロバイダのエージェントが道具で読もうとすると、断ります。</p>
      {failed && <p className="said" role="status">取得できない：{failed}</p>}
      {rules?.length === 0 && <p className="muted">まだありません。</p>}
      {rules?.map((rule) => (
        <div className="card" key={rule.path} role="group" aria-label={rule.path}>
          <b>{rule.path}</b>
          <p className="muted">送らない先：{names(providers.filter((one) => deniedFor(rule.ai, one)))}</p>
          <button onClick={() => setOpen({ path: rule.path })}>直す</button>
          <button onClick={() => setOpen({ path: rule.path, remove: true })}>外す</button>
        </div>
      ))}
      <form className="card" onSubmit={(e) => (e.preventDefault(), setOpen({ path: path.trim() }))}>
        <input aria-label="送らない場所" placeholder="フォルダかファイルの、絶対の場所" value={path} onChange={(e) => setPath(e.target.value)} />
        <button disabled={!path.trim()}>送らない場所を足す…</button>
      </form>
      {open && <PlaceDialog {...open} providers={providers} onClose={close} />}
    </>
  );
}

function PlaceDialog({ path, remove, providers, onClose }: Open & { providers: string[]; onClose: (saved: boolean) => void }) {
  const { found, failed, reload } = useLook<Around>(`${AT}/near?path=${encodeURIComponent(path)}`);
  const { busy, act, said, clear } = useOp();
  /** 送らない先。触るまでは、今の規則のまま */
  const [picked, setPicked] = useState<string[] | null>(null);
  const now = found?.rule?.ai ?? OPEN;
  const denied = remove ? [] : (picked ?? providers.filter((one) => deniedFor(now, one)));
  const ai = withDenied(now, providers, denied);
  const loosened = providers.filter((one) => deniedFor(now, one) && !denied.includes(one));
  const tightened = providers.filter((one) => !deniedFor(now, one) && denied.includes(one));
  const kept = loosened.filter((one) => found?.above.some((rule) => deniedFor(rule.ai, one)));
  const readable = loosened.filter((one) => !kept.includes(one));
  const gone = remove && found && !found.rule;
  const ready = !!found && (remove ? !!found.rule : denied.length > 0 && (loosened.length > 0 || tightened.length > 0));
  const save = () => act(async () => {
    if (remove) await change("POST", `${AT}/remove`, { path: found!.path, seen: now });
    else await change("PUT", AT, { path: found!.path, ai, seen: found!.rule?.ai ?? null });
    onClose(true);
  });
  const again = () => (clear(), setPicked(null), reload());
  const title = remove ? "送らない場所を外す" : found?.rule ? "送らない場所を直す" : "送らない場所を足す";
  const button = remove ? "外す" : loosened.length ? "緩めて変える" : found?.rule ? "厳しくして変える" : "送らない場所にする";
  const talks = (all: Near[]) => all.map((talk) => <Overlapping key={talk.id} talk={talk} ai={remove ? null : ai} reload={reload} />);
  return (
    <OpDialog title={title} onClose={() => onClose(false)} said={said}
      more={(failed || said) && <button onClick={again}>読み直す</button>}
      ok={found && <button className="main" disabled={busy || !ready} onClick={save}>{button}</button>}>
      {!found && !failed && <p className="muted">確かめています。</p>}
      {failed && <p className="said" role="status">確かめられない：{failed}</p>}
      {found && (
        <>
          <p><b>{found.path}</b></p>
          {gone && <p>この場所の規則は、もうありません。</p>}
          {!remove && (
            <>
              <p>送らないプロバイダに、印を付けます。</p>
              <ul className="op-pick">
                {providers.map((one) => (
                  <li key={one}>
                    <label>
                      <input type="checkbox" checked={denied.includes(one)}
                        onChange={(e) => setPicked(e.target.checked ? [...denied, one] : denied.filter((other) => other !== one))} />
                      {providerName(one)}に送らない
                    </label>
                  </li>
                ))}
              </ul>
              {found.rule && denied.length === 0 && <p>送らない先がなければ、「外す」で外します。</p>}
            </>
          )}
          {tightened.length > 0 && (
            <div className="op-part">
              <p>次の道具の呼び出しから効きます。{!found.rule && <span className="bad">登録する前に読んだ分には、効きません。</span>}</p>
              <p>作業フォルダがこの場所の中にある会話は、今のプロバイダに送れなくなれば、道具を使わなくても、次の応答の前に止まります。</p>
              {denied.includes("agy") && found.around.length > 0 && <p className="bad">agyは、作業フォルダの中は尋ねずに読むので、止められません。読んだ後は、次の送信の前に止まります。</p>}
            </div>
          )}
          {loosened.length > 0 && (
            <div className="op-part">
              {readable.length > 0 && <p className="bad">次の道具の呼び出しから、{names(readable)}がこの場所の中身を読めるようになります。</p>}
              {kept.length > 0 && <p>{names(kept)}は、上の場所の規則が残るので、読めないままです。</p>}
              <p>もう読んだ会話の値は、緩みません。作業ツリーを作るときに写した規則は別の行なので、残ります。</p>
            </div>
          )}
          {found.above.length > 0 && <Part title="上に重なる規則（残る）" all={found.above.map((rule) => `${rule.path}　送らない先：${names(providers.filter((one) => deniedFor(rule.ai, one)))}`)} />}
          <Part title="場所を含む（作業フォルダの中に、この場所がある会話）" all={talks(found.around)} />
          <Part title="場所の中にある（作業フォルダが、この場所の中の会話）" all={talks(found.inside)} />
        </>
      )}
    </OpDialog>
  );
}

/** 重なる会話。場所の値より緩ければ、同じだけ厳しくできる */
function Overlapping({ talk, ai, reload }: { talk: Near; ai: Value | null; reload: () => void }) {
  const { busy, act, said } = useOp();
  const short = ai && tighten(talk.own, ai);
  const save = () => act(async () => {
    await change("PUT", `/api/v1/threads/${talk.id}/value`, { ai: short, seen: talk.own });
    reload();
  });
  return (
    <>
      「{nameOf(talk)}」（{providerName(talk.provider ?? "")}）
      {short && <button disabled={busy} onClick={save}>この会話の「送ってよい先」も、同じだけ厳しくする</button>}
      {short && talk.provider && deniedFor(short, talk.provider) && <span className="bad">今のプロバイダにも送れなくなります。</span>}
      {said}
    </>
  );
}
