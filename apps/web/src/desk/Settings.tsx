// 設定。承認モードなどと、守りの設定。
import { change } from "./api.ts";
import { ClosedPlaces } from "./ClosedPlaces.tsx";
import { useView } from "./live.ts";
import { Pick, useAct } from "./parts.tsx";
import { ToolClasses } from "./ToolClasses.tsx";
import { modeWords } from "./words.ts";

export function Settings() {
  const { server } = useView();
  const { busy, act, said } = useAct();
  if (!server) return <p className="empty">取得できていません。</p>;
  const save = (body: object) => act(() => change("PATCH", "/api/v1/settings", body));
  return (
    <section className="page">
      <p>承認モード：<Pick label="承認モード" value={server.approval_mode} from={["request_review", "default", "auto", "turbo", "full_access"]} words={modeWords} onPick={(approval_mode) => save({ approval_mode })} /></p>
      <p><label><input type="checkbox" checked={server.auto_resume} disabled={busy} onChange={(e) => save({ auto_resume: e.target.checked })} />利用上限が解けたら、自動で続ける</label></p>
      {said}
      {server.started !== "normal" && <p className="warn">{server.started === "restored" ? "控えから戻した" : "続けて落ちた"}ので、全部の会話を、確かめるまで止めています。会話ごとに外してください。</p>}
      <ClosedPlaces />
      <ToolClasses />
      <details>
        <summary>エージェントに渡していない環境変数　{server.withheld.length}件</summary>
        {server.withheld.map(({ name, why }) => <p className="muted" key={name}>{name}（{why}）</p>)}
      </details>
      <p className="muted">版 {server.version}</p>
    </section>
  );
}
