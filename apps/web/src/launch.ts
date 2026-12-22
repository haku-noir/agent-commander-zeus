import type { LaunchInput } from "./api";

/** 起動モードの欄の値（`set:<ID>` か `template:<ID>`）から、起動の要求を作る。 */
export function launchBody(mode: string, cwd: string): LaunchInput {
  const match = /^(set|template):(.+)$/.exec(mode);
  if (!match) throw new Error("起動モードを選び直してください。");
  return match[1] === "set" ? { cwd, set_id: match[2] } : { cwd, template_id: match[2] };
}
