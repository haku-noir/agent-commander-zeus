// 実行の許可で、何をしようとしているかを文にする。画面の部品から離してあり、単独で試験する。

export interface Step {
  words: string;
  /** コマンド、場所、URL、道具の名前。 */
  target: string | null;
  /** 文と `target` で、何をするかが言い切れる。言い切れなければ、届いたままの中身を初めから開く。 */
  sure: boolean;
  /** ファイルに書く。書く中身は `written` で行にする */
  writes?: boolean;
}

const FILES: Record<string, string> = { read: "ファイルを読む", search: "ファイルを検索する", delete: "ファイルを削除する" };

/** `act` は、サーバーが道具の要求を読み取った形。 */
export function steps(act: unknown): Step[] {
  const of = (typeof act === "object" && act ? act : {}) as Record<string, unknown>;
  const text = (name: string) => (typeof of[name] === "string" ? (of[name] as string) : null);
  const made = (words: string, target: string | null, sure = target !== null) => [{ words, target, sure }];
  const kind = text("do") ?? "";
  if (Object.hasOwn(FILES, kind)) return made(FILES[kind], text("path"));
  switch (kind) {
    case "write":
      // 書く中身は、文にできない
      return made("ファイルを書き換える（書く中身は、下の元の中身）", text("path"), false).map((one) => ({ ...one, writes: true }));
    case "shell":
      return made("コマンドを実行する", text("command"));
    case "web":
      return text("url") === null ? made("Webを検索する（行き先は分からない）", null) : made("外のページを読む", text("url"));
    case "mcp":
      return made("MCPの道具を使う（渡す中身は、下の元の中身）", `${text("server")} の ${text("tool")}`, false);
    case "inner":
      return made("道具を使う（会話の中だけで働き、ファイルにも外にも触れない）", text("name"));
    case "many":
      if (Array.isArray(of.acts) && of.acts.length) return of.acts.flatMap(steps);
  }
  return made("何をするかを読み取れない操作", null);
}

/** 書き換えの中身。`whole` でなければ、行にしていないものがあるので、届いたままの中身も開いて見せる。 */
export interface Written { parts: { name: string; lines: { mark: string; text: string; hidden: boolean }[] }[]; whole: boolean }

/** 行にした中身のほかに、知らなくてよい項目。Codexの、どの呼び出しかの番号 */
const NUMBERS = ["threadId", "turnId", "itemId", "startedAtMs"];

export function written(raw: unknown): Written {
  type Given = Record<string, unknown>;
  const object = (value: unknown) => (typeof value === "object" && value ? value : {}) as Given;
  const list = (value: unknown) => (Array.isArray(value) ? value.map(object) : []);
  const of = object(raw);
  const used = new Set<string>(NUMBERS);
  const parts: Written["parts"] = [];
  const rows = (value: unknown, mark?: string) => {
    if (typeof value !== "string" || !value) return [];
    return value.replace(/\n$/, "").split("\n").map((row) => row.replace(/\r$/, ""))
      .map((row) => (mark ? { mark, text: row, hidden: false } : { mark: "+-@".includes(row[0] || " ") ? row[0] : " ", text: row.slice(1), hidden: false }));
  };
  const add = (name: unknown, lines: Written["parts"][number]["lines"], ...keys: string[]) => {
    parts.push({ name: typeof name === "string" ? name : "", lines });
    keys.forEach((key) => used.add(key));
  };
  // Claude：道具に渡す中身
  const path = of.file_path ?? of.notebook_path;
  if (typeof of.content === "string") add(path, rows(of.content, "+"), "file_path", "content");
  if (typeof of.new_source === "string") add(path, rows(of.new_source, "+"), "notebook_path", "new_source");
  for (const edit of typeof of.old_string === "string" ? [of] : list(of.edits)) {
    add(path, [...rows(edit.old_string, "-"), ...rows(edit.new_string, "+")], "file_path", "old_string", "new_string", "edits");
  }
  // Codex：項目の変更。足すファイルと消すファイルは、差分の形でなく中身だけが届く
  for (const change of list(of.changes)) {
    const kind = object(change.kind);
    const whole = kind.type === "add" ? "+" : kind.type === "delete" ? "-" : undefined;
    add(kind.move_path ? `${change.path} → ${kind.move_path}` : change.path, rows(change.diff, whole), "changes");
  }
  // agy（ACP）：道具の中身にある差分
  for (const one of list(of.content)) if (one.type === "diff") add(one.path, [...rows(one.oldText, "-"), ...rows(one.newText, "+")]);
  const rest = Object.entries(of).some(([key, value]) => !used.has(key) && value !== null && value !== false);
  return { parts, whole: parts.length > 0 && !rest };
}

/** コマンドが会話の作業場所のほかで始まり得るときの、注意の一行。`from` がなければ、作業場所から始まる。 */
export function startsAt(from: { places: string[]; unknown: boolean } | undefined): string | null {
  if (!from) return null;
  const places = from.places.map(visible).join(" または ");
  if (!from.unknown) return `動かす場所：${places}`;
  return places ? `動かす場所は分からない（分かっている候補：${places}）` : "動かす場所は分からない";
}

/** 見えないか、ほかの文字の見え方を変える文字。改行と、ふつうの空白、全角の空白は除く。 */
const HIDDEN = /(?![\n \u3000])[\p{Cc}\p{Cf}\p{Co}\p{Cs}\p{Cn}\p{Zl}\p{Zp}\p{Zs}\p{Default_Ignorable_Code_Point}]/gu;
const NAMES: Record<string, string> = { "\t": "Tab", "\r": "CR" };
/** 続く空白は、後ろの部分を画面の外へ押し出せる。 */
const SPACES = /[ \u3000]{8,}/g;

/** 見えない文字を `⟨…⟩` の印にする。 */
export const visible = (text: string) =>
  text
    .replace(HIDDEN, (one) => `⟨${NAMES[one] ?? `U+${one.codePointAt(0)!.toString(16).toUpperCase().padStart(4, "0")}`}⟩`)
    .replace(SPACES, (run) => `⟨空白 ${run.length}個⟩`);

/** 差分の行。字下げはそのままにして、見えない文字だけを印にする。 */
export const marked = (text: string) =>
  text.replace(HIDDEN, (one) => (one === "\t" ? one : `⟨${NAMES[one] ?? `U+${one.codePointAt(0)!.toString(16).toUpperCase().padStart(4, "0")}`}⟩`));

/** コマンドは、改行の所にも印を付ける。一行に見える複数の命令を、見落とさないように。 */
export const lines = (text: string) => visible(text).replace(/\n/g, "⏎\n");

/** 長いものは、初めだけにする。`omitted` は、省いた文字の数。 */
export function clip(text: string, most = 600, rows = 12): { head: string; omitted: number } {
  const all = Array.from(text);
  let head = all.slice(0, most).join("");
  head = head.split("\n").slice(0, rows).join("\n");
  return { head, omitted: all.length - Array.from(head).length };
}
