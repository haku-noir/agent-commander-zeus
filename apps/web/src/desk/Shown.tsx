// WMHとKBPの対象の中身。本文は、信用しない文字として出す。
import { type ReactNode } from "react";

import { MarkdownBody, MarkdownView } from "../MarkdownView.tsx";
import { marks } from "./inbox.ts";
import type { Proxy } from "./proxy.ts";
import { marked, visible } from "./permit.ts";
import { type Change, fieldName, loosened, sideNames, texts } from "./proposed.ts";

/** `show` と `proposal show` の形。種類ごとの中身は `detail`（変更案は、そのまま） */
export interface Item {
  ref: string; rev: number; title: string; summary?: string | null; ai?: { all: string; except?: Record<string, string> }; external?: string;
  detail?: Detail; reason?: string; action?: string; changes?: Change[];
  evidence?: { ref: string; role?: string; excerpt?: string | null; note?: string | null }[]; checks?: { ok: boolean; message: string }[];
  /** 代理の記録を開いたときだけ */
  proxy?: Proxy;
}
interface Option { no: number; label: string; text?: string | null }
interface Detail {
  text?: string; options?: Option[]; recommended?: number | null; recommended_reason?: string | null;
  answers?: { kind: string; text: string; proxy?: string | null }[];
  report_in_review?: string | null; purpose?: string; conditions?: { id: string; text: string | null }[];
  outcome?: string; criteria?: { id: string; text: string | null; result: string | null; note: string | null }[];
  result?: string; body?: string | null; checked?: string | null; unchecked?: string | null;
  checks?: { condition: string; text?: string | null; result: string; how?: string | null }[];
}
/** 選択肢の見出しと説明。どちらも、信用しない文字。見出しだけで選ばせないように、説明は全部出す */
export const Choice = ({ of, recommended }: { of: Option; recommended?: number | null }) => (
  <>
    {visible(of.label)}{recommended === of.no && "（推奨）"}
    {of.text && <span className="describe">{marked(of.text)}</span>}
  </>
);
const RESULTS: Record<string, string> = { met: "満たした", unmet: "満たしていない", unknown: "分からない", succeeded: "成功", failed: "失敗" };

/** 信用しない文章。見えない文字は印にして、Markdownとして出す */
export const Text = ({ of }: { of: unknown }) => {
  const text = typeof of === "string" ? of : of === null || of === undefined ? "（なし）" : JSON.stringify(of, null, 1);
  // 原文との切り替えは、長い文にだけ付ける
  return text.length > 80 || text.includes("\n") ? <MarkdownView source={marked(text)} /> : <MarkdownBody source={marked(text)} raw={false} />;
};
const Part = ({ title, children }: { title: string; children: ReactNode }) => <><h4>{title}</h4>{children}</>;

const LABELS: Record<string, string> = {
  purpose: "目的", scope: "範囲", out_of_scope: "範囲の外", conditions: "完了の条件", outcome: "目標の状態", criteria: "達成の条件", text: "本文",
  checked: "確かめたこと", unchecked: "確かめていないこと", result: "結果", checks: "検査", refs: "参照", used_in: "使った所", dropped_reason: "取り下げた理由",
};
/** 誰がいつ作ったかの類いは、ここでは出さない */
const SKIPPED = ["requester", "owner", "created_by", "created_at", "source"];

/** 種類ごとの作りを持たない対象の、中身。知らない項目も、そのまま出す */
function Fields({ detail }: { detail: Record<string, unknown> }) {
  const empty = (value: unknown) => value === null || value === "" || (Array.isArray(value) && !value.length);
  return (
    <>
      {Object.entries(detail).filter(([key, value]) => !SKIPPED.includes(key) && !empty(value)).map(([key, value]) => (
        <Part key={key} title={LABELS[key] ?? fieldName(key)}>
          {key === "result" ? <p>{RESULTS[String(value)] ?? String(value)}</p>
            : Array.isArray(value) && value.every((one) => typeof one?.text === "string" && !one.kind)
              ? <ul>{value.map((one, n) => <li key={n}>{visible(one.text)}{one.result && <b>　{RESULTS[one.result] ?? one.result}</b>}</li>)}</ul>
              : texts(key, value).map((of, n) => <Text key={n} of={of} />)}
        </Part>
      ))}
    </>
  );
}

export function Shown({ kind, item, report }: { kind: string; item: Item; report?: Item }) {
  const detail = item.detail ?? {};
  return (
    <>
      <p><b>{visible(item.title)}</b>{marks(item).map((one) => <span className="tag" key={one}>{one}</span>)}</p>
      <Loosened item={item} />
      {kind.startsWith("question") && (
        <>
          <Text of={detail.text} />
          {!!detail.options?.length && <ol>{detail.options.map((one) => <li key={one.no} value={one.no}><Choice of={one} recommended={detail.recommended} /></li>)}</ol>}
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
      {kind === "other" && <Fields detail={(item.detail ?? {}) as Record<string, unknown>} />}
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

export const Loosened = ({ item }: { item: Item }) => <>{loosened(item.changes ?? []).map((one) => <p className="warn" key={one}><b>{visible(one)}</b></p>)}</>;
