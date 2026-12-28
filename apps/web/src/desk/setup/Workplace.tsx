// 初めの設定の順7。作業場所を一つ登録し、Gitなら公開の区分とpushの方針を選ぶ。差分や凍結は、作業場所の画面で行う。
import { useView } from "../live.ts";
import { Audience, Policy } from "../Places.tsx";
import { Register } from "../Register.tsx";
import { visible } from "../permit.ts";

export function Workplace() {
  const { places, repositories } = useView();
  return (
    <>
      <h2>作業場所</h2>
      <p className="muted">エージェントに作業させるフォルダを、一つ登録します。Gitで管理していれば、公開の区分とpushの方針も選びます。</p>
      <Register />
      {places.map((place) => {
        const repository = repositories.find((one) => one.id === place.repository);
        return (
          <div className="card" key={place.id} role="group" aria-label={`作業場所 ${visible(place.name)}`}>
            <b>{visible(place.name)}</b>
            <p className="muted">{place.path}</p>
            {repository && <><Audience repository={repository} /><Policy key={repository.push_policy} repository={repository} /></>}
            {!place.repository && <p className="muted">Gitで管理していないので、公開の区分とpushの方針はありません。</p>}
          </div>
        );
      })}
    </>
  );
}
