// 初めの設定の5：プロバイダのCLIを見つけ、版とログインを示す。AIは呼ばない。初めに使うものを、役割に入れる。
import { useState } from "react";

import { change } from "../api.ts";
import { reread, useView } from "../live.ts";
import { useLook } from "../opsParts.tsx";
import { useAct } from "../parts.tsx";
import { providerName } from "../words.ts";

interface Cli { name: string; found: boolean; version: string | null; login: "done" | "missing" | "unknown"; why: string | null }

const LOGIN: Record<string, string> = { claude: "claude auth login", codex: "codex login", agy: "agy login" };

export function Providers() {
  const { found, failed, reload } = useLook<{ providers: Cli[] }>("/api/v1/providers");
  const { server, profiles } = useView();
  const [picked, setPicked] = useState("");
  const { busy, act, said } = useAct();
  const usable = found?.providers.filter((one) => one.found) ?? [];
  const roles = profiles.filter((one) => !one.archived);
  const chosen = picked || roles[0]?.run.provider || "";
  const set = () => act(async () => {
    for (const { id, name, instructions, with_kbp, permissions, run, rev } of roles.filter((one) => one.run.provider !== chosen)) {
      // モデルと努力度は、プロバイダごとのもの
      await change("PATCH", `/api/v1/profiles/${id}`, {
        name, instructions, with_kbp, permissions, run: { ...run, provider: chosen, model: null, effort: null }, rev, generation: server!.generation,
      });
    }
    await reread.profiles();
    return `役割の初めのプロバイダを、${providerName(chosen)}にした`;
  });
  return (
    <>
      <h2>プロバイダ</h2>
      <p className="muted">このPCのCLIを確かめます。AIは呼びません。</p>
      {failed && <p className="warn">確かめられない：{failed}</p>}
      {!found && !failed && <p className="empty">確かめています。数十秒かかることがあります。</p>}
      {found?.providers.map((one) => (
        <div className="card" key={one.name} role="group" aria-label={providerName(one.name)}>
          <p><b>{providerName(one.name)}</b> {one.version}　{one.found ? { done: "ログインしている", missing: "ログインしていない", unknown: "ログインしているか分からない" }[one.login] : "見つからない"}</p>
          {one.found && one.why && <p className="muted">{one.why}</p>}
          {one.found && one.login === "missing" && <p className="muted">このPCの端末で <code>{LOGIN[one.name]}</code> を実行してから、もう一度確かめてください。</p>}
        </div>
      ))}
      <button disabled={!found && !failed} onClick={reload}>もう一度確かめる</button>
      {usable.length > 0 && (
        <p>
          <label>初めに使う </label>
          {usable.map((one) => (
            <label key={one.name}><input type="radio" name="provider" checked={chosen === one.name} onChange={() => setPicked(one.name)} />{providerName(one.name)}　</label>
          ))}
          <button disabled={busy || !chosen || !server || roles.every((one) => one.run.provider === chosen)} onClick={set}>全部の役割の初めのプロバイダにする</button>
        </p>
      )}
      {said}
    </>
  );
}
