// 覚えたブラウザの一覧と削除、別の端末を足す番号。
import { useEffect, useState } from "react";

import { ask, change } from "./api.ts";
import { useView } from "./live.ts";
import { Confirm, useList, useOp } from "./opsParts.tsx";
import type { Server } from "./types.ts";
import { time } from "./words.ts";

interface Row { id: string; name: string; added_at: string; last_used_at: string; me: boolean }
type Numbered = { state: "waiting"; seconds: number } | { state: "used"; name: string } | { state: "burned" } | { state: "expired" };
interface All { browsers: Row[]; number: Numbered | null }
interface Issued { number: string; seconds: number; url: string }

export function Browsers({ server }: { server: Server }) {
  const { devices } = useView();
  const { found, failed, reload } = useList<All>("/api/v1/browsers", devices);
  /** 番号は、出したときの返事でしか分からない */
  const [issued, setIssued] = useState<Issued | null>(null);
  const [removing, setRemoving] = useState<Row | null>(null);
  const { busy, act, said } = useOp();
  const issue = () => act(async () => {
    const got = await ask<Issued>("POST", "/api/v1/browser-numbers", {});
    await reload();
    setIssued(got);
  });
  // 時間切れは、知らせが来ないので、時間が過ぎたら読み直す
  useEffect(() => {
    if (!issued) return;
    const late = setTimeout(() => void reload(), issued.seconds * 1000 + 500);
    return () => clearTimeout(late);
  }, [issued]);
  const state = found?.number;
  return (
    <>
      <h2>覚えたブラウザ</h2>
      {failed && <p className="said" role="status">取得できない：{failed}</p>}
      {found?.browsers.map((one) => (
        <p key={one.id} role="group" aria-label={one.me ? "このブラウザ" : one.name}>
          <b>{one.name}</b>{one.me && "（このブラウザ）"}{" "}
          <span className="muted">足した {time(one.added_at)}・最後に使った {time(one.last_used_at)}</span>{" "}
          <button onClick={() => setRemoving(one)}>外す…</button>
        </p>
      ))}
      {server.remote
        ? <button disabled={busy} onClick={issue}>端末を足す</button>
        : <p className="muted">Tailscaleの口がないので、別の端末からは届きません（acz.toml の [remote] を書くと開きます）。</p>}
      {said}
      {state?.state === "waiting" && (issued ? (
        <div className="card" role="group" aria-label="足すための番号">
          <p>新しい端末で <code>{issued.url}</code> を開き、次の番号を入れます。</p>
          <p className="number">{issued.number}</p>
          <p className="muted">2分で使えなくなります。使えるのは1回だけです。</p>
        </div>
      ) : <p className="muted">番号を出しています。番号はもう表示できないので、要るときは出し直します。</p>)}
      {state?.state === "used" && <p role="status">「{state.name}」が加わりました。</p>}
      {state?.state === "burned" && <p className="warn">間違いが5回あったので、使えなくしました。</p>}
      {state?.state === "expired" && <p className="muted">番号は、時間が切れて使えなくなりました。</p>}
      {removing && <Remove one={removing} last={found?.browsers.length === 1} onClose={() => setRemoving(null)} reload={reload} />}
    </>
  );
}

function Remove({ one, last, onClose, reload }: { one: Row; last: boolean; onClose: () => void; reload: () => Promise<void> }) {
  const remove = async () => {
    await change("POST", `/api/v1/browsers/${one.id}/remove`, {});
    // 自分を外したら、知らせの接続が切れて、開き方の画面になる
    if (!one.me) await reload();
  };
  return (
    <Confirm title="ブラウザを外す" ok="このブラウザを外す" onClose={onClose} onOk={remove}>
      <p>「{one.name}」は、すぐ使えなくなります。開いている画面も切れ、そのブラウザが出した番号も使えなくなります。</p>
      {one.me && <p className="bad">今この画面を開いているブラウザです。外すと、この画面も使えなくなります。</p>}
      {(one.me || last) && <p className="bad">もう一度開くには、端末で <code>acz open</code> を実行します{last ? "（覚えたブラウザがなくなります）" : ""}。</p>}
    </Confirm>
  );
}
