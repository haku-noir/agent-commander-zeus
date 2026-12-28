// 目標の達成の条件を評価する欄。題も本文も、信用しない文字。
import { useId } from "react";

import { Criteria, RESULTS } from "./Criteria.tsx";
import { type Criterion, type Judging, assessTrouble, judgingNow, withRef } from "./jobacts.ts";
import { type Page, listPath } from "./jobs.ts";
import { useView } from "./live.ts";
import { useList } from "./opsParts.tsx";
import { PeekButton } from "./Peek.tsx";
import { visible } from "./permit.ts";

export function Assess({ goal, criteria, typed, set, name }: {
  goal: string; criteria: Criterion[]; typed: Judging; set: (typed: Judging) => void; name: (ref: string) => string;
}) {
  const of = criteria.find((one) => one.id === typed.criterion);
  const { evidence, note } = judgingNow(typed, of);
  const trouble = assessTrouble(typed, of);
  return (
    <>
      <label>条件
        <select aria-label="条件" value={of?.id ?? ""} onChange={(e) => set({ criterion: e.target.value, result: "" })}>
          <option value="">選んでください</option>
          {criteria.map((one) => <option key={one.id} value={one.id}>{visible(one.text ?? "（本文なし）")}</option>)}
        </select>
      </label>
      {of && (
        <>
          <section aria-label="今の評価">
            <p className="muted">{of.assessed_by ? `前の評価（${name(of.assessed_by)}）` : "まだ評価していない条件"}</p>
            <Criteria of={[{ ...of, result: of.assessed_by ? of.result ?? null : null, note: of.note ?? null }]} />
          </section>
          <label>評価
            <select aria-label="評価" value={typed.result} onChange={(e) => set({ ...typed, result: e.target.value })}>
              <option value="">選んでください</option>
              {["met", "unmet", "unknown"].map((one) => <option key={one} value={one}>{RESULTS[one]}</option>)}
            </select>
          </label>
          <Accepted goal={goal} lines={evidence} pick={(lines) => set({ ...typed, evidence: lines })} />
          <label>根拠の参照（1行に一つ）<textarea aria-label="根拠の参照（1行に一つ）" rows={2} value={evidence} onChange={(e) => set({ ...typed, evidence: e.target.value })} /></label>
          {!!of.requires?.length && <p className="muted">子の目標がある条件は、子がすべて達成していれば、根拠を省ける。</p>}
          <label>メモ（なくてもよい）<textarea aria-label="メモ（なくてもよい）" rows={2} value={note} onChange={(e) => set({ ...typed, note: e.target.value })} /></label>
          {trouble && <p className="warn">{trouble}</p>}
        </>
      )}
    </>
  );
}

/** 根拠に選べる、受け入れた報告。この目標と下の目標の、終わった作業から */
function Accepted({ goal, lines, pick }: { goal: string; lines: string; pick: (lines: string) => void }) {
  const { outside } = useView();
  const read = useList<Page>(`${listPath("task", "done", goal, null)}&limit=200`, outside);
  const title = useId();
  const page = read.found?.page;
  const failed = read.failed ?? (read.found && !page ? read.found.why ?? "WMHをつないでいない" : null);
  return (
    <div role="group" aria-labelledby={title}>
      <p className="muted" id={title}>受け入れた報告から選ぶ</p>
      {failed && <p className="warn">作業の一覧を取得できない：{failed}</p>}
      {!read.found && !failed && <p className="muted">作業を読んでいる。</p>}
      {page && !page.items.length && !page.next && <p className="muted">この目標には、終わった作業がない。</p>}
      {page?.items.map((one) => <Candidate key={one.ref} task={one.ref} title={one.title} lines={lines} pick={pick} />)}
      {page?.next && <p className="muted">作業が多いので、ここで選べるのは一部。</p>}
    </div>
  );
}

interface Done { state: string; why: string | null; item: { detail?: { acceptance?: { report: string } | null } } | null }

function Candidate({ task, title, lines, pick }: { task: string; title: string; lines: string; pick: (lines: string) => void }) {
  const { outside } = useView();
  const read = useList<Done>(`/api/v1/outside?ref=${encodeURIComponent(task)}`, outside);
  const report = read.found?.item?.detail?.acceptance?.report;
  const failed = read.failed ?? (read.found && read.found.state !== "read" ? read.found.why ?? "WMHをつないでいない" : null);
  if (failed) return <p className="warn">「{visible(title)}」の報告を取得できない：{failed}</p>;
  if (!read.found) return <p className="muted">「{visible(title)}」の報告を読んでいる。</p>;
  if (!report) return <p className="muted">「{visible(title)}」の受け入れた報告は、示せない。</p>;
  return (
    <p>
      <label><input type="checkbox" checked={lines.split("\n").some((one) => one.trim() === report)} onChange={(e) => pick(withRef(lines, report, e.target.checked))} />「{visible(title)}」の受け入れた報告</label>
      {" "}<PeekButton of={report} />
    </p>
  );
}
