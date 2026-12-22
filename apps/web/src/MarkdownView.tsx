import { useMemo, useState } from "react";

import { renderMarkdown } from "./markdownRender";

/** 「プレビュー」と「原文」の切り替え。 */
export function ModeToggle({
  raw,
  onChange,
  label = "表示の形",
}: {
  raw: boolean;
  onChange: (raw: boolean) => void;
  label?: string;
}) {
  return (
    <span className="md-toggle" role="group" aria-label={label}>
      <button type="button" aria-pressed={!raw} onClick={() => onChange(false)}>
        プレビュー
      </button>
      <button type="button" aria-pressed={raw} onClick={() => onChange(true)}>
        原文
      </button>
    </span>
  );
}

/** Markdown の文章の本体。`raw` なら、書かれたままの文字を出す。 */
export function MarkdownBody({ source, raw }: { source: string; raw: boolean }) {
  const preview = useMemo(() => (raw ? null : renderMarkdown(source)), [source, raw]);
  return raw ? <pre className="md-raw">{source}</pre> : <>{preview}</>;
}

/** Markdown の文章を、切り替えのボタンつきで出す。最初はプレビュー。 */
export function MarkdownView({ source, className }: { source: string; className?: string }) {
  const [raw, setRaw] = useState(false);
  return (
    <div className={`md-view${className ? ` ${className}` : ""}`}>
      <div className="md-view-head">
        <ModeToggle raw={raw} onChange={setRaw} />
      </div>
      <MarkdownBody source={source} raw={raw} />
    </div>
  );
}
