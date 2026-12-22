import type { Thread } from "./api";

export function contextDisplay(context: Thread["usage"]["context"]) {
  if (!context) return null;
  const { used, limit } = context;
  if (!Number.isSafeInteger(used) || !Number.isSafeInteger(limit) || used < 0 || limit <= 0) return null;
  const format = (n: number) => n.toLocaleString("ja-JP");
  const percent = (used / limit).toLocaleString("ja-JP", { style: "percent", maximumFractionDigits: 1 });
  const remaining = format(Math.max(0, limit - used));
  return {
    percent,
    detail: `直近の報告で ${format(used)} / ${format(limit)} トークン使用（${percent}）、残り ${remaining} トークン`,
  };
}
