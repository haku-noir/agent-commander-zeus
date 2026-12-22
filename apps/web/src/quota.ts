// 利用枠の表示のための計算。画面の部品から切り離して、試験できるようにしてある。

/** 利用枠 1 つのうち、ここで使う欄。 */
export interface WindowLike {
  label: string;
  window_mins: number | null;
  used_percent: number | null;
  resets_at_ms: number | null;
}

export const FIVE_HOUR_MINS = 300;
export const WEEKLY_MINS = 10_080;

/** 使用率の段階。分からないときは `unknown` で、0% とは扱わない。 */
export type QuotaLevel = "unknown" | "ok" | "warn" | "bad";

const WARN_FROM = 70;
const BAD_FROM = 85;

export function quotaLevel(percent: number | null | undefined): QuotaLevel {
  if (percent === null || percent === undefined || Number.isNaN(percent)) return "unknown";
  if (percent >= BAD_FROM) return "bad";
  if (percent >= WARN_FROM) return "warn";
  return "ok";
}

/**
 * 同じ長さの枠のうち、いちばん使っているもの。
 * どれも割合が分からなければ、分からないままの枠を返す。その長さの枠が無ければ `null`。
 */
export function worstWindow<T extends WindowLike>(windows: T[], mins: number): T | null {
  const same = windows.filter((window) => window.window_mins === mins);
  if (same.length === 0) return null;
  return same.reduce((a, b) => ((b.used_percent ?? -1) > (a.used_percent ?? -1) ? b : a));
}

/** 使用率を、0〜100 に収める。分からなければ `null` のまま。 */
export const clampPercent = (percent: number | null | undefined): number | null =>
  quotaLevel(percent) === "unknown" ? null : Math.max(0, Math.min(100, percent as number));

/** 使用率の文字。分からないときは「未取得」。 */
export const percentText = (percent: number | null | undefined): string => {
  const value = clampPercent(percent);
  return value === null ? "未取得" : `${Math.round(value)}%`;
};

const two = (value: number) => String(value).padStart(2, "0");

/**
 * リセットまでの残り時間。1 日より短ければ `1h 42m`、長ければ `3d 08h` の形。
 * 時刻が分からない、またはもう過ぎていれば `null`。
 */
export function remainingText(resetsAtMs: number | null | undefined, nowMs: number): string | null {
  if (resetsAtMs === null || resetsAtMs === undefined) return null;
  const minutes = Math.floor((resetsAtMs - nowMs) / 60_000);
  if (!Number.isFinite(minutes) || minutes <= 0) return null;
  const days = Math.floor(minutes / 1440);
  const hours = Math.floor((minutes % 1440) / 60);
  return days > 0 ? `${days}d ${two(hours)}h` : `${hours}h ${two(minutes % 60)}m`;
}

/** 円のリングを、使用率の分だけ塗るための `stroke-dasharray`。分からなければ `null`。 */
export function ringDash(percent: number | null | undefined, radius: number): string | null {
  const value = clampPercent(percent);
  if (value === null) return null;
  const around = 2 * Math.PI * radius;
  const filled = (around * value) / 100;
  return `${filled.toFixed(2)} ${(around - filled).toFixed(2)}`;
}

/**
 * 主な 2 つの枠（5 時間、週間）に出した分のほかに、内訳として出す枠。
 * 同じ長さの枠が 1 つだけで、それを主な枠として出しているなら、繰り返さない。
 */
export function breakdownWindows<T extends WindowLike>(windows: T[]): T[] {
  const shown = new Set<T>();
  for (const mins of [FIVE_HOUR_MINS, WEEKLY_MINS]) {
    const same = windows.filter((window) => window.window_mins === mins);
    if (same.length === 1) shown.add(same[0]);
  }
  return windows.filter((window) => !shown.has(window));
}
