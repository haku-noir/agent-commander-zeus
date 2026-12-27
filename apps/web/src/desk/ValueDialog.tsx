// 会話を「送ってよい先」を変える窓。変える前に、何がどこへ送れるようになるか、送れなくなるかを出す。
import { useState } from "react";

import { change } from "./api.ts";
import { useView } from "./live.ts";
import { type Value, deniedFor, staying, withDenied } from "./ops.ts";
import { OpDialog, useLook, useOp } from "./opsParts.tsx";
import type { Talk } from "./types.ts";
import { nameOf, providerName } from "./words.ts";

interface Shown { own: Value; whole: Value; others: Value }

export function ValueDialog({ talk, onClose }: { talk: Talk; onClose: () => void }) {
  const { server, turns, older } = useView();
  const path = `/api/v1/threads/${talk.id}/value`;
  const { found, failed, reload } = useLook<Shown>(path);
  const { busy, act, said, clear } = useOp();
  /** 印を外したプロバイダ。触るまでは、今の値のまま */
  const [picked, setPicked] = useState<string[] | null>(null);
  const providers = server?.providers ?? [];
  const denied = picked ?? (found ? providers.filter((one) => deniedFor(found.own, one)) : []);
  const loosened = found ? providers.filter((one) => deniedFor(found.own, one) && !denied.includes(one)) : [];
  const opened = loosened.filter((one) => !deniedFor(found!.others, one));
  const still = found ? providers.filter((one) => !denied.includes(one) && deniedFor(found.others, one)) : [];
  const tightened = found ? providers.filter((one) => !deniedFor(found.own, one) && denied.includes(one)) : [];
  const names = (all: string[]) => all.map(providerName).join("、");
  const answered = turns.filter((turn) => turn.state !== "waiting" && !turn.undone).length;
  const waiting = staying(turns).length;
  const content = `${older.turns ? "全部の応答（古い分を含む）" : `応答${answered}件`}と、待っている入力${waiting}件`;
  const changed = loosened.length > 0 || tightened.length > 0;
  const save = () => act(async () => {
    await change("PUT", path, { ai: withDenied(found!.own, providers, denied), seen: found!.own });
    onClose();
  });
  const again = () => (clear(), setPicked(null), reload());
  return (
    <OpDialog title="この会話を送ってよい先" onClose={onClose} said={said}
      more={(failed || said) && <button onClick={again}>読み直す</button>}
      ok={found && <button className="main" disabled={busy || !changed} onClick={save}>{loosened.length ? "緩めて変える" : "厳しくして変える"}</button>}>
      {!found && !failed && <p className="muted">確かめています。</p>}
      {failed && <p className="said" role="status">確かめられない：{failed}</p>}
      {found && (
        <>
          <p>「{nameOf(talk)}」の中身を送ってよいプロバイダに、印を付けます。</p>
          <ul className="op-pick">
            {providers.map((one) => (
              <li key={one}>
                <label>
                  <input type="checkbox" checked={!denied.includes(one)}
                    onChange={(e) => setPicked(e.target.checked ? denied.filter((other) => other !== one) : [...denied, one])} />
                  {providerName(one)}
                  {deniedFor(found.others, one) && <span className="muted">（読んだ内容のために、ここで印を付けても送れない）</span>}
                </label>
              </li>
            ))}
          </ul>
          {opened.length > 0 && (
            <div className="op-part">
              <p className="bad">この会話の中身（{content}）が、次の応答から{names(opened)}にも送れるようになります。</p>
              <p>読んだものの値より緩くはなりません。もう渡した先の会話は、緩みません。</p>
            </div>
          )}
          {loosened.some((one) => still.includes(one)) && <p>{names(loosened.filter((one) => still.includes(one)))}には、読んだ内容のために、緩めても送れないままです。</p>}
          {tightened.length > 0 && (
            <div className="op-part">
              <p>厳しくすると、この会話から渡した先（依頼、返信、開いた参照）にも、すぐ伝わります。</p>
              {talk.provider && tightened.includes(talk.provider) && <p className="bad">今のプロバイダ（{providerName(talk.provider)}）にも送れなくなり、次の応答の前に止まります。</p>}
            </div>
          )}
        </>
      )}
    </OpDialog>
  );
}
