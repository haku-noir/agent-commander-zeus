// 値を、画面に出す言葉にする。

export const ROLE_LABEL: Record<string, string> = {
  coordinator: "統括",
  worker: "作業",
  reviewer: "レビュー",
  free: "フリー",
};

export const ACTIVITY_LABEL: Record<string, string> = {
  running: "実行中",
  waiting_approval: "回答待ち",
  stopped: "停止",
  idle: "待機",
};

const PROVIDER: Record<string, string> = {
  claude: "Claude",
  codex: "Codex",
  agy: "Agy",
};

/** プロバイダの名前を、画面に出す形にする。 */
export const providerLabel = (provider: string | null) =>
  provider === null ? "プロバイダ未定" : (PROVIDER[provider] ?? provider);

const PROVIDER_PRODUCT: Record<string, string> = {
  claude: "Claude",
  codex: "Codex",
  agy: "Antigravity",
};

/** プロバイダの名前を、ボタンに出す製品の名前にする。 */
export const providerProduct = (provider: string) => PROVIDER_PRODUCT[provider] ?? provider;

/** 時刻を、利用者の地域の書き方で出す。 */
export function formatTime(value: string | number | null): string {
  if (value === null) return "";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "";
  return date.toLocaleString(undefined, {
    month: "numeric",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

/** 時刻を、時と分だけで出す。 */
export function formatClock(value: string | number | null): string {
  if (value === null) return "";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "";
  return date.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
}

/** トークンの数を、桁区切りで出す。記録が無ければ「記録なし」。 */
export const formatTokens = (value: number | null) =>
  value === null ? "記録なし" : value.toLocaleString();

/** 換算額を、ドルで出す。記録が無ければ「記録なし」。 */
export const formatCost = (value: number | null) =>
  value === null ? "記録なし" : `$${value.toFixed(value < 1 ? 4 : 2)}`;

/** いまのモデルと努力度を、短い 1 行にする。決まっていない欄は「既定」。 */
export const modelLine = (model: string | null, effort: string | null) =>
  `${model ?? "既定のモデル"} / ${effort ?? "既定"}`;
