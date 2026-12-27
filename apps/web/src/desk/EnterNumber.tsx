// 鍵のないブラウザで、覚えたブラウザが出した番号を入れて開く。
import { useState } from "react";

import { remember } from "./api.ts";
import { useAct } from "./parts.tsx";

export function EnterNumber() {
  const [number, setNumber] = useState("");
  const { busy, act, said } = useAct();
  const enter = () => act(async () => {
    await remember(number);
    location.reload();
  });
  return (
    <form onSubmit={(e) => (e.preventDefault(), void enter())}>
      <p>覚えたブラウザの設定で「端末を足す」を押すと出る、8桁の番号でも開けます。</p>
      <input aria-label="番号" inputMode="numeric" autoComplete="one-time-code" maxLength={8} placeholder="8桁の番号"
        value={number} onChange={(e) => setNumber(e.target.value.replace(/\D/g, ""))} />{" "}
      <button disabled={busy || number.length !== 8}>番号で開く</button>
      {said}
    </form>
  );
}
