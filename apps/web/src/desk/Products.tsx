// WMHとKBPを、見つけて、データを作り、つなぐ、外す。初めの設定と設定の画面で、同じものを開く。
import { type ReactNode, useState } from "react";

import { Refused, change } from "./api.ts";
import { Confirm, useList } from "./opsParts.tsx";
import { useAct } from "./parts.tsx";
import { type Found, type Product, kbpCanStart, needsRejoin, productState } from "./products.ts";
import { UserActor } from "./UserActor.tsx";

const SHOWN = { wmh: "WMH", kbp: "KBP" };

export function Products() {
  const { found, failed, reload } = useList<Found>("/api/v1/products");
  /** KBPのデータを作るときに書いた名前。つなぐときに、もう一度は尋ねない */
  const [typed, setTyped] = useState("");
  if (!found) return <p className={failed ? "warn" : "empty"}>{failed ?? "WMHとKBPを探しています。"}</p>;
  const of = (name: Product["name"]) => found.products.find((one) => one.name === name)!;
  const [wmh, kbp] = [of("wmh"), of("kbp")];
  /** WMHをつないだら、つないであるKBPもつなぎ直す。KBPが、利用者を担当として知るように */
  const rejoin = async () => {
    try {
      if (kbp.linked) await change("POST", "/api/v1/products/kbp/link", {});
    } finally {
      await reload();
    }
  };
  return (
    <>
      <h2>WMHとKBP</h2>
      {needsRejoin(found) && <Rejoin done={reload} />}
      <Card product={wmh} done={reload}>
        {productState(wmh) === "missing" && <Begin done={reload} path="wmh" label="WMHで使う、あなたの名前" />}
        {productState(wmh) === "ready" && <UserActor now={found.user_actor} linked={wmh.linked} after={rejoin} />}
      </Card>
      <Card product={kbp} done={reload}>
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
function Card({ product, done, children }: { product: Product; done: () => Promise<unknown>; children: ReactNode }) {
  const [asked, setAsked] = useState(false);
  const name = SHOWN[product.name];
  const state = productState(product);
  return (
    <div className="card" role="group" aria-label={name}>
      <p>
        <b>{name}</b> {product.version}　{product.linked ? "つないでいる" : "つないでいない"}
        {product.linked && <button onClick={() => setAsked(true)}>外す…</button>}
      </p>
      {state === "absent" && (
        <>
          <p className="warn">{product.why ?? `${name}を使えない`}</p>
          <p className="muted">入れてある場所が違うときは、<code>acz.toml</code> の <code>[programs]</code> の <code>{product.name}</code> に実行ファイルの場所を書いて、ACZを始め直してください。使わないなら、このままで構いません。</p>
        </>
      )}
      {state === "unclear" && <p className="warn">データの様子を確かめられない。少し待って、開き直してください。</p>}
      {state === "missing" && <p>データがまだありません。</p>}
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
