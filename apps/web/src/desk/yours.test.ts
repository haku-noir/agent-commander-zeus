import assert from "node:assert/strict";
import { test } from "node:test";

import { bundles } from "./notices.ts";
import { clip, lines, marked, startsAt, steps, visible, written } from "./permit.ts";
import type { Approval, Talk, Turn } from "./types.ts";
import { approvalGroups, linger, talkGroups, unsure } from "./yours.ts";

const approval = (id: string, kind: string, at: string, more: Partial<Approval> = {}) =>
  ({ id, kind, state: "waiting", created_at: at, push: null, subject: {}, thread: "t", turn: 1, answer: null, ...more }) as Approval;

const talk = (id: string, more: Partial<Talk> = {}) =>
  ({ id, holds: [], unknown: 0, archived_at: null, last_at: null, created_at: id, ...more }) as Talk;

test("許可、問い、pushに分け、古い順にする。答えたものは出さないが、送り終えていないpushは出す", () => {
  const push = (send_state: string | null) => ({ send_state }) as Approval["push"];
  const found = approvalGroups([
    approval("2", "run", "02"), approval("1", "tool", "01"), approval("3", "ask", "03"),
    approval("4", "push", "04", { push: push(null) }), approval("5", "push", "05", { state: "allowed", push: push("unknown") }),
    approval("6", "push", "06", { state: "allowed", push: push("sent") }), approval("7", "run", "07", { state: "denied" }),
  ]);
  assert.deepEqual(Object.values(found).map((list) => list.map((one) => one.id)), [["1", "2"], ["3"], ["4", "5"]]);
});

test("会話の組。保管した会話は出さず、送ってよいかの確認は、ほかの止まりに入れない", () => {
  const hold = (reason: string) => ({ reason, peer: null, until: null });
  const found = talkGroups([
    talk("b", { unknown: 1, holds: [hold("confirm_send"), hold("cannot_start"), hold("stopped")] }),
    talk("a", { unknown: 1, archived_at: "x" }),
    talk("c", { holds: [hold("actor_pending")] }),
    talk("d", { holds: [hold("actor_pending")], registering: { name: "n", state: "refused", code: null, message: null, trouble: null } }),
  ]);
  assert.deepEqual(found.unknown.map((one) => one.id), ["b"]);
  assert.deepEqual(found.confirm.map((one) => one.id), ["b"]);
  assert.deepEqual(found.stops.map((one) => `${one.talk.id} ${one.hold.reason}`), ["b cannot_start", "d actor_pending"]);
});

test("届いたか分からないTurnと差し込み", () => {
  const input = (id: string, steer: string | null, withdrawn = false) => ({ id, steer, withdrawn });
  const found = unsure([
    { number: 1, state: "unknown", inputs: [input("a", null), input("b", null, true)] },
    { number: 2, state: "completed", inputs: [input("c", "unknown")] },
  ] as Turn[]);
  assert.deepEqual(found.map(({ turn, input, inputs }) => [turn, input, inputs.map((one) => one.id)]), [[1, null, ["a"]], [2, "c", ["c"]]]);
});

test("なくなった行は、しばらく同じ所に残り、新しい行は下に足す", () => {
  const now = (...keys: string[]) => keys.map((key) => ({ key, item: key }));
  const keys = (rows: { key: string; gone: number | null }[]) => rows.map((row) => (row.gone === null ? row.key : `(${row.key})`));
  const first = linger([], now("a", "b"), 0, 100);
  // 古い順では上に来るものも、下に足す
  const second = linger(first, now("z", "b"), 10, 100);
  assert.deepEqual(keys(second), ["(a)", "b", "z"]);
  assert.deepEqual(keys(linger(second, now("z", "b"), 109, 100)), ["(a)", "b", "z"]);
  assert.deepEqual(keys(linger(second, now("z", "b"), 110, 100)), ["b", "z"]);
});

test("何をするかを文にする。言い切れないものは、そう分かる", () => {
  const found = steps({ do: "many", acts: [{ do: "shell", command: "ls" }, { do: "mcp", server: "s", tool: "t" }, { do: "web" }, { do: "new_kind" }] });
  assert.deepEqual(found.map((one) => [one.words.slice(0, 7), one.target, one.sure]), [
    ["コマンドを実行", "ls", true], ["MCPの道具を", "s の t", false], ["Webを検索す", null, false], ["何をするかを読", null, false],
  ]);
  assert.equal(steps(null)[0].sure, false);
  // 書く中身は文にできないので、元の中身を開く
  const [write] = steps({ do: "write", path: "a" });
  assert.match(write.words, /書く中身は、下の元の中身/);
  assert.equal(write.sure, false);
  assert.equal(steps({ do: "many", acts: [] })[0].sure, false);
});

test("見えない文字と、続く空白と、改行は、印にする", () => {
  assert.equal(visible("a\u202eb\tc\r\u200b\u00a0\u0007\u3164"), "a⟨U+202E⟩b⟨Tab⟩c⟨CR⟩⟨U+200B⟩⟨U+00A0⟩⟨U+0007⟩⟨U+3164⟩");
  assert.equal(visible("日本語　の 文"), "日本語　の 文");
  assert.equal(visible(`ls${" ".repeat(9)}; rm`), "ls⟨空白 9個⟩; rm");
  assert.equal(lines("a\nb"), "a⏎\nb");
  // 差分の行は、字下げを残す
  assert.equal(marked("\t    x\u202e        y\r"), "\t    x⟨U+202E⟩        y⟨CR⟩");
});

test("作業場所のほかで始まるコマンドは、場所を言う。分からないものは、分からないと言う", () => {
  assert.equal(startsAt(undefined), null);
  assert.equal(startsAt({ places: ["/x"], unknown: false }), "動かす場所：/x");
  assert.equal(startsAt({ places: ["/x", "/y\u202e"], unknown: false }), "動かす場所：/x または /y⟨U+202E⟩");
  assert.equal(startsAt({ places: [], unknown: true }), "動かす場所は分からない");
  assert.equal(startsAt({ places: ["/x"], unknown: true }), "動かす場所は分からない（分かっている候補：/x）");
});

test("長いものと行の多いものは、省いた数を返す", () => {
  assert.deepEqual(clip("abc"), { head: "abc", omitted: 0 });
  assert.equal(clip("x".repeat(601)).omitted, 1);
  assert.equal(clip("x\n".repeat(13)).head.split("\n").length, 12);
  assert.deepEqual(clip("𠮷".repeat(5), 3), { head: "𠮷𠮷𠮷", omitted: 2 });
  assert.deepEqual(clip("a\nb\nc", 100, 2), { head: "a\nb", omitted: 2 });
});

test("知らせは会話ごとにまとめ、読んでいないもののある組を上にする", () => {
  const notice = (id: string, thread: string | null, at: string, read = true) => ({ id, thread, at, read, kind: "agent", body: null });
  const found = bundles([notice("1", "a", "01", false), notice("2", null, "03"), notice("3", "a", "02"), notice("4", "b", "04")]);
  assert.deepEqual(found.map((one) => [one.thread, one.notices.map((n) => n.id), one.unread]), [["a", ["3", "1"], ["1"]], ["b", ["4"], []], [null, ["2"], []]]);
});

test("書き換えの中身は、行にする。行にしていないものがあれば、全部とは言わない", () => {
  const rows = (raw: unknown) => written(raw).parts.flatMap((part) => part.lines.map((line) => line.mark + line.text));
  assert.deepEqual(rows({ file_path: "a", content: "一\r\n二\n" }), ["+一", "+二"]);
  assert.equal(written({ file_path: "a", content: "一" }).whole, true);
  assert.deepEqual(rows({ file_path: "a", old_string: "古", new_string: "新", replace_all: false }), ["-古", "+新"]);
  assert.equal(written({ file_path: "a", old_string: "古", new_string: "新", replace_all: true }).whole, false);
  assert.deepEqual(rows({ file_path: "a", edits: [{ old_string: "1", new_string: "2" }] }), ["-1", "+2"]);
  const codex = { itemId: "i", reason: null, changes: [{ path: "a", kind: { type: "update" }, diff: "@@ -1 +1 @@\n-古\n+新\n 同じ" }, { path: "b", kind: { type: "add" }, diff: "-箇条" }] };
  assert.deepEqual(rows(codex), ["@@ -1 +1 @@", "-古", "+新", " 同じ", "+-箇条"]);
  assert.equal(written(codex).whole, true);
  assert.equal(written({ ...codex, grantRoot: "/x" }).whole, false);
  assert.deepEqual(rows({ title: "t", content: [{ type: "diff", path: "a", oldText: null, newText: "n" }] }), ["+n"]);
  assert.deepEqual(written({ command: "x" }), { parts: [], whole: false });
});
