// WMHとKBPの様子から、次にできることを決める。

export interface Product {
  name: "wmh" | "kbp"; linked: boolean; usable: boolean; program: string | null;
  state: "fits" | "other" | "unknown"; version: string | null; why: string | null; data: "ready" | "missing" | "unknown";
}

export interface Found { products: Product[]; user_actor: string | null; automation_actor: string | null; kbp_user: string | null }

/** `absent`：使える実行ファイルがない。`unclear`：データの様子を確かめられない */
export function productState({ state, data }: Product): "absent" | "unclear" | "missing" | "ready" {
  if (state !== "fits") return "absent";
  return data === "unknown" ? "unclear" : data;
}

const of = (found: Found, name: Product["name"]) => found.products.find((one) => one.name === name)!;

/** KBPのデータの作り方。WMHの人がいれば、その人を管理者にする。WMHにデータがあるなら、先につなぐ */
export function kbpCanStart(found: Found): "actor" | "wmh_first" | "name" {
  if (productState(of(found, "wmh")) !== "ready") return "name";
  return found.user_actor ? "actor" : "wmh_first";
}

/** KBPだけで使っていた名前が、まだWMHの担当につながっていない */
export const needsRejoin = (found: Found) => !!found.user_actor && !!found.kbp_user && of(found, "kbp").linked;

/** 2〜4が済んでいる：何かをつないでいて、使えるものを残していない */
export const productsDone = (found: Found) =>
  found.products.some((one) => one.linked) && !needsRejoin(found) && found.products.every((one) => one.linked || productState(one) === "absent");
