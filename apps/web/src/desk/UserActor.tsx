// 利用者のActor：WMHの活動中の人から選んで、WMHをつなぐ。初めの設定と設定の画面で、同じものを開く。
import { useState } from "react";

import { change } from "./api.ts";
import { useList } from "./opsParts.tsx";
import { Pick, useAct } from "./parts.tsx";
import type { Actor } from "./types.ts";
import { shownName } from "./words.ts";

export function UserActor({ now, linked, after }: { now: string | null; linked: boolean; after: () => Promise<unknown> }) {
  const { found, failed } = useList<{ people: Actor[] }>("/api/v1/products/wmh/people");
  const [picked, setPicked] = useState("");
  const { busy, act, said } = useAct();
  const people = found?.people ?? [];
  const names = (ref: string) => shownName(people.find((one) => one.ref === ref)?.name, ref);
  // 一人だけなら、その人を初めの値にする
  const chosen = picked || now || (people.length === 1 ? people[0].ref : "");
  const link = () => act(async () => {
    await change("POST", "/api/v1/products/wmh/link", { user_actor: chosen });
    await after();
  });
  return (
    <>
      {linked && now && <p>利用者：{names(now)}</p>}
      {failed && <p className="warn">WMHの人の一覧を読めない：{failed}</p>}
      <p>
        <label>あなたはどの人ですか </label>
        <Pick label="利用者にする人" value={chosen} from={["", ...people.map((one) => one.ref)]} words={(ref) => (ref ? names(ref) : "選んでください")} onPick={setPicked} disabled={busy} />
        <button disabled={busy || !chosen || (linked && chosen === now)} onClick={link}>{linked ? "利用者を替える" : "この人でWMHをつなぐ"}</button>
      </p>
      {said}
    </>
  );
}
