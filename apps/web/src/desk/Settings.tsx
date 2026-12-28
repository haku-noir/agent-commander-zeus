// 設定。承認モードなどと、守りの設定。
import { change } from "./api.ts";
import { ApprovalMode } from "./ApprovalMode.tsx";
import { Browsers } from "./Browsers.tsx";
import { Checks } from "./Checks.tsx";
import { ClosedPlaces } from "./ClosedPlaces.tsx";
import { Backups, PassNames } from "./Guards.tsx";
import { Instructions } from "./Instructions.tsx";
import { reread, useView } from "./live.ts";
import { useAct } from "./parts.tsx";
import { Products } from "./Products.tsx";
import { Profiles } from "./Profiles.tsx";
import { ToolClasses } from "./ToolClasses.tsx";
import { QuotaLeft, UsedAmounts } from "./Usage.tsx";
import { Wipes } from "./Wipe.tsx";

export function Settings() {
  const { server } = useView();
  const { busy, act, said } = useAct();
  if (!server) return <p className="empty">取得できていません。</p>;
  const save = (body: object) => act(() => change("PATCH", "/api/v1/settings", body).then(reread.server));
  return (
    <section className="page">
      <ApprovalMode server={server} />
      <p><label><input type="checkbox" checked={server.auto_resume} disabled={busy} onChange={(e) => save({ auto_resume: e.target.checked })} />利用上限が解けたら、自動で続ける</label></p>
      {said}
      {server.started !== "normal" && <p className="warn">{server.started === "restored" ? "控えから戻した" : "続けて落ちた"}ので、全部の会話を、確かめるまで止めています。会話ごとに外してください。</p>}
      <QuotaLeft />
      <UsedAmounts />
      <Products />
      <Profiles server={server} />
      <Instructions server={server} />
      <ClosedPlaces />
      <ToolClasses />
      <Checks />
      <PassNames server={server} />
      <Backups />
      <Wipes />
      <Browsers server={server} />
      <p className="muted">版 {server.version}</p>
    </section>
  );
}
