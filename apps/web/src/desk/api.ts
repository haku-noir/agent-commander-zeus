// サーバーの口を呼ぶ。鍵は、ブラウザの保存場所に置き、呼び出しの見出しにだけ付ける。

const KEY = "acz.key";

/** 断られた。何も変わっていない。 */
export class Refused extends Error {
  readonly code: string;
  /** 先に要るものの名前 */
  readonly needs: string[];
  readonly detail?: unknown;
  constructor(code: string, message: string, needs: string[] = [], detail?: unknown) {
    super(message);
    this.code = code;
    this.needs = needs;
    this.detail = detail;
  }
}

/** 答えを聞けない。行われたかは分からない。 */
export class Silent extends Error {}

export const hasKey = () => localStorage.getItem(KEY) !== null;

/** `stop` で、答えを待つのをやめる。 */
export async function ask<T>(method: string, path: string, body?: object, stop?: AbortSignal): Promise<T> {
  const key = localStorage.getItem(KEY);
  const headers: Record<string, string> = body ? { "Content-Type": "application/json" } : {};
  if (key) headers.Authorization = `Bearer ${key}`;
  let answer: Response;
  let said: Said;
  try {
    const late = AbortSignal.timeout(90_000);
    const signal = stop ? AbortSignal.any([late, stop]) : late;
    answer = await fetch(path, { method, headers, signal, cache: "no-store", redirect: "error", body: body && JSON.stringify(body) });
    said = await answer.json();
  } catch {
    throw new Silent("サーバーの返事がない");
  }
  if (answer.ok) return said as T;
  throw unfit(answer.status, said, key);
}

interface Said { error?: string; message?: string; needs?: string[]; detail?: unknown }

function unfit(status: number, said: Said, key: string | null): Error {
  // ほかのタブが新しい鍵を置いていれば、それは残す
  if (status === 401 && key && localStorage.getItem(KEY) === key) localStorage.removeItem(KEY);
  if (status >= 500) return new Silent(said.message ?? "サーバーの中で誤りが起きた");
  return new Refused(said.error ?? "", said.message ?? `断られた（${said.error}）`, said.needs, said.detail);
}

/** 中身そのものを、送るか受ける。大きいので、電話からでも終わるように長く待つ。 */
export async function transfer(method: string, path: string, body?: Blob): Promise<Response> {
  const key = localStorage.getItem(KEY);
  const headers: Record<string, string> = key ? { Authorization: `Bearer ${key}` } : {};
  let answer: Response;
  try {
    answer = await fetch(path, { method, headers, body, signal: AbortSignal.timeout(600_000), cache: "no-store", redirect: "error" });
  } catch {
    throw new Silent("サーバーの返事がない");
  }
  if (answer.ok) return answer;
  throw unfit(answer.status, await answer.json().catch(() => ({})), key);
}

/** リンクの符号を取り出し、すぐアドレス欄と履歴から消す。 */
export function takeCode(): string | null {
  const code = /^#open=([0-9a-f]+)$/.exec(location.hash)?.[1] ?? null;
  if (location.hash) history.replaceState(null, "", location.pathname);
  return code;
}

export async function remember(code: string): Promise<void> {
  const { key } = await ask<{ key: string }>("POST", "/api/v1/browsers", { code, name: browserName(navigator.userAgent) });
  localStorage.setItem(KEY, key);
}

export function browserName(agent: string): string {
  const first = (names: string[]) => names.find((name) => agent.includes(name));
  const browser = { "Edg": "Edge", "Firefox": "Firefox", "Chrome": "Chrome", "Safari": "Safari" }[first(["Edg", "Firefox", "Chrome", "Safari"]) ?? ""];
  return `${browser ?? "ブラウザ"}（${first(["iPhone", "iPad", "Android", "Windows", "Mac", "Linux"]) ?? "端末"}）`;
}

/** 操作ID（ULID）。時刻48ビットと、乱数80ビット。 */
export function newOperation(now = Date.now(), random = crypto.getRandomValues(new Uint8Array(10))): string {
  let number = random.reduce((sum, byte) => (sum << 8n) | BigInt(byte), BigInt(now));
  let text = "";
  for (let at = 0; at < 26; at++, number >>= 5n) text = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"[Number(number & 31n)] + text;
  return text;
}

/** 答えを聞けなければ、間を空けて、同じものを送り直す。 */
async function insist<T>(send: () => Promise<T>, waits: number[]): Promise<T> {
  for (const wait of waits) {
    try {
      return await send();
    } catch (error) {
      if (!(error instanceof Silent)) throw error;
    }
    await new Promise((done) => setTimeout(done, wait));
  }
  return send();
}

const WAITS = [500, 1000, 2000, 4000, 8000];
const unanswered = new Map<string, string>();

/**
 * 変える。答えを聞けないうちは、同じ内容には同じ操作IDを使うので、もう一度押しても二度は行われない。
 */
export async function change<T>(method: string, path: string, body: object, waits = WAITS): Promise<T> {
  const same = `${method} ${path} ${JSON.stringify(body)}`;
  const operation = unanswered.get(same) ?? newOperation();
  unanswered.set(same, operation);
  try {
    const done = await insist(() => ask<T>(method, path, { ...body, operation }), waits);
    unanswered.delete(same);
    return done;
  } catch (error) {
    if (error instanceof Refused) unanswered.delete(same);
    throw error;
  }
}

/** 一度だけ決まるか、何度行っても同じもの。操作IDは要らない。 */
export const settle = <T>(path: string, body?: object, waits = WAITS) => insist(() => ask<T>("POST", path, body), waits);
