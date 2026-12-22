import { useEffect, useState } from "react";
import { ApiError, fetchThreads, holdThread, setRateLimitPolicy, type RateLimitAction, type Thread } from "./api";
import { actions, policyDisplay, policyKey, resumeLabel, weeklyPercent } from "./rateLimit";
import type { ServerView } from "./useServer";

function reason(error: unknown) {
  if (error instanceof ApiError) {
    if (error.status === 400) return "動作と週間枠の上限を確認してください。";
    if (error.status === 404) return "スレッドが見つかりません。";
    if (error.status === 409) return "アーカイブ済みのスレッドです。";
    if (error.code === "server_outdated") return "サーバーがこの操作に対応していません。";
    return `サーバーがエラーを返しました（HTTP ${error.status}）。`;
  }
  return "サーバーとの接続を確認してください。";
}

export function useRateLimit(thread: Thread, server: ServerView) {
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");
  const [, tick] = useState(0);
  const at = thread.resume_scheduled_at;
  const now = Date.now();
  const resume = resumeLabel(at, now);
  // 通知が来なくても、日付の境目と予約時刻に表示を切り替える。
  const nextChange = resume && typeof at === "number" && at > now
    ? Math.min(at, new Date(now).setHours(24, 0, 0, 0)) : null;
  useEffect(() => {
    if (nextChange === null) return;
    const timer = window.setTimeout(() => tick(n => n + 1), nextChange - Date.now());
    return () => window.clearTimeout(timer);
  }, [nextChange]);

  const display = policyDisplay(thread);
  const id = thread.thread_id;
  async function save(action: RateLimitAction, percent?: number) {
    if (busy || !display.editable) return;
    setBusy(true);
    setNotice("");
    try {
      // 一覧の定期更新より先に別画面で変更されている場合も、古い入力を送らない。
      if (percent !== undefined) {
        const latest = (await fetchThreads(undefined, false)).find(t => t.thread_id === id);
        if (!latest || policyKey(latest) !== policyKey(thread)) {
          setNotice("設定または予約が変わったため、保存を中止しました。最新の状態を確認してください。");
          server.refresh();
          return;
        }
      }
      const updated = await setRateLimitPolicy(id, action, percent);
      server.applyRateLimit(id, {
        rate_limit_action: updated.rate_limit_action,
        auto_resume_weekly_limit_percent: updated.auto_resume_weekly_limit_percent,
        resume_scheduled_at: updated.resume_scheduled_at,
        fallback_pending: updated.fallback_pending,
      });
    } catch (error) {
      setNotice("設定を保存できませんでした。" + reason(error));
      server.refresh();
    } finally {
      setBusy(false);
    }
  }

  async function cancel() {
    if (busy || thread.status === "archived") return;
    setBusy(true);
    setNotice("");
    try {
      const { cancelled } = await holdThread(id);
      if (!cancelled) setNotice("予約はすでにありません。");
      server.applyRateLimit(id, { resume_scheduled_at: null, fallback_pending: false });
    } catch (error) {
      setNotice("予約を取り消せませんでした。" + reason(error));
      server.refresh();
    } finally {
      setBusy(false);
    }
  }

  return { display, busy, notice, dismiss: () => setNotice(""), resume, save, cancel };
}

export type RateLimit = ReturnType<typeof useRateLimit>;

export function Reservation({ thread, policy, switching }: {
  thread: Thread;
  policy: RateLimit;
  switching?: boolean;
}) {
  if (!policy.resume && !thread.fallback_pending) return null;
  return (
    <div className="reservation">
      <div>
        {policy.resume && <div>{policy.resume}</div>}
        {thread.fallback_pending && <div>別プロバイダへの自動切替を予約中</div>}
      </div>
      <button type="button" className="button" disabled={switching || policy.busy || thread.status === "archived"}
        onClick={() => void policy.cancel()}>
        {policy.resume && thread.fallback_pending ? "両方の予約を取り消す" : "予約を取り消す"}
      </button>
    </div>
  );
}

function WeeklyLimit({ policy }: { policy: RateLimit }) {
  const [draft, setDraft] = useState(policy.display.percent);
  const percent = weeklyPercent(draft);
  const invalid = percent === null;
  const unchanged = percent === Number(policy.display.percent);
  return (
    <form onSubmit={event => {
      event.preventDefault();
      if (!invalid && !unchanged) void policy.save("auto_resume", percent);
    }}>
      <div className="actions">
        <label>週間枠の上限 <input type="text" inputMode="numeric" value={draft}
          aria-invalid={invalid} aria-describedby="weekly-hint"
          onChange={event => setDraft(event.target.value)} /> %</label>
        <button className="button" disabled={invalid || unchanged}>保存</button>
      </div>
      {invalid && <div className="problem" role="alert">0〜100 の整数を入力してください。</div>}
    </form>
  );
}

export function RateLimitPolicy({ thread, policy }: { thread: Thread; policy: RateLimit }) {
  const { display, busy } = policy;
  const automatic = thread.rate_limit_action === "auto_resume";
  return (
    <section className="rate-policy" aria-label="利用上限時の動作">
      <fieldset disabled={busy || !display.editable}>
        <legend>利用上限時の動作</legend>
        {display.label === "未取得" && <div>未取得</div>}
        <div className="policy-options">
          {(Object.keys(actions) as RateLimitAction[]).map(action => (
            <label key={action}>
              <input type="radio" name="rate-limit-action" checked={thread.rate_limit_action === action}
                onChange={() => void policy.save(action)} />
              {actions[action]}
            </label>
          ))}
        </div>
        {automatic && display.percent !== "未取得" ? (
          <WeeklyLimit key={policyKey(thread) + busy} policy={policy} />
        ) : display.percent === "未取得" && <div>週間枠の上限　未取得</div>}
        {automatic && (
          <div className="hint" id="weekly-hint">
            週間枠がある場合、使用率が上限以上のときや、使用率が未取得のときは自動再開しません。再開すると利用枠を使います。
          </div>
        )}
      </fieldset>
      <Reservation thread={thread} policy={policy} />
    </section>
  );
}
