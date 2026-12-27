// 開いた対象の中身と、判断の欄。見せたものの版を、そのまま送る。
import { type ReactNode, useEffect, useState } from "react";

import { MarkdownBody, MarkdownView } from "../MarkdownView.tsx";
import { ask, change } from "./api.ts";
import { ACTION_WORDS, type Action, type Decision, EMPTY, type Form, type Turn, actionsOf, changedSince, inputOf, marks, reloaded, written } from "./inbox.ts";
import { reread } from "./live.ts";
import { useAct } from "./parts.tsx";
import { marked, visible } from "./permit.ts";
import { type Change, fieldName, loosened, sideNames, texts } from "./proposed.ts";
import { useArmed } from "./steady.tsx";

/** `show` と `proposal show` の形。種類ごとの中身は `detail`（変更案は、そのまま） */
interface Item {
  ref: string; rev: number; title: string; summary?: string | null; ai?: { all: string; except?: Record<string, string> }; external?: string;
  detail?: Detail; reason?: string; action?: string; changes?: Change[];
  evidence?: { ref: string; role?: string; excerpt?: string | null; note?: string | null }[]; checks?: { ok: boolean; message: string }[];
}
interface Detail {
  text?: string; options?: { no: number; label: string }[]; recommended?: number | null; recommended_reason?: string | null;
  answers?: { kind: string; text: string; proxy?: string | null }[];
  report_in_review?: string | null; purpose?: string; conditions?: { id: string; text: string | null }[];
  outcome?: string; criteria?: { id: string; text: string | null; result: string | null; note: string | null }[];
  result?: string; body?: string | null; checked?: string | null; unchecked?: string | null;
  checks?: { condition: string; text?: string | null; result: string; how?: string | null }[];
}
interface Opened { state: "read" | "unavailable" | "unlinked"; why: string | null; item: Item | null }

const open = (ref: string) => ask<Opened>("GET", `/api/v1/outside?ref=${encodeURIComponent(ref)}`);
const RESULTS: Record<string, string> = { met: "満たした", unmet: "満たしていない", unknown: "分からない", succeeded: "成功", failed: "失敗" };

/** 信用しない文章。見えない文字は印にして、Markdownとして出す */
const Text = ({ of }: { of: unknown }) => {
  const text = typeof of === "string" ? of : of === null || of === undefined ? "（なし）" : JSON.stringify(of, null, 1);
  // 原文との切り替えは、長い文にだけ付ける
  return text.length > 80 || text.includes("\n") ? <MarkdownView source={marked(text)} /> : <MarkdownBody source={marked(text)} raw={false} />;
};
const Part = ({ title, children }: { title: string; children: ReactNode }) => <><h4>{title}</h4>{children}</>;

function Shown({ kind, item, report }: { kind: string; item: Item; report: Item | null }) {
  const detail = item.detail ?? {};
  return (
    <>
      <p><b>{visible(item.title)}</b>{marks(item).map((one) => <span className="tag" key={one}>{one}</span>)}</p>
      <Loosened item={item} />
      {kind.startsWith("question") && (
        <>
          <Text of={detail.text} />
          {!!detail.options?.length && <ol>{detail.options.map((one) => <li key={one.no} value={one.no}>{visible(one.label)}{detail.recommended === one.no && "（推奨）"}</li>)}</ol>}
          {detail.recommended_reason && <p>推奨のわけ：{visible(detail.recommended_reason)}</p>}
          {!!detail.answers?.length && <Part title="届いた回答">{detail.answers.map((one, n) => <div key={n}><p className="muted">{one.kind === "counter" ? "質問返し" : "回答"}{one.proxy && "（代理の記録）"}</p><Text of={one.text} /></div>)}</Part>}
        </>
      )}
      {kind === "task_review" && report && (
        <>
          {detail.purpose && <p>目的：{visible(detail.purpose)}</p>}
          <Part title={`報告：${visible(report.title)}（${RESULTS[report.detail?.result ?? ""] ?? report.detail?.result}）`}><Text of={report.detail?.body} /></Part>
          {marks(report).map((one) => <span className="tag" key={one}>{one}</span>)}
          <Part title="確かめたこと"><Text of={report.detail?.checked} /></Part>
          <Part title="確かめていないこと"><Text of={report.detail?.unchecked} /></Part>
          <Part title="完了の条件">
            <ul>
              {(detail.conditions ?? []).map((one) => {
                const check = report.detail?.checks?.find((check) => check.condition === one.id);
                return <li key={one.id}>{visible(one.text ?? "（本文なし）")}　<b>{check ? RESULTS[check.result] ?? check.result : "報告に書かれていない"}</b>{check?.how && `　確かめ方：${visible(check.how)}`}</li>;
              })}
            </ul>
          </Part>
        </>
      )}
      {kind === "goal_judge" && (
        <>
          {detail.outcome && <p>目標の状態：{visible(detail.outcome)}</p>}
          <ul>{(detail.criteria ?? []).map((one) => <li key={one.id}>{visible(one.text ?? "（本文なし）")}　<b>{one.result ? RESULTS[one.result] ?? one.result : "まだ評価していない"}</b>{one.note && `　${visible(one.note)}`}</li>)}</ul>
        </>
      )}
      {kind === "proposal" && (
        <>
          <Part title="書いた人のわけ"><Text of={item.reason} /></Part>
          {(item.changes ?? []).map((one) => (
            <Part key={one.field} title={`変わる所：${fieldName(one.field)}`}>
              {sideNames(one.field).map((side, at) => <div key={side}><p className="muted">{side}</p>{texts(one.field, at ? one.after : one.before).map((of, n) => <Text key={n} of={of} />)}</div>)}
            </Part>
          ))}
          {!!item.evidence?.length && <Part title="根拠">{item.evidence.map((one, n) => <div key={n}><p className="muted">{visible(one.ref)}</p>{one.excerpt && <Text of={one.excerpt} />}{one.note && <Text of={one.note} />}</div>)}</Part>}
          {!!item.checks?.length && item.checks.every((one) => one.ok) && <p className="muted">検査 {item.checks.length}件は、すべて通った。</p>}
          {item.checks?.filter((one) => !one.ok).map((one, n) => <p className="bad" key={n}>検査に通っていない：{visible(one.message)}</p>)}
        </>
      )}
    </>
  );
}

const Loosened = ({ item }: { item: Item }) => <>{loosened(item.changes ?? []).map((one) => <p className="warn" key={one}><b>{visible(one)}</b></p>)}</>;

/** 一つの操作の入力と、送るボタン */
function Act({ action, turn, item, form, set, report, armed, busy, send }: {
  action: Action; turn: Turn; item: Item; form: Form; set: (part: Partial<Form>) => void; report: string | null; armed: boolean; busy: boolean;
  send: (input: Record<string, unknown>) => void;
}) {
  const options = item.detail?.options ?? [];
  const input = inputOf(action, form, turn, report, options.map((one) => one.no));
  const [name, happens] = ACTION_WORDS[action];
  const field = (label: string, key: "text" | "scope" | "condition" | "reason" | "note", rows = 3) => (
    <label>{label}<textarea aria-label={label} rows={rows} value={form[key]} onChange={(e) => set({ [key]: e.target.value })} /></label>
  );
  return (
    <form className="judge" aria-label={name} onSubmit={(e) => (e.preventDefault(), input && send(input))}>
      {action === "question.conclude" && (
        <>
          {options.map((one) => (
            <label key={one.no}><input type="radio" name={`choice ${item.ref}`} checked={form.choice === one.no} onChange={() => set({ choice: one.no })} />{visible(one.label)}{item.detail?.recommended === one.no && "（推奨）"}</label>
          ))}
          {!!options.length && <label><input type="radio" name={`choice ${item.ref}`} checked={form.choice === "text"} onChange={() => set({ choice: "text" })} />選ばずに、文で決める</label>}
          {(!options.length || form.choice === "text") && field("答え", "text")}
          {field("当てはまる範囲（なくてもよい）", "scope", 1)}
          {turn.target_changed && <label><input type="checkbox" checked={form.old} onChange={(e) => set({ old: e.target.checked })} />対象は新しい版になっている。前の版についての答えとして確定する</label>}
        </>
      )}
      {action === "question.answer" && (
        <>
          <label><input type="radio" checked={form.kind === "answer"} onChange={() => set({ kind: "answer" })} />回答する</label>
          <label><input type="radio" checked={form.kind === "counter"} onChange={() => set({ kind: "counter" })} />質問を返す</label>
          {field("本文", "text")}
        </>
      )}
      {action === "question.defer" && <>{field("いつ決めるか（条件）", "condition", 2)}{field("わけ（なくてもよい）", "reason", 2)}</>}
      {action === "task.accept" && turn.old_version && <label><input type="checkbox" checked={form.meets} onChange={(e) => set({ meets: e.target.checked })} />報告は古い版のもの。今の版の条件も満たしている</label>}
      {(action === "task.accept" || action === "goal.achieve" || action === "proposal.accept") && field("ひとこと（なくてもよい）", "note", 1)}
      {(action === "task.return" || action === "proposal.return" || action === "proposal.reject") && field("わけ", "reason")}
      <p className="muted">{happens}</p>
      {action === "proposal.accept" && <Loosened item={item} />}
      <button className="main" disabled={!armed || busy || !input}>{name}</button>
    </form>
  );
}

/** `now` は、今の一覧の行。なくなっていれば `null`。`held` は、判断させないわけ */
export function Judge({ turn, now, held }: { turn: Turn; now: Turn | null; held: string | null }) {

  /** 欄と送る中身を決める行。読み直すと決めるまで替えない */
  const [row, setRow] = useState(turn);
  const [read, setRead] = useState<{ item?: Item; report?: Item | null; failed?: string; gone?: boolean }>({});
  const [again, setAgain] = useState(0);
  const [picked, setAction] = useState<Action | null>(null);
  const [form, setForm] = useState<Form>(EMPTY);
  /** 読み直した。書いた文は、前に読んだ中身を見て書いたもの */
  const [carried, setCarried] = useState(false);
  const [result, setResult] = useState<Decision | null>(null);
  const armed = useArmed(read.item);
  const { busy, act, said } = useAct();
  useEffect(() => {
    let gone = false;
    // 読み直しは、一覧を読み終えてから始まるので、`now` は今の行
    const latest = now ?? row;
    setRow(latest);
    setRead({});
    const load = async () => {
      const told = await open(latest.ref);
      if (told.state !== "read") return { failed: told.why ?? "つないでいない" };
      if (!told.item) return { gone: true };
      if (latest.kind !== "task_review") return { item: told.item };
      // 報告を見せられなければ、受入も差し戻しもさせない
      const ref = told.item.detail?.report_in_review;
      const report = ref ? await open(ref) : null;
      if (!report?.item) return { failed: report?.why ?? "受入を待つ報告がない" };
      return { item: told.item, report: report.item };
    };
    load().then((found) => gone || setRead(found), (error: Error) => gone || setRead({ failed: error.message }));
    return () => void (gone = true);
  }, [again]);
  const reload = async () => {
    setResult(null);
    setRead({});
    setForm(reloaded);
    setCarried(true);
    await reread.inbox();
    setAgain((n) => n + 1);
  };
  const action = picked && actionsOf(row.kind).includes(picked) ? picked : null;
  const { item, report } = read;
  const changed = !!item && !!now && changedSince(item, row, now);
  const send = (input: Record<string, unknown>) => act(async () => {
    const done = await change<Decision>("POST", "/api/v1/decisions", { what: action, ref: item!.ref, expect: item!.rev, input });
    setResult(done);
    if (done.state === "done") setForm(EMPTY);
    // 変わっていたら、今のものを読み直して見せる
    await Promise.all([done.state === "conflict" ? reload() : reread.inbox(), reread.decisions()]);
  });
  // 結果の文は、行の「前に送った判断」に出る
  const blocked = held !== null || result?.state === "pending" || result?.state === "done";
  return (
    <div className="opened">
      {!item && !read.failed && !read.gone && <p className="muted">読んでいる。</p>}
      {read.failed && <p className="warn">取得できないので、判断できない：{read.failed} <button onClick={reload}>もう一度読む</button></p>}
      {read.gone && <p className="warn">この対象は、もうない。</p>}
      {item && <Shown kind={row.kind} item={item} report={report ?? null} />}
      {!now && !held && result?.state !== "done" && <p className="warn">この対象は、あなたの番ではなくなった。</p>}
      {changed && <p className="warn">開いた後に、変わった。読み直すまで、決められない。<button onClick={reload}>読み直す</button></p>}
      {result?.state === "done" && now && <p><button onClick={reload}>今の様子を読む</button></p>}
      {item && now && !changed && !blocked && (
        <>
          <div role="group" aria-label="判断">
            {actionsOf(row.kind).map((one) => <button key={one} aria-pressed={action === one} disabled={!armed} onClick={() => setAction(action === one ? null : one)}>{ACTION_WORDS[one][0]}…</button>)}
          </div>
          {carried && written(form) && <p className="warn">前に読んだ内容を見て書いた文が残っている。送る前に確かめてください。</p>}
          {action && <Act action={action} turn={row} item={item} form={form} set={(part) => setForm({ ...form, ...part })} report={report?.ref ?? null} armed={armed} busy={busy} send={send} />}
        </>
      )}
      {held && <p className="muted">{held}</p>}
      {said}
    </div>
  );
}
