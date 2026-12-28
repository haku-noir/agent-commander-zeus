// 「仕事」のページ。WMHの目標、問い、作業を読み、任せているものを見る。変える欄は `JobActs.tsx`。
import { type ReactNode, useEffect, useLayoutEffect, useRef, useState } from "react";

import { MarkdownBody, MarkdownView } from "../MarkdownView.tsx";
import { ask } from "./api.ts";
import { marks } from "./inbox.ts";
import { Acts, Holding, NewRecord, Revoke, RunSettle } from "./JobActs.tsx";
import {
  type Answered, type Grant, KIND_NAMES, type Kind, type Listed, type Name, type Names, type Page, asked, byActor, canWords, kindOf, listPath, nameNow, oneAtATime, proxyWords, readPages, reviewWords, stateChoices, stateWords,
} from "./jobs.ts";
import { go, useView } from "./live.ts";
import { useList } from "./opsParts.tsx";
import { marked, visible } from "./permit.ts";
import { Choice } from "./Shown.tsx";
import { time } from "./words.ts";
import "./jobs.css";

type Tab = Kind | "given";
const TABS: [Tab, string][] = [["goal", "目標"], ["question", "問い"], ["task", "作業"], ["given", "任せたもの"]];
interface Where { tab: Tab; state: string; goal: string; open: string[] }

/** ページを離れても、見ていた所を覚える */
let kept: Where = { tab: "task", state: "", goal: "", open: [] };

/** 「任せたもの」を開いて、このページへ移る */
export function showGiven() {
  kept = { ...kept, tab: "given", open: [] };
  go("jobs");
}

/** 一覧と詳細で開けるもの。ほかの記録は、題だけを出す */
const OPENS = ["goal", "question", "task"];
const bare = (ref: string) => ref.split("@")[0]!;

interface Read { state: "read" | "unavailable" | "unlinked"; why: string | null }
const unread = (why: string | null | undefined) => why ?? "WMHをつないでいない";

/** 読めなかったことは、ないことと分けて出す */
const Trouble = ({ what, why, again }: { what: string; why: string; again: () => void }) => (
  <p className="warn">{what}を取得できない：{why} <button onClick={() => again()}>もう一度読む</button></p>
);

/** 参照の題を引く。読んでいる間、取得できない、ない、を分ける */
function useNames(refs: (string | null | undefined)[]) {
  const { outside } = useView();
  const chunks = asked(refs);
  const key = JSON.stringify(chunks);
  const [read, setRead] = useState<Answered | null>(null);
  useEffect(() => {
    let gone = false;
    const answer = (names: Map<string, Name> | null) => void (gone || setRead({ key, names }));
    Promise.all(chunks.map((some) => ask<Names>("GET", `/api/v1/outside/names?ref=${some.map(encodeURIComponent).join(",")}`))).then(
      (found) => answer(found.every((one) => one.state === "read" && one.items) ? new Map(found.flatMap((one) => one.items!.map((item) => [item.ref, item] as const))) : null),
      () => answer(null),
    );
    return () => void (gone = true);
  }, [key, outside]);
  return (ref: string) => visible(nameNow(ref, read, key));
}

type Named = ReturnType<typeof useNames>;
type Show = (ref: string) => void;

const Ref = ({ to, name, show }: { to: string; name: Named; show: Show }) =>
  OPENS.includes(kindOf(to)) ? <button className="link" onClick={() => show(bare(to))}>{name(to)}</button> : <span>{name(to)}</span>;

/** 信用しない文章。見えない文字は印にして出す */
const Text = ({ of }: { of: string | null | undefined }) => {
  if (!of) return <p className="muted">（なし）</p>;
  return of.length > 80 || of.includes("\n") ? <MarkdownView source={marked(of)} /> : <MarkdownBody source={marked(of)} raw={false} />;
};
const Field = ({ title, of }: { title: string; of: string | null | undefined }) => (of ? <><h4>{title}</h4><Text of={of} /></> : null);
const Rows = ({ title, all }: { title: string; all: ReactNode[] }) => (all.length ? <><h4>{title}</h4><ul>{all.map((one, n) => <li key={n}>{one}</li>)}</ul></> : null);

/** 一覧。続きは「もっと読む」。変わったと知らされたら、出していた件数まで読み直す */
function useListed(path: (after: string | null) => string) {
  const { outside, server } = useView();
  const [read, setRead] = useState<{ listed?: Listed; failed?: string; at?: string }>({});
  const [busy, setBusy] = useState(false);
  /** 出したい件数。「もっと読む」で増える */
  const want = useRef(1);
  // `path` は、絞り込みが替わらない間は同じ。絞り込みが替われば、部品ごと作り直す
  const [load] = useState(() => oneAtATime(async () => {
    setBusy(true);
    try {
      const listed = await readPages((after) => ask<Page>("GET", path(after)), want.current);
      if (listed.state === "read") want.current = Math.max(want.current, listed.items.length);
      setRead({ listed, at: new Date().toISOString() });
    } catch (error) {
      setRead({ failed: (error as Error).message });
    }
    setBusy(false);
  }));
  useEffect(() => void load(), [outside, server]);
  // 目標と作業が変わっても、合図はない。ほかから戻ったときに読み直す
  useEffect(() => {
    const back = () => void (document.hidden || load());
    document.addEventListener("visibilitychange", back);
    return () => document.removeEventListener("visibilitychange", back);
  }, []);
  const more = () => {
    if (read.listed?.state === "read") want.current = read.listed.items.length + 1;
    return load();
  };
  return { ...read, busy, more, again: load };
}

/** 目標で絞る欄。一覧が読めなければ、選べないと書く */
function GoalPick({ goal, pick }: { goal: string; pick: (goal: string) => void }) {
  const { outside } = useView();
  const read = useList<Page>(`${listPath("goal", "all", "", null)}&limit=200`, outside);
  const name = useNames([goal]);
  const page = read.found?.page;
  const failed = read.failed ?? (read.found && !page ? unread(read.found.why) : null);
  const goals = page?.items ?? [];
  return (
    <>
      <label>目標
        <select aria-label="目標で絞る" value={goal} onChange={(e) => pick(e.target.value)}>
          <option value="">絞らない</option>
          {goal && !goals.some((one) => one.ref === goal) && <option value={goal}>{name(goal)}</option>}
          {goals.map((one) => <option key={one.ref} value={one.ref}>{visible(one.title)}</option>)}
        </select>
      </label>
      {failed && <p className="warn">目標の一覧を取得できない：{failed}</p>}
      {!!page?.limited && <p className="muted">目標が多いので、ここで選べるのは一部。ほかの目標は、目標の詳細から絞れる。</p>}
    </>
  );
}

function Records({ kind, state, goal, picked, show }: { kind: Kind; state: string; goal: string; picked: string | undefined; show: Show }) {
  const list = useListed((after) => listPath(kind, state, goal, after));
  const listed = list.listed;
  if (list.failed) return <Trouble what="一覧" why={list.failed} again={list.again} />;
  if (!listed) return <p className="empty">読んでいます。</p>;
  if (listed.state !== "read") return <Trouble what="一覧" why={unread(listed.why)} again={list.again} />;
  return (
    <>
      <p className="muted">{list.at && `${time(list.at)}に読んだ一覧。`}ほかで変わっても、ひとりでには変わらないことがある。 <button disabled={list.busy} onClick={() => void list.again()}>一覧を読み直す</button></p>
      {!listed.items.length && !listed.next && <p className="empty">当てはまる{KIND_NAMES[kind]}はありません。</p>}
      <ul className="records">
        {listed.items.map((one) => (
          <li key={one.ref}>
            <button className="record" aria-current={one.ref === picked ? "true" : undefined} onClick={() => show(one.ref)}>
              <b>{visible(one.title)}</b>
              <span className="muted">{stateWords(one.ref, one.state)}　{time(one.updated_at)}</span>
              {marks(one).map((mark) => <span className="tag" key={mark}>{mark}</span>)}
            </button>
          </li>
        ))}
      </ul>
      {listed.next && <p><button disabled={list.busy} onClick={list.more}>もっと読む</button> <span className="muted">ここまで{listed.items.length}件。続きがある。</span></p>}
    </>
  );
}

interface Detail {
  requester?: string | null; assignee?: string | null; purpose?: string | null; outcome?: string | null; scope?: string | null; out_of_scope?: string | null; integrate_into?: string | null;
  conditions?: { id: string; text: string | null }[];
  inputs?: { ref: string; title: string | null; state: string | null; changed: boolean | null }[];
  parent?: string | null; children?: string[]; parents?: string[]; goals?: string[]; projects?: string[]; runs?: string[];
  depends_on?: { on: string; kind: string; met: boolean }[];
  waits?: { id: string; kind: string; on: string | null; text: string | null; blocks: boolean; cleared: boolean }[];
  needs_review?: { code: string; ref: string }[];
  report_in_review?: string | null;
  acceptance?: Judged & { report: string; task_version: number } | null;
  achievement?: Judged | null;
  criteria?: { id: string; text: string | null; requires?: string[]; result: string; note: string | null; assessed_by: string | null; evidence: string[]; needs_recheck?: { code: string; ref: string }[] }[];
  text?: string | null; to?: string | null; options?: { no: number; label: string; text?: string | null }[]; recommended?: number | null; recommended_reason?: string | null;
  answers?: { kind: string; text: string; by: string; at: string; proxy?: string | null }[];
  conclusion?: Judged & { choice: number | null; text: string | null; scope: string | null } | null;
  deferred_until?: string | null; targets?: { ref: string; changed: boolean | null }[]; links?: string[]; reflected_in?: string[];
}
interface Judged { decided_by: string; at: string; proxy?: string | null; note?: string | null }
interface Item { ref: string; rev: number; title: string; summary?: string | null; state: string; version?: number | null; updated_at: string; ai?: { all: string; except?: Record<string, string> }; external?: string; detail?: Detail }
interface Opened extends Read { item: Item | null; position: string | null }

const RESULTS: Record<string, string> = { met: "満たした", unmet: "満たしていない", unknown: "分からない", succeeded: "成功", failed: "失敗", interrupted: "中断" };

/** 詳細に出てくる、ほかの記録と担当 */
function refsOf(d: Detail): (string | null | undefined)[] {
  return [
    d.requester, d.assignee, d.to, d.parent, ...(d.children ?? []), ...(d.parents ?? []), ...(d.goals ?? []), ...(d.projects ?? []), ...(d.runs ?? []),
    ...(d.depends_on ?? []).map((one) => one.on), ...(d.waits ?? []).map((one) => one.on), ...(d.needs_review ?? []).map((one) => one.ref),
    ...(d.criteria ?? []).flatMap((one) => [...(one.requires ?? []), ...one.evidence, one.assessed_by, ...(one.needs_recheck ?? []).map((check) => check.ref)]),
    ...(d.answers ?? []).map((one) => one.by), d.acceptance?.decided_by, d.achievement?.decided_by, d.conclusion?.decided_by,
    ...(d.targets ?? []).map((one) => one.ref), ...(d.links ?? []), ...(d.reflected_in ?? []),
  ];
}

const judged = (of: Judged, name: Named) => `${name(of.decided_by)}　${time(of.at)}${of.proxy ? `　${proxyWords(of.proxy)}` : ""}`;

interface Report { title: string; state: string; detail?: { result?: string; body?: string | null; checked?: string | null; unchecked?: string | null; checks?: { condition: string; result: string; how?: string | null }[] } }

/** 作業の報告。読めなければ、そう書く */
function Reported({ from, title, conditions }: { from: string; title: string; conditions: NonNullable<Detail["conditions"]> }) {
  const { outside } = useView();
  const read = useList<Read & { item: Report | null }>(`/api/v1/outside?ref=${encodeURIComponent(from)}`, outside);
  const report = read.found?.item;
  if (read.failed) return <Trouble what="報告" why={read.failed} again={read.reload} />;
  if (!read.found) return <p className="muted">報告を読んでいる。</p>;
  if (read.found.state !== "read") return <Trouble what="報告" why={unread(read.found.why)} again={read.reload} />;
  if (!report) return <p className="warn">{title}は、今はない。</p>;
  const detail = report.detail ?? {};
  return (
    <section aria-label={title}>
      <h3>{title}：{visible(report.title)}（{RESULTS[detail.result ?? ""] ?? detail.result}）</h3>
      <Text of={detail.body} />
      <h4>確かめたこと</h4><Text of={detail.checked} />
      <h4>確かめていないこと</h4><Text of={detail.unchecked} />
      <Rows title="完了の条件ごとの結果" all={conditions.map((one) => {
        const check = detail.checks?.find((check) => check.condition === one.id);
        return <>{visible(one.text ?? "（本文なし）")}　<b>{check ? RESULTS[check.result] ?? check.result : "報告に書かれていない"}</b>{check?.how && `　確かめ方：${visible(check.how)}`}</>;
      })} />
    </section>
  );
}

/** この目標か作業に、今任せているもの。読めないときは「任せていない」と見せない */
function Given({ target, rev, position, reload }: { target: string; rev: number; position: string | null; reload: () => unknown }) {
  const { outside } = useView();
  const read = useList<Read & { grants: Grant[] | null }>(`/api/v1/outside/grants?target=${encodeURIComponent(target)}`, outside);
  const now = read.found?.grants;
  const failed = read.failed ?? (read.found && !now ? unread(read.found.why) : null);
  /** 終わりに読めた一覧。読み直せなくても出し続ける（取り消した結果の言葉が消えないように）。空なら、出さない */
  const last = useRef<Grant[]>(undefined);
  if (!failed && now) last.current = now;
  const grants = !failed ? now : last.current?.length ? last.current : undefined;
  const name = useNames((grants ?? []).flatMap((one) => [one.to, one.on_behalf_of]));
  return (
    <section aria-label="今任せているもの">
      <h3>今任せているもの</h3>
      {failed && <Trouble what="任せているもの" why={grants ? `${failed}（出しているのは、前に読んだもの）` : failed} again={read.reload} />}
      {!grants ? !failed && <p className="muted">読んでいる。</p>
          : !grants.length ? <p className="muted">この{KIND_NAMES[kindOf(target)]}に任せたものはありません。</p>
            : (
              <ul className="given">
                {grants.map((one) => (
                  <li key={one.id}>
                    <b>{name(one.to)}</b><Right of={one} name={name} />
                    <Revoke grant={one} who={name(one.to)} seen={{ ref: target, rev, position }} reload={() => Promise.all([read.reload(), reload()])} />
                  </li>
                ))}
              </ul>
            )}
      <p className="muted">問いに代わりに答える権利は、上の目標や親の作業に任せたものも効く。ここには出ない。</p>
    </section>
  );
}

const Right = ({ of, name }: { of: Grant; name: Named }) => (
  <>
    <p>{canWords(of.right, of.target)}</p>
    <p className="muted">
      {of.may_delegate ? "さらに任せてよい" : "さらには任せられない"}　{time(of.at)}に任せた
      {of.proxy && `　${proxyWords(of.proxy)}`}{of.on_behalf_of && `　${name(of.on_behalf_of)}の代わりに`}{!of.effective && "　今は効かない"}
    </p>
  </>
);

/** 担当ごとの、任せているもの */
function ByActor({ show }: { show: Show }) {
  const { outside } = useView();
  const read = useList<Read & { grants: Grant[] | null }>("/api/v1/outside/grants", outside);
  const grants = read.found?.grants;
  const name = useNames((grants ?? []).flatMap((one) => [one.to, one.target, one.on_behalf_of]));
  const failed = read.failed ?? (read.found && !grants ? unread(read.found.why) : null);
  if (failed) return <Trouble what="任せているもの" why={failed} again={read.reload} />;
  if (!grants) return <p className="empty">読んでいます。</p>;
  return (
    <>
      <p className="muted">担当ごとの、任せているもの。あなたが自分でできることは、ここには出ない。</p>
      {!grants.length && <p className="empty">任せているものはありません。</p>}
      {byActor(grants).map(([actor, some]) => (
        <section key={actor} aria-label={name(actor)}>
          <h3>{name(actor)}</h3>
          <ul className="given">{some.map((one) => <li key={one.id}><Ref to={one.target} name={name} show={show} /> <span className="tag">{KIND_NAMES[kindOf(one.target)]}</span><Right of={one} name={name} /></li>)}</ul>
        </section>
      ))}
    </>
  );
}

function Shown({ item, show, filter, acts }: { item: Item; show: Show; filter: () => void; acts: (name: Named) => ReactNode }) {
  const d = item.detail ?? {};
  const kind = kindOf(item.ref);
  const name = useNames(refsOf(d));
  const link = (to: string) => <Ref to={to} name={name} show={show} />;
  const links = (title: string, all: (string | null | undefined)[] | undefined) => <Rows title={title} all={(all ?? []).filter((one): one is string => !!one).map(link)} />;
  const report = d.report_in_review ?? d.acceptance?.report;
  const chosen = d.options?.find((one) => one.no === d.conclusion?.choice)?.label;
  return (
    <>
      <h2>{visible(item.title)}</h2>
      <p>
        <span className="tag">{KIND_NAMES[kind]}</span><span className="tag">{stateWords(item.ref, item.state)}</span>
        {!!item.version && <span className="tag">第{item.version}版</span>}{marks(item).map((mark) => <span className="tag" key={mark}>{mark}</span>)}
      </p>
      {acts(name)}
      <Field title="要約" of={item.summary} />
      <Field title="本文" of={d.text} />
      <Rows title="選択肢" all={(d.options ?? []).map((one) => <Choice of={one} recommended={d.recommended} />)} />
      <Field title="推奨のわけ" of={d.recommended_reason} />
      <Rows title="届いた回答" all={(d.answers ?? []).map((one) => <><span className="muted">{one.kind === "counter" ? "質問返し" : "回答"}　{name(one.by)}　{time(one.at)}　{proxyWords(one.proxy)}</span><Text of={one.text} /></>)} />
      {d.conclusion && <><h4>答え</h4><Text of={chosen ?? d.conclusion.text} />{chosen && d.conclusion.text && <Text of={d.conclusion.text} />}<p className="muted">{judged(d.conclusion, name)}</p></>}
      <Field title="当てはまる範囲" of={d.conclusion?.scope} />
      <Field title="いつ決めるか" of={d.deferred_until} />
      <Field title="目的" of={d.purpose} />
      <Field title="目標の状態" of={d.outcome} />
      <Field title="範囲" of={d.scope} />
      <Field title="範囲の外" of={d.out_of_scope} />
      <Field title="取り込み先" of={d.integrate_into} />
      {kind === "task" && (
        <>
          <h4>受入の条件</h4>
          {d.conditions?.length ? <ul>{d.conditions.map((one) => <li key={one.id}>{visible(one.text ?? "（本文なし）")}</li>)}</ul> : <p className="muted">なし</p>}
        </>
      )}
      {kind === "goal" && (
        <>
          <h4>達成の条件</h4>
          {d.criteria?.length ? (
            <ul>
              {d.criteria.map((one) => (
                <li key={one.id}>
                  {visible(one.text ?? "（本文なし）")}　<b>{one.assessed_by ? RESULTS[one.result] ?? one.result : "まだ評価していない"}</b>{one.note && `　${visible(one.note)}`}
                  {one.evidence.map((ref) => <span key={ref}>　根拠：{link(ref)}</span>)}
                  {one.needs_recheck?.map((check) => <p className="warn" key={check.ref + check.code}>確かめ直しが要る：{reviewWords(check.code)}（{name(check.ref)}）</p>)}
                </li>
              ))}
            </ul>
          ) : <p className="muted">なし</p>}
          {d.achievement && <p>達成を確定した：{judged(d.achievement, name)}{d.achievement.note && `　${visible(d.achievement.note)}`}</p>}
        </>
      )}
      {d.needs_review?.map((one) => <p className="warn" key={one.ref + one.code}>確かめ直しが要る：{reviewWords(one.code)}（{name(one.ref)}）</p>)}
      {report && <Reported key={report} from={report} title={d.report_in_review ? "受入を待っている報告" : "受け入れた報告"} conditions={d.conditions ?? []} />}
      {d.acceptance && (
        <p>受け入れた：{judged(d.acceptance, name)}{d.acceptance.task_version !== item.version && `　第${d.acceptance.task_version}版に対して`}{d.acceptance.note && `　${visible(d.acceptance.note)}`}</p>
      )}
      <h3>つながり</h3>
      {links("担当", [d.assignee])}
      {links("依頼者", [d.requester])}
      {links("宛先", [d.to])}
      {links("親の作業", [d.parent])}
      {links("子の作業", d.children)}
      {links("親の目標", d.parents)}
      {links("目標", d.goals)}
      <Rows title="先に終える作業" all={(d.depends_on ?? []).map((one) => <>{link(one.on)}　{one.kind === "integrated" ? "取り込みまで" : "完了まで"}　<b>{one.met ? "済んだ" : "まだ"}</b></>)} />
      <Rows title="待っているもの" all={(d.waits ?? []).map((one) => <>{one.on ? link(one.on) : visible(one.text ?? "（本文なし）")}　<b>{one.cleared ? "済んだ" : "まだ"}</b>{!one.blocks && "　止めてはいない"}</>)} />
      <Rows title="参照する資料" all={(d.inputs ?? []).map((one) => <>{one.title === null ? name(one.ref) : visible(one.title)}　<span className="muted">{stateWords(one.ref, one.state)}{one.changed && "　新しい版がある"}</span></>)} />
      <Rows title="対象" all={(d.targets ?? []).map((one) => <>{link(one.ref)}{one.changed && "　新しい版がある"}</>)} />
      {links("結んだもの", d.links)}
      {links("反映した先", d.reflected_in)}
      {links("Project", d.projects)}
      {links("実行", d.runs)}
      {kind === "task" && d.runs?.map((run) => <RunSettle key={run} run={run} />)}
      {kind === "goal" && <p><button onClick={filter}>この目標の作業を見る</button></p>}
    </>
  );
}

function Opening({ refer, show, filter }: { refer: string; show: Show; filter: () => void }) {
  const { outside } = useView();
  const read = useList<Opened>(`/api/v1/outside?ref=${encodeURIComponent(refer)}`, outside);
  /** 終わりに読めた中身 */
  const last = useRef<Opened>(undefined);
  const why = read.failed ?? (read.found && read.found.state !== "read" ? unread(read.found.why) : null);
  if (!why && read.found) last.current = read.found;
  // 一度読めていれば、読み直せなくても前の中身を出し続ける。差し替えると、開いた欄と書いた文がなくなる
  const found = last.current;
  const trouble = why && <Trouble what="中身" why={found ? `${why}（出しているのは、前に読んだもの）` : why} again={read.reload} />;
  if (!found) return trouble || <p className="empty">読んでいます。</p>;
  const item = found.item;
  if (!item) return trouble || <p className="warn">この対象は、今はない。</p>;
  return (
    <Holding reload={read.reload}>
      {trouble}
      <Shown item={item} show={show} filter={filter} acts={(name) => <Acts item={item} position={found.position} reload={read.reload} name={name} />} />
      {kindOf(refer) !== "question" && <Given target={refer} rev={item.rev} position={found.position} reload={read.reload} />}
    </Holding>
  );
}

export function Jobs() {
  const { server } = useView();
  const [where, setWhere] = useState(kept);
  const set = (part: Partial<Where>) => setWhere((last) => (kept = { ...last, ...part }));
  const picked = where.open.at(-1);
  const detail = useRef<HTMLElement>(null);
  /** 一覧を読んでいた位置。狭い画面で詳細から戻ったときに、ここに戻す */
  const listAt = useRef(0);
  useLayoutEffect(() => {
    const main = document.querySelector("main")!;
    if (detail.current) detail.current.scrollTop = 0;
    // 広い画面では、詳細は画面に留まるので、一覧は動かさない
    if (matchMedia("(max-width: 899px)").matches) main.scrollTop = picked ? 0 : listAt.current;
  }, [picked]);
  if (!server) return <p className="empty">読んでいます。</p>;
  if (!server.connected.wmh) return <p className="empty">WMHをつないでいません。「設定」からつなぐと、ここで仕事を見られます。</p>;
  /** 一覧から選ぶと、たどり直しになる */
  const choose = (ref: string) => {
    if (!picked) listAt.current = document.querySelector("main")!.scrollTop;
    set({ open: [ref] });
  };
  const follow = (ref: string) => set({ open: [...where.open, ref] });
  return (
    <div className={picked ? "jobs picked" : "jobs"}>
      <section className="jobs-list" aria-label="一覧">
        <div role="group" aria-label="種類">
          {TABS.map(([tab, name]) => <button key={tab} aria-pressed={where.tab === tab} onClick={() => set({ tab, state: "", open: [] })}>{name}</button>)}
        </div>
        {where.tab === "given" ? <ByActor show={choose} /> : (
          <>
            <div className="jobs-filter">
              <label>状態
                <select aria-label="状態で絞る" value={where.state} onChange={(e) => set({ state: e.target.value })}>
                  {stateChoices(where.tab).map(([value, name]) => <option key={value} value={value}>{name}</option>)}
                </select>
              </label>
              {where.tab === "task" && <GoalPick goal={where.goal} pick={(goal) => set({ goal })} />}
            </div>
            <NewRecord key={where.tab} kind={where.tab} picked={picked} made={choose} />
            <Records key={`${where.tab} ${where.state} ${where.tab === "task" ? where.goal : ""}`} kind={where.tab} state={where.state} goal={where.goal} picked={picked} show={choose} />
          </>
        )}
      </section>
      {picked && (
        <section className="jobs-detail" aria-label="詳細" ref={detail}>
          <p><button onClick={() => set({ open: where.open.slice(0, -1) })}>{where.open.length > 1 ? "一つ前へ" : "一覧へ戻る"}</button></p>
          <Opening key={picked} refer={picked} show={follow} filter={() => set({ tab: "task", goal: picked, state: "all", open: [] })} />
        </section>
      )}
    </div>
  );
}
