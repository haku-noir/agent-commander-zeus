// 入力に添えるファイル。選ぶ、落とす、貼り付けるとすぐ上げ、札にする。札は会話ごとに覚え、切り替えても消さない。
import { useRef, useSyncExternalStore } from "react";

import { newOperation, transfer } from "./api.ts";
import { choose, sizeWords } from "./attach.ts";
import { onWipe } from "./live.ts";
import { visible } from "./permit.ts";
import "./attach.css";

interface Chip { operation: string; file: File; id: string | null; failed: string | null }
interface Box { chips: Chip[]; refused: { name: string; why: string }[] }

const EMPTY: Box = { chips: [], refused: [] };
const boxes = new Map<string, Box>();
const listeners = new Set<() => void>();
const listen = (listener: () => void) => (listeners.add(listener), () => void listeners.delete(listener));
onWipe(() => (boxes.clear(), listeners.forEach((listener) => listener())));
const of = (talk: string) => boxes.get(talk) ?? EMPTY;

function put(talk: string, box: Box) {
  boxes.set(talk, box);
  listeners.forEach((listener) => listener());
}

const patch = (talk: string, operation: string, with_: Partial<Chip>) =>
  put(talk, { ...of(talk), chips: of(talk).chips.map((one) => (one.operation === operation ? { ...one, ...with_ } : one)) });

/** 送り直しは、同じ操作IDで行うので、二つにならない。 */
function upload(talk: string, { operation, file }: Chip) {
  patch(talk, operation, { failed: null });
  const query = new URLSearchParams({ operation, name: file.name });
  transfer("POST", `/api/v1/threads/${talk}/attachments?${query}`, file)
    .then((answer) => answer.json())
    .then(
      (done: { id: string }) => patch(talk, operation, { id: done.id }),
      (error: Error) => patch(talk, operation, { failed: error.message }),
    );
}

function add(talk: string, files: File[]) {
  const { take, refused } = choose(files, of(talk).chips.length);
  const chips = take.map((file) => ({ operation: newOperation(), file, id: null, failed: null }));
  put(talk, { chips: [...of(talk).chips, ...chips], refused });
  chips.forEach((chip) => upload(talk, chip));
}

export function useAttach(talk: string) {
  const { chips, refused } = useSyncExternalStore(listen, () => of(talk));
  return {
    chips,
    refused,
    /** 上げている途中か、失敗が残る間は、送らない。 */
    ready: chips.every((one) => one.id !== null),
    ids: chips.flatMap((one) => (one.id === null ? [] : [one.id])),
    add: (files: File[]) => files.length > 0 && add(talk, files),
    retry: (chip: Chip) => upload(talk, chip),
    remove: (operation: string) => put(talk, { chips: of(talk).chips.filter((one) => one.operation !== operation), refused: [] }),
    /** 送ったものだけを外す。送っている間に足したものは残す。 */
    sent: (ids: string[]) => put(talk, { chips: of(talk).chips.filter((one) => one.id === null || !ids.includes(one.id)), refused: [] }),
  };
}

type Files = ReturnType<typeof useAttach>;

export function AddFiles({ files }: { files: Files }) {
  const input = useRef<HTMLInputElement>(null);
  return (
    <>
      <button onClick={() => input.current?.click()}>ファイルを添える</button>
      <input ref={input} type="file" multiple hidden aria-label="添えるファイル" onChange={(e) => (files.add([...(e.target.files ?? [])]), (e.target.value = ""))} />
    </>
  );
}

/** 札が多くても、送るボタンを画面の外へ押し出さないように、この中で送る。 */
export function Chips({ files }: { files: Files }) {
  if (!files.chips.length && !files.refused.length) return null;
  return (
    <div className="attach">
      <ul className="chips">
        {files.chips.map((chip) => (
          <li key={chip.operation} className={chip.failed ? "warn" : undefined}>
            <span className="name">{visible(chip.file.name)}</span>
            <span className="muted">{sizeWords(chip.file.size)}</span>
            {chip.failed ? <><span>失敗：{chip.failed}</span><button onClick={() => files.retry(chip)}>もう一度</button></> : chip.id === null && <span role="status">上げている</span>}
            <button className="link" aria-label={`${visible(chip.file.name)}を外す`} onClick={() => files.remove(chip.operation)}>外す</button>
          </li>
        ))}
      </ul>
      {files.refused.map((one, n) => <p className="warn" role="status" key={n}>{visible(one.name)}は添えなかった：{one.why}</p>)}
    </div>
  );
}

// 入力欄の外に落としたファイルを、ブラウザが開いて、画面が替わらないようにする
if (typeof window !== "undefined") {
  for (const name of ["dragover", "drop"] as const) {
    window.addEventListener(name, (event) => event.dataTransfer?.types.includes("Files") && event.preventDefault());
  }
}
