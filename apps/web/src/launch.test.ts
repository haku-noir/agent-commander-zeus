import assert from "node:assert/strict";
import { test } from "node:test";
import { launchBody } from "./launch.ts";

test("起動本文に選択した種別の ID だけを入れる", () => {
  const cwd = "<folder>";
  assert.deepEqual(launchBody("set:s", cwd), { cwd, set_id: "s" });
  assert.deepEqual(launchBody("template:t", cwd), { cwd, template_id: "t" });
  for (const invalid of ["", "set:", "unknown:t"]) assert.throws(() => launchBody(invalid, cwd));
});
