import assert from "node:assert/strict";
import { test } from "node:test";

import { chosen, picks, sends } from "./switching.ts";
import type { SwitchView } from "./types.ts";

const view = (part: Partial<SwitchView>): SwitchView => ({
  first_blocked: null, blocked: [], allow: [], unverified: [], until: null, leave_out: [], thread_denied: false, pending: false,
  sources: [], files: [], outside: false, unconfirmed: [], check: "", ...part,
});
const marks = (first: SwitchView, now: SwitchView) => picks(first, now).map((one) => `${one.turn}:${one.pick}`);

test("前の番号から順にしか選べない", () => {
  const first = view({ blocked: [9, 11, 12] });
  assert.deepEqual(marks(first, first), ["9:open", "11:later", "12:later"]);
  assert.deepEqual(marks(first, view({ allow: [9], blocked: [11, 12] })), ["9:allowed", "11:open", "12:later"]);
});

test("前を渡すと決めて、送れるようになった番号は、印がなくても渡ると出す", () => {
  const first = view({ blocked: [9, 10, 11] });
  assert.deepEqual(marks(first, view({ allow: [9], blocked: [11] })), ["9:allowed", "10:freed", "11:open"]);
});

test("見ても渡せない番号と、その後の番号は、選べない", () => {
  const first = view({ blocked: [9, 10, 11], unverified: [10] });
  assert.deepEqual(marks(first, view({ allow: [9], blocked: [10, 11], unverified: [10] })), ["9:allowed", "10:never", "11:later"]);
});

test("印を外すと、後の番号の印も外れる", () => {
  assert.deepEqual(chosen([9, 11, 10], [9], 11, true), [9, 11]);
  assert.deepEqual(chosen([9, 11, 10], [9, 11, 10], 11, false), [9]);
});

test("渡るものと渡らないものを、番号で言う", () => {
  assert.equal(sends(view({}), "Codex"), "これまでの会話を、Codexに渡す。");
  assert.equal(sends(view({ blocked: [9, 10] }), "Codex"), "これまでの応答は、Codexに渡さない。");
  assert.equal(sends(view({ blocked: [11], until: 10 }), "Codex"), "10番までの会話を、Codexに渡す。11番から後は、渡さない。");
});
