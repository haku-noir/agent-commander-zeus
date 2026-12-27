// 承認モード。確認が減る向きは、窓で確かめる。
import { useState } from "react";

import { change } from "./api.ts";
import { reread } from "./live.ts";
import { Confirm } from "./opsParts.tsx";
import { Pick, useAct } from "./parts.tsx";
import type { Server } from "./types.ts";
import { modeWords } from "./words.ts";

/** 確認の多い順 */
const MODES = ["request_review", "default", "auto", "turbo", "full_access"];

export function ApprovalMode({ server }: { server: Server }) {
  const { busy, act, said } = useAct();
  /** `from` は、窓を開いたときに見ていた値 */
  const [asked, setAsked] = useState<{ from: string; to: string } | null>(null);
  const send = (from: string, to: string) => change("PATCH", "/api/v1/settings", { approval_mode: to, seen: { approval_mode: from } }).then(reread.server);
  const pick = (mode: string) => (MODES.indexOf(mode) > MODES.indexOf(server.approval_mode)
    ? setAsked({ from: server.approval_mode, to: mode })
    : void act(() => send(server.approval_mode, mode)));
  return (
    <>
      <p>承認モード：<Pick label="承認モード" value={server.approval_mode} from={MODES} words={modeWords} onPick={pick} disabled={busy} /></p>
      {said}
      {asked && (
        <Confirm title="承認モードを緩める" ok="このモードにする" onClose={() => setAsked(null)} onOk={() => send(asked.from, asked.to)}>
          <p>「{modeWords(asked.from)}」から「{modeWords(asked.to)}」にします。</p>
          <p className="bad">全部の会話で、尋ねる操作が減ります。次の道具の呼び出しから効きます。</p>
        </Confirm>
      )}
    </>
  );
}
