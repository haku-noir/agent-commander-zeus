// 渡してよい鍵（エージェントに渡す環境変数）と、控え。
import { useState } from "react";

import { change } from "./api.ts";
import { reread } from "./live.ts";
import { Confirm, useList, useOp } from "./opsParts.tsx";
import type { Server } from "./types.ts";
import { lackWords, productName, time } from "./words.ts";

const WHY: Record<string, string> = {
  not_listed: "渡す一覧にない", secret_name: "名前が鍵らしい", secret_value: "値に鍵か合言葉がある", ours: "ACZが決めて渡す", unreadable: "文字として読めない",
};

export function PassNames({ server }: { server: Server }) {
  /** `seen` は、窓を開いたときに見ていた名前 */
  const [asked, setAsked] = useState<{ name: string; why: string; seen: string[] } | null>(null);
  const { busy, act, said } = useOp();
  const pass = (seen: string[], pass_names: string[]) => change("PATCH", "/api/v1/settings", { pass_names, seen: { pass_names: seen } }).then(reread.server);
  return (
    <>
      <h2>渡してよい鍵</h2>
      <p>エージェントには、決めた環境変数だけを渡します。足した名前は、鍵でも渡します。</p>
      {server.pass_names.map((name) => (
        <p key={name} role="group" aria-label={name}>
          {name}（足して渡している） <button disabled={busy} onClick={() => act(() => pass(server.pass_names, server.pass_names.filter((one) => one !== name)))}>渡すのをやめる</button>
        </p>
      ))}
      {said}
      <details>
        <summary>エージェントに渡していない環境変数　{server.withheld.length}件</summary>
        {server.withheld.map(({ name, why }) => (
          <p className="muted" key={name} role="group" aria-label={name}>
            {name}（{WHY[why] ?? why}） {why !== "ours" && why !== "unreadable" && <button onClick={() => setAsked({ name, why, seen: server.pass_names })}>渡す…</button>}
          </p>
        ))}
      </details>
      {asked && (
        <Confirm title="環境変数を渡す" ok="この名前を渡す" onClose={() => setAsked(null)} onOk={() => pass(asked.seen, [...asked.seen, asked.name])}>
          <p>エージェントが「{asked.name}」の値を読めるようになります。値は、プロバイダへ送られることがあります。続いている会話にも、次の応答から渡ります。</p>
          {asked.why !== "not_listed" && <p className="bad">{WHY[asked.why]}ので、渡していなかったものです。</p>}
        </Confirm>
      )}
    </>
  );
}

const FAILED: Record<string, string> = {
  no_space: "空きがない", cannot_read: "読めない", cannot_write: "書けない", damaged: "DBが壊れている", busy: "ほかで使われている", internal: "中の誤り",
};

interface Status {
  last: string | null; failed: string | null; unusable: number; broken: number;
  products: { product: string; last: string | null; failed: string | null }[];
}

export function Backups() {
  const { found, failed, reload } = useList<Status>("/api/v1/backups");
  const { busy, act, said } = useOp();
  const take = () => act(async () => {
    await change("POST", "/api/v1/backups", {});
    reload();
  });
  return (
    <>
      <h2>控え</h2>
      {failed && <p className="said" role="status">取得できない：{failed}</p>}
      {found && <p>最後に作れた時刻：{found.last ? time(found.last) : "まだない"}</p>}
      {found?.failed && <p className="warn">今日の分が作れていません（{FAILED[found.failed] ?? found.failed}）。</p>}
      {found?.products.map((one) => (
        <p key={one.product} className={one.failed ? "warn" : undefined}>
          {productName(one.product)}：{one.last ? time(one.last) : "まだない"}{one.failed && `。今日の分は取れていません（${lackWords(one.failed)}）`}
        </p>
      ))}
      {!!found?.unusable && <p className="warn">使えない控えが{found.unusable}件あります。</p>}
      {!!found?.broken && <p className="warn">壊れて移したDBが{found.broken}件あります。</p>}
      <button disabled={busy} onClick={take}>今すぐ控えを取る</button>
      {said}
    </>
  );
}
