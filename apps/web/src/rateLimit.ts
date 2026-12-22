import type { RateLimitAction, Thread } from "./api";

export const actions = {
  manual: "手動",
  auto_resume: "解除後に自動再開",
  auto_fallback: "別プロバイダへ自動引継ぎ",
} satisfies Record<RateLimitAction, string>;

export function weeklyPercent(input: string) {
  if (!/^\d+$/.test(input)) return null;
  const value = Number(input);
  return value <= 100 ? value : null;
}

export function policyDisplay(thread: Partial<Thread>) {
  const action = thread.rate_limit_action;
  const value = thread.auto_resume_weekly_limit_percent;
  const known = action && Object.hasOwn(actions, action);
  const percent = typeof value === "number" ? weeklyPercent(String(value)) : null;
  return {
    label: known ? actions[action] : "未取得",
    percent: percent === null ? "未取得" : String(percent),
    editable: thread.status !== "archived" && !!known && percent !== null,
  };
}

// 動作だけの変更には、入力中の割合を含めない。
export function policyBody(action: RateLimitAction, percent?: number) {
  if (percent === undefined) return { rate_limit_action: action };
  if (action !== "auto_resume" || weeklyPercent(String(percent)) === null) {
    throw new RangeError("週間枠の上限が不正です。");
  }
  return { rate_limit_action: action, auto_resume_weekly_limit_percent: percent };
}

// 定期取得で同じ値が届いたときだけ、打ちかけの値を残す。
export function policyKey(thread: Thread) {
  return JSON.stringify([thread.thread_id, thread.status === "archived", thread.rate_limit_action,
    thread.auto_resume_weekly_limit_percent, thread.resume_scheduled_at, thread.fallback_pending]);
}

export function resumeLabel(at: Thread["resume_scheduled_at"], now: number) {
  if (typeof at !== "number" || !Number.isFinite(new Date(at).getTime())) return null;
  if (at <= now) return "まもなく再開を確認します";
  const date = new Date(at);
  const day = date.toDateString() === new Date(now).toDateString()
    ? "" : `${date.getMonth() + 1}/${date.getDate()} `;
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${day}${pad(date.getHours())}:${pad(date.getMinutes())} に自動再開を予約中`;
}
