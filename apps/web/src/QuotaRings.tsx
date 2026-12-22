import { useEffect, useRef, useState } from "react";

import type { ProviderQuota, QuotaWindow } from "./api";
import { ProviderIcon, RefreshIcon } from "./icons";
import { formatClock, providerLabel } from "./labels";
import {
  FIVE_HOUR_MINS,
  WEEKLY_MINS,
  breakdownWindows,
  clampPercent,
  percentText,
  quotaLevel,
  remainingText,
  ringDash,
  worstWindow,
} from "./quota";

const RING_RADIUS = 14;
/** マウスが離れてから、詳細を閉じるまでの間（ミリ秒）。 */
const CLOSE_DELAY_MS = 180;

/** 1 分ごとに進む、いまの時刻。残り時間の表示に使う。 */
function useNow(active: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!active) return;
    setNow(Date.now());
    const timer = window.setInterval(() => setNow(Date.now()), 30_000);
    return () => window.clearInterval(timer);
  }, [active]);
  return now;
}

/** いつも見える印。外側のリングが 5 時間の枠、下の細いバーが週間の枠。 */
function Ring({ entry }: { entry: ProviderQuota }) {
  const windows = entry.snapshot?.windows ?? [];
  const five = worstWindow(windows, FIVE_HOUR_MINS)?.used_percent ?? null;
  const weekly = worstWindow(windows, WEEKLY_MINS)?.used_percent ?? null;
  const dash = ringDash(five, RING_RADIUS);
  const weeklyWidth = clampPercent(weekly);
  return (
    <span className="ring-unit" data-provider={entry.provider}>
      <span className="ring">
        <svg width="34" height="34" viewBox="0 0 34 34" aria-hidden="true" focusable="false">
          <circle className="ring-track" cx="17" cy="17" r={RING_RADIUS} />
          {dash !== null && (
            <circle
              className={`ring-value level-${quotaLevel(five)}`}
              cx="17"
              cy="17"
              r={RING_RADIUS}
              strokeDasharray={dash}
              transform="rotate(-90 17 17)"
            />
          )}
        </svg>
        <ProviderIcon provider={entry.provider} size={16} className="ring-icon" />
        {entry.error && <span className="ring-flag" aria-hidden="true" />}
      </span>
      <span className="mini-bar">
        {weeklyWidth !== null && (
          <span
            className={`mini-fill level-${quotaLevel(weekly)}`}
            style={{ width: `${weeklyWidth}%` }}
          />
        )}
      </span>
      <span className="visually-hidden">
        {providerLabel(entry.provider)}: 5 時間 {percentText(five)}、週間 {percentText(weekly)}
      </span>
    </span>
  );
}

/** 詳細の 1 行。使用率、リセットまでの残り時間、横のバー。 */
function WindowRow({
  label,
  window,
  now,
  small,
}: {
  label: string;
  window: QuotaWindow | null;
  now: number;
  small?: boolean;
}) {
  const used = window?.used_percent ?? null;
  const level = quotaLevel(used);
  const width = clampPercent(used);
  const remaining = remainingText(window?.resets_at_ms, now);
  return (
    <div className={`qrow${small ? " qrow-small" : ""}`}>
      <div className="qrow-head">
        <span className="qrow-label">{label}</span>
        <span className={`qrow-value level-${level}`}>{percentText(used)}</span>
        <span className="qrow-reset">{remaining === null ? "" : `↺ ${remaining}`}</span>
      </div>
      <div
        className="qrow-bar"
        role="meter"
        aria-label={`${label} の使用率`}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={width ?? undefined}
        aria-valuetext={percentText(used)}
      >
        {width !== null && (
          <span className={`qrow-fill level-${level}`} style={{ width: `${width}%` }} />
        )}
      </div>
    </div>
  );
}

function ProviderCard({ entry, now }: { entry: ProviderQuota; now: number }) {
  const windows = entry.snapshot?.windows ?? [];
  const breakdown = breakdownWindows(windows);
  return (
    <section className="qcard" aria-label={`${providerLabel(entry.provider)} の利用枠`}>
      <h3 className="qcard-title">
        <ProviderIcon provider={entry.provider} size={20} />
        {providerLabel(entry.provider)}
      </h3>
      <WindowRow label="5時間" window={worstWindow(windows, FIVE_HOUR_MINS)} now={now} />
      <WindowRow label="週間" window={worstWindow(windows, WEEKLY_MINS)} now={now} />
      {breakdown.length > 0 && (
        <details className="qcard-breakdown">
          <summary>内訳（{breakdown.length}）</summary>
          {breakdown.map((window) => (
            <WindowRow key={window.label} label={window.label} window={window} now={now} small />
          ))}
        </details>
      )}
      {entry.snapshot === null && <p className="qcard-note">まだ取得できていません。</p>}
      {entry.error && (
        <p className="qcard-note qcard-error" role="alert">
          読み取りに失敗しました: {entry.error}
        </p>
      )}
    </section>
  );
}

/**
 * 契約の利用枠を、いつも見える小さなリングで出す。
 * マウスを乗せるか、押すと、プロバイダごとの詳細を開く。
 */
export function QuotaRings({
  quota,
  refreshing,
  onRefresh,
}: {
  quota: ProviderQuota[];
  refreshing: boolean;
  onRefresh: () => void;
}) {
  const [hovered, setHovered] = useState(false);
  const [pinned, setPinned] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const closing = useRef<number | undefined>(undefined);
  const open = hovered || pinned;
  const now = useNow(open);

  // 外を押すか、Esc で閉じる。
  useEffect(() => {
    if (!open) return;
    const onPointer = (event: PointerEvent) => {
      if (!root.current?.contains(event.target as Node)) {
        setPinned(false);
        setHovered(false);
      }
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setPinned(false);
        setHovered(false);
      }
    };
    document.addEventListener("pointerdown", onPointer);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onPointer);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  useEffect(() => () => window.clearTimeout(closing.current), []);

  if (quota.length === 0) return null;

  const observed = quota
    .map((entry) => entry.snapshot?.observed_at_ms ?? 0)
    .reduce((a, b) => Math.max(a, b), 0);

  return (
    <div
      className="quota"
      ref={root}
      onPointerEnter={(event) => {
        // 触って開くときは、押したときの切り替えだけに任せる。
        if (event.pointerType !== "mouse") return;
        window.clearTimeout(closing.current);
        setHovered(true);
      }}
      onPointerLeave={(event) => {
        if (event.pointerType !== "mouse") return;
        closing.current = window.setTimeout(() => setHovered(false), CLOSE_DELAY_MS);
      }}
    >
      <button
        type="button"
        className="quota-rings"
        aria-expanded={open}
        aria-controls="quota-popover"
        aria-label="利用枠の詳細"
        onClick={() => setPinned(!pinned)}
        onFocus={(event) => {
          if (event.target.matches(":focus-visible")) setHovered(true);
        }}
        onBlur={() => setHovered(false)}
      >
        {quota.map((entry) => (
          <Ring key={entry.provider} entry={entry} />
        ))}
      </button>
      {open && (
        <div className="quota-popover" id="quota-popover" role="dialog" aria-label="利用枠の詳細">
          <div className="quota-popover-head">
            <span className="quota-observed">
              {observed > 0 ? `最終更新 ${formatClock(observed)}` : "未取得"}
            </span>
            <button
              type="button"
              className="quota-refresh"
              disabled={refreshing}
              aria-label="利用枠を取得し直す"
              title="利用枠を取得し直す"
              onClick={onRefresh}
            >
              <RefreshIcon size={15} className={refreshing ? "is-spinning" : undefined} />
            </button>
          </div>
          <div className="quota-cards">
            {quota.map((entry) => (
              <ProviderCard key={entry.provider} entry={entry} now={now} />
            ))}
          </div>
        </div>
      )}
    </div>
  );
}
