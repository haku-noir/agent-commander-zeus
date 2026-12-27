// 一覧が変わっても、読んでいる所と、押そうとしているボタンを動かさないための部品。
import { type ReactNode, useEffect, useLayoutEffect, useRef, useState } from "react";

import { linger, type Row } from "./yours.ts";

const KEEP = 6000;

/** `held` の間は、なくなったものを消さない（指しているボタンが、詰まって替わるため）。 */
function useLinger<T>(now: { key: string; item: T }[], held: boolean): Row<T>[] {
  const rows = useRef<Row<T>[]>([]);
  const [, redraw] = useState(0);
  const keep = held ? Number.POSITIVE_INFINITY : KEEP;
  rows.current = linger(rows.current, now, Date.now(), keep);
  const first = Math.min(...rows.current.map((row) => row.gone ?? Number.POSITIVE_INFINITY));
  useEffect(() => {
    if (held || !Number.isFinite(first)) return;
    const timer = setTimeout(() => redraw((n) => n + 1), Math.max(first + KEEP - Date.now(), 0) + 20);
    return () => clearTimeout(timer);
  }, [first, held]);
  return rows.current;
}

/** 残している行は、前の高さを保つ。下のボタンが上がらないように。 */
function Held({ gone, children }: { gone: boolean; children: ReactNode }) {
  const box = useRef<HTMLDivElement>(null);
  const height = useRef(0);
  useLayoutEffect(() => {
    if (!gone) height.current = box.current!.offsetHeight;
  });
  return <div ref={box} data-row className={gone ? "gone" : undefined} style={gone ? { minHeight: height.current } : undefined}>{children}</div>;
}

export function Lingering<T>({ title, of, held = false, children }: {
  title?: string; of: { key: string; item: T }[]; held?: boolean; children: (item: T, gone: boolean) => ReactNode;
}) {
  const rows = useLinger(of, held);
  if (!rows.length) return null;
  return (
    <>
      {title && <h2>{title}</h2>}
      {rows.map(({ key, item, gone }) => <Held key={key} gone={gone !== null}>{children(item, gone !== null)}</Held>)}
    </>
  );
}

/** 上に行が足されても、焦点のある行（なければ、見えている初めの行）が、同じ高さに見えるようにする。 */
export function useSteady() {
  const box = useRef<HTMLDivElement>(null);
  const mark = useRef<{ row: Element; top: number } | null>(null);
  const note = () => {
    const rows = [...(box.current?.querySelectorAll("[data-row]") ?? [])];
    const row = document.activeElement?.closest("[data-row]") ?? rows.find((one) => one.getBoundingClientRect().bottom > 0);
    mark.current = row ? { row, top: row.getBoundingClientRect().top } : null;
  };
  useLayoutEffect(() => {
    const { row, top } = mark.current ?? {};
    // スクロールの位置をブラウザが直していれば、ずれは0になる
    if (row?.isConnected) box.current!.closest("main")!.scrollTop += row.getBoundingClientRect().top - top!;
    note();
  });
  useEffect(() => {
    const scroller = box.current?.closest("main");
    scroller?.addEventListener("scroll", note);
    scroller?.addEventListener("focusin", note);
    return () => (scroller?.removeEventListener("scroll", note), scroller?.removeEventListener("focusin", note));
  }, []);
  return box;
}

/** 出てすぐは押せない。続けて押した指やキーが、次に出たものを通さないように。`of` が替わるたびに、数え直す。 */
export function useArmed(of: unknown = null, wait = 700): boolean {
  const [armed, setArmed] = useState<{ of: unknown }>();
  useEffect(() => {
    const timer = setTimeout(() => setArmed({ of }), wait);
    return () => clearTimeout(timer);
  }, [of, wait]);
  return !!armed && armed.of === of;
}
