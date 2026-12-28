// 代理の記録で、何を記録したか。元の発言と見比べられるように出す。どの文も、信用しない文字。
import { marks } from "./inbox.ts";
import { PeekButton } from "./Peek.tsx";
import { visible } from "./permit.ts";
import { Criteria, type Criterion, Titled } from "./Criteria.tsx";
import { type Content, type Happened, RIGHT_WORDS, STATE_WORDS, eventWords } from "./proxy.ts";
import { Choice, type Item, Shown, Text } from "./Shown.tsx";

/** 前か後の値。公開範囲、参照、状態の名前、版の番号のどれか */
function Value({ of, type }: { of: string; type: string }) {
  if (/^(wmh|kbp):[a-z]+\//.test(of)) return <Titled of={of} />;
  if (of.startsWith("{")) return <>{marks(audience(of)).join("、") || "限りなし"}</>;
  if (type === "version" && /^\d+$/.test(of)) return <>{of}版</>;
  // 直した題や名前は、状態の名前と同じ字でも、そのまま出す
  if (type === "edited") return <>{visible(of)}</>;
  return <>{STATE_WORDS[of] ?? visible(of)}</>;
}

function audience(text: string): { ai?: { all: string; except?: Record<string, string> }; external?: string } {
  try {
    return JSON.parse(text);
  } catch {
    return {};
  }
}

const Event = ({ of }: { of: Happened }) => (
  <li>
    {eventWords(of.type, of.field)}
    {(of.from || of.to) && <>：{of.from ? <Value of={of.from} type={of.type} /> : "（なし）"} → {of.to ? <Value of={of.to} type={of.type} /> : "（なし）"}</>}
    {of.reason && <div>理由：<Text of={of.reason} /></div>}
  </li>
);

export function Recorded({ content }: { content: Content }) {
  switch (content.kind) {
    case "conclusion":
      return (
        <>
          {content.old && <p className="warn">前の版（{content.version}版）の問いについての記録。</p>}
          {content.choice
            ? <p>選んだ答え：{content.choice.no}. <Choice of={content.choice} /></p>
            : <p>選択肢を選ばず、文で決めた。</p>}
          {content.text && <><p className="muted">答えの文</p><Text of={content.text} /></>}
          {content.scope && <p>当てはまる範囲：{visible(content.scope)}</p>}
        </>
      );
    case "answers":
      return (
        <>
          {content.old && <p className="warn">前の版（{content.version}版）の問いへの記録。</p>}
          {content.answers.map((one, n) => <div key={n}><p className="muted">{one.kind === "counter" ? "質問返し" : "回答"}の文</p><Text of={one.text} /></div>)}
        </>
      );
    case "criteria":
      return <Criteria of={content.criteria as Criterion[]} />;
    case "acceptance":
      return (
        <>
          <p>受け入れた報告：{visible(content.title)}　<PeekButton of={content.report} /></p>
          {content.meets_current && <p>古い版の報告を、今の版の条件も満たすとして受け入れた。</p>}
          {content.note && <p>ひとこと：{visible(content.note)}</p>}
        </>
      );
    case "returned":
      return (
        <>
          <p>{content.withdrawn ? "受入を取り消した報告" : "差し戻した報告"}：{visible(content.title)}　<PeekButton of={content.report} /></p>
          <p className="muted">理由と直す所</p>
          <Text of={content.reason} />
        </>
      );
    case "grant":
      return (
        <>
          {content.grants.map((one, n) => (
            <div key={n}>
              <p>{one.revoked ? "取り消した権利" : "任せた権利"}：{RIGHT_WORDS[one.right] ?? visible(one.right)}　相手：{visible(one.name)}{one.may_delegate && "（さらに任せられる）"}{one.on_behalf_of && `　${visible(one.on_behalf_of)}宛ての問いについて`}</p>
              {one.revoked && one.reason && <><p className="muted">取り消した理由</p><Text of={one.reason} /></>}
            </div>
          ))}
        </>
      );
    case "events":
      return (
        <>
          {content.condition && <><p className="muted">いつ決めるか（条件）</p><Text of={content.condition} /></>}
          <ul>{content.events.map((one, n) => <Event key={n} of={one} />)}</ul>
          {content.made && <><p className="muted">この操作で作った版の中身（題は、今のもの）</p><Shown kind="other" item={content.made as unknown as Item} /></>}
        </>
      );
    case "decision":
      return (
        <p>
          {content.result === "accepted" ? "採用した" : content.result === "returned" ? "差し戻した" : "却下した"}変更案　<PeekButton of={content.proposal} />
        </p>
      );
    default:
      return null;
  }
}
