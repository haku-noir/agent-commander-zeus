// WMHとKBPの様子から、次にできることを決める。

export interface Product {
  name: "wmh" | "kbp"; linked: boolean; usable: boolean; program: string | null;
  state: "fits" | "other" | "unknown"; version: string | null; why: string | null; data: "ready" | "missing" | "unknown";
  /** つないでいるのに、WMHを読む自動処理の担当がWMHにいない */
  automation_lost?: boolean;
  /** KBPの担当を付け替えた後の、WMHの報告と文書の読み直しが残っている */
  unsearched?: boolean;
}

export interface Found { products: Product[]; user_actor: string | null; automation_actor: string | null; kbp_user: string | null }

/** `absent`：使える実行ファイルがない。`unclear`：データの様子を確かめられない */
export function productState({ state, data }: Product): "absent" | "unclear" | "missing" | "ready" {
  if (state !== "fits") return "absent";
  return data === "unknown" ? "unclear" : data;
}

/** つないだかと、つないだまま使えるか。使えないのに「つないでいる」とだけは出さない */
export function linkWords(product: Product) {
  if (!product.linked) return "つないでいない";
  if (productState(product) === "absent") return "つないでいるが、使えない";
  return product.automation_lost ? "つないでいるが、読めない" : "つないでいる";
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
