// WMHとKBPを、見つけて、データを作り、つなぐ、外す。初めの設定と設定の画面で、同じものを開く。
import { type ReactNode, useState } from "react";

import { Refused, change } from "./api.ts";
import { Confirm, useList } from "./opsParts.tsx";
import { useAct } from "./parts.tsx";
import { type Found, type Product, kbpCanStart, linkWords, needsRejoin, productState } from "./products.ts";
import { UserActor } from "./UserActor.tsx";

const SHOWN = { wmh: "WMH", kbp: "KBP" };

/** つないだまま使えないと、何が止まるか */
const STOPS = {
  wmh: "つないだままでは、WMHの判断を読めず、会話に仕事の中身を渡せず、新しい担当も登録できません。毎日の控えにも、WMHの分が欠けます。",
  kbp: "つないだままでは、KBPの判断を読めず、会話にKBPの知識を渡せません。毎日の控えにも、KBPの分が欠けます。",
};

/** WMHをつないだら、つないであるKBPもつなぎ直す。KBPが、利用者を担当として知るように */
const rejoined = async (found: Found) => {
  if (found.products.some((one) => one.name === "kbp" && one.linked)) await change("POST", "/api/v1/products/kbp/link", {});
};

const relinkWmh = async (found: Found) => {
  await change("POST", "/api/v1/products/wmh/link", { user_actor: found.user_actor });
  await rejoined(found);
};

/** 自動処理の担当がWMHにいないときの、わけと直し方。直した後に残ることがあれば、その文を返す */
const LOST: Record<Product["name"], { why: string; relink: (found: Found) => Promise<string | void> }> = {
  wmh: {
    why: "WMHに、ACZの自動処理の担当がいません（WMHを、担当ができる前の控えに戻すと起きます）。このため、WMHの判断を読めません。つなぎ直すと、担当を作り直します。",
    relink: relinkWmh,
  },
  kbp: {
    why: "KBPがWMHを読むときに使う、自動処理の担当がWMHにいません（WMHを、担当ができる前の控えに戻すと起きます）。このため、KBPの判断を読めず、WMHで厳しくした公開範囲もKBPに伝わりません。つなぎ直すと、担当を作り直してKBPに渡します。KBPは続けてWMHを読み直します。",
    // KBPは新しい担当を名乗ってWMHに尋ねるので、WMHの側も失われていれば、先につなぎ直す
    relink: async (found) => {
      if (found.products.some((one) => one.name === "wmh" && one.automation_lost)) await relinkWmh(found);
      const told = await change<{ unsearched?: string }>("POST", "/api/v1/products/kbp/automation", { user_actor: found.user_actor });
      return told.unsearched;
    },
  },
};

/** つないでいるのに使えない製品の、何が足りないかと直し方。設定と「あなたの番」で、同じものを出す */
function Broken({ found, name, done }: { found: Found; name: Product["name"]; done: () => Promise<unknown> }) {
  const product = found.products.find((one) => one.name === name);
  const [left, setLeft] = useState<string>();
  if (!product?.linked) return null;
  if (productState(product) === "absent") return (
    <>
      <p className="warn">{STOPS[name]}</p>
      <p className="muted">入れてある場所が違うときは、<code>acz.toml</code> の <code>[programs]</code> の <code>{name}</code> に実行ファイルの場所を書いて、ACZを始め直してください。使わないなら、設定の「WMHとKBP」の「外す…」で外せます。</p>
    </>
  );
  if (!product.automation_lost) return left ? <p className="warn">{left}</p> : null;
  const { why, relink } = LOST[name];
  return (
    <>
      <p className="warn">{why}</p>
      <Button label={`${SHOWN[name]}をつなぎ直す`} done={done} work={async () => setLeft((await relink(found)) || undefined)} />
    </>
  );
}

/** 「あなたの番」で、製品を取得できないときに、足りないものを出す。直したら `after` */
export function Cause({ name, after }: { name: Product["name"]; after: () => unknown }) {
  const { found, reload } = useList<Found>("/api/v1/products");
  return found ? <Broken found={found} name={name} done={async () => { await reload(); after(); }} /> : null;
}

export function Products() {
  const { found, failed, reload } = useList<Found>("/api/v1/products");
  /** KBPのデータを作るときに書いた名前。つなぐときに、もう一度は尋ねない */
  const [typed, setTyped] = useState("");
  if (!found) return <p className={failed ? "warn" : "empty"}>{failed ?? "WMHとKBPを探しています。"}</p>;
  const of = (name: Product["name"]) => found.products.find((one) => one.name === name)!;
  const [wmh, kbp] = [of("wmh"), of("kbp")];
  const rejoin = async () => {
    try {
      await rejoined(found);
    } finally {
      await reload();
    }
  };
  return (
    <>
      <h2>WMHとKBP</h2>
      {needsRejoin(found) && <Rejoin done={reload} />}
      <Card product={wmh} found={found} done={reload}>
        {productState(wmh) === "missing" && <Begin done={reload} path="wmh" label="WMHで使う、あなたの名前" />}
        {productState(wmh) === "ready" && <UserActor now={found.user_actor} linked={wmh.linked} after={rejoin} />}
      </Card>
      <Card product={kbp} found={found} done={reload}>
        {productState(kbp) === "missing" && (kbpCanStart(found) === "actor"
          ? <Button label="KBPのデータを作る" done={reload} work={() => change("POST", "/api/v1/products/kbp/init", { user_actor: found.user_actor })} />
          : kbpCanStart(found) === "wmh_first"
            ? <p className="muted">先に、上でWMHをつないでください。</p>
            : <Begin done={reload} path="kbp" label="KBPで使う、あなたの名前" onName={setTyped} />)}
        {productState(kbp) === "ready" && !kbp.linked && <Join found={found} typed={typed} done={reload} />}
      </Card>
    </>
  );
}

/** 見つかったかと、つないだか。中身は、次にできること */
function Card({ product, found, done, children }: { product: Product; found: Found; done: () => Promise<unknown>; children: ReactNode }) {
  const [asked, setAsked] = useState(false);
  const name = SHOWN[product.name];
  const state = productState(product);
  return (
    <div className="card" role="group" aria-label={name}>
      <p>
        <b>{name}</b> {product.version}　{linkWords(product)}
        {product.linked && <button onClick={() => setAsked(true)}>外す…</button>}
      </p>
      {state === "absent" && (
        <>
          <p className="warn">{product.why ?? `${name}を使えない`}</p>
          {!product.linked && <p className="muted">入れてある場所が違うときは、<code>acz.toml</code> の <code>[programs]</code> の <code>{product.name}</code> に実行ファイルの場所を書いて、ACZを始め直してください。使わないなら、このままで構いません。</p>}
        </>
      )}
      {state === "unclear" && <p className="warn">データの様子を確かめられない。少し待って、開き直してください。</p>}
      {state === "missing" && <p>データがまだありません。</p>}
      <Broken found={found} name={product.name} done={done} />
      {children}
      {asked && (
        <Confirm title={`${name}を外す`} ok="外す" onClose={() => setAsked(false)}
          onOk={() => change("POST", `/api/v1/products/${product.name}/unlink`, {}).then(done)}>
          <p>{name}を読まなくなり、「あなたの番」からも消えます。会話の担当と利用者の担当は残り、つなぎ直せば続きから使えます。</p>
        </Confirm>
      )}
    </div>
  );
}

function Button({ label, work, done }: { label: string; work: () => Promise<unknown>; done: () => Promise<unknown> }) {
  const { busy, act, said } = useAct();
  return (
    <>
      <button disabled={busy} onClick={() => act(() => work().then(done))}>{label}</button>
      {said}
    </>
  );
}

/** 名前を尋ねて、データを作る */
function Begin({ path, label, done, onName }: { path: string; label: string; done: () => Promise<unknown>; onName?: (name: string) => void }) {
  const [name, setName] = useState("");
  const { busy, act, said } = useAct();
  const begin = () => act(() => (onName?.(name.trim()), change("POST", `/api/v1/products/${path}/init`, { user_name: name.trim() }).then(done)));
  return (
    <form onSubmit={(e) => (e.preventDefault(), void begin())}>
      <input aria-label={label} placeholder={label} value={name} onChange={(e) => setName(e.target.value)} />
      <button disabled={busy || !name.trim()}>データを作る</button>
      {said}
    </form>
  );
}

/** KBPをつなぐ。WMHの担当がなければ、KBPで使っている名前を尋ねる */
function Join({ found, typed, done }: { found: Found; typed: string; done: () => Promise<unknown> }) {
  const [name, setName] = useState(found.kbp_user ?? typed);
  const [wanted, setWanted] = useState(false);
  const { busy, act, said } = useAct();
  const asks = wanted || !found.user_actor;
  const join = () => act(async () => {
    try {
      await change("POST", "/api/v1/products/kbp/link", asks && name.trim() ? { user_name: name.trim() } : {});
    } catch (error) {
      if (error instanceof Refused && error.needs.includes("user_name")) setWanted(true);
      throw error;
    }
    await done();
  });
  return (
    <form onSubmit={(e) => (e.preventDefault(), void join())}>
      {asks && <input aria-label="KBPで使っている、あなたの名前" placeholder="KBPで使っている、あなたの名前" value={name} onChange={(e) => setName(e.target.value)} />}
      <button disabled={busy || (asks && !name.trim())}>KBPをつなぐ</button>
      {said}
    </form>
  );
}

/** WMHをつないだ後、KBPが利用者の担当をまだ知らない */
function Rejoin({ done }: { done: () => Promise<unknown> }) {
  return (
    <div className="warn" role="group" aria-label="KBPのつなぎ直し">
      <p>KBPが、あなたをWMHの人としてまだ知りません。つなぎ直すまで、KBPはあなたの操作を断ります。</p>
      <Button label="KBPをもう一度つなぐ" done={done} work={() => change("POST", "/api/v1/products/kbp/link", {})} />
    </div>
  );
}
