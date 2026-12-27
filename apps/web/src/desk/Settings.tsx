// 設定。承認モードなどと、守りの設定。
import { useState } from "react";

import { change } from "./api.ts";
import { Browsers } from "./Browsers.tsx";
import { Checks } from "./Checks.tsx";
import { ClosedPlaces } from "./ClosedPlaces.tsx";
import { Backups, PassNames } from "./Guards.tsx";
import { Instructions } from "./Instructions.tsx";
import { reread, useView } from "./live.ts";
import { Confirm } from "./opsParts.tsx";
import { Pick, useAct } from "./parts.tsx";
import { Profiles } from "./Profiles.tsx";
import { ToolClasses } from "./ToolClasses.tsx";
import { modeWords } from "./words.ts";

/** 確認の多い順 */
const MODES = ["request_review", "default", "auto", "turbo", "full_access"];

export function Settings() {
  const { server } = useView();
  const { busy, act, said } = useAct();
  /** 確認が減る向きは、窓で確かめる。`from` は、開いたときに見ていた値 */
  const [asked, setAsked] = useState<{ from: string; to: string } | null>(null);
  if (!server) return <p className="empty">取得できていません。</p>;
  const send = (body: object) => change("PATCH", "/api/v1/settings", body).then(reread.server);
  const save = (body: object) => act(() => send(body));
  const modeChange = (from: string, to: string) => ({ approval_mode: to, seen: { approval_mode: from } });
  const pick = (mode: string) => (MODES.indexOf(mode) > MODES.indexOf(server.approval_mode)
    ? setAsked({ from: server.approval_mode, to: mode })
    : void save(modeChange(server.approval_mode, mode)));
  return (
    <section className="page">
      <p>承認モード：<Pick label="承認モード" value={server.approval_mode} from={MODES} words={modeWords} onPick={pick} disabled={busy} /></p>
      <p><label><input type="checkbox" checked={server.auto_resume} disabled={busy} onChange={(e) => save({ auto_resume: e.target.checked })} />利用上限が解けたら、自動で続ける</label></p>
      {said}
      {server.started !== "normal" && <p className="warn">{server.started === "restored" ? "控えから戻した" : "続けて落ちた"}ので、全部の会話を、確かめるまで止めています。会話ごとに外してください。</p>}
      {asked && (
        <Confirm title="承認モードを緩める" ok="このモードにする" onClose={() => setAsked(null)}
          onOk={() => send(modeChange(asked.from, asked.to))}>
          <p>「{modeWords(asked.from)}」から「{modeWords(asked.to)}」にします。</p>
          <p className="bad">全部の会話で、尋ねる操作が減ります。次の道具の呼び出しから効きます。</p>
        </Confirm>
      )}
      <Profiles server={server} />
      <Instructions server={server} />
      <ClosedPlaces />
      <ToolClasses />
      <Checks />
      <PassNames server={server} />
      <Backups />
      <Browsers server={server} />
      <p className="muted">版 {server.version}</p>
    </section>
  );
}
