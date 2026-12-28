// 送った入力の添付。画像は、鍵を付けて取り、小さく出す。ほかは、保存だけ。
import { useEffect, useRef, useState } from "react";

import { transfer } from "./api.ts";
import { isPicture, sizeWords } from "./attach.ts";
import { onFrame } from "./parts.tsx";
import { visible } from "./permit.ts";
import type { Attachment } from "./types.ts";
import "./attach.css";

const read = async (id: string) => URL.createObjectURL(await (await transfer("GET", `/api/v1/attachments/${id}`)).blob());

function Save({ file }: { file: Attachment }) {
  const [failed, setFailed] = useState("");
  const save = async () => {
    setFailed("");
    try {
      const url = await read(file.id);
      Object.assign(document.createElement("a"), { href: url, download: file.name }).click();
      // 保存が始まるまで残す
      setTimeout(() => URL.revokeObjectURL(url), 60_000);
    } catch (error) {
      setFailed((error as Error).message);
    }
  };
  return <><button onClick={() => void save()}>保存</button>{failed && <span className="warn" role="status">{failed}</span>}</>;
}

function Picture({ file }: { file: Attachment }) {
  const [url, setUrl] = useState<string | null>(null);
  const [failed, setFailed] = useState("");
  const large = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    let gone = false;
    let made: string | null = null;
    read(file.id).then(
      (url) => (gone ? URL.revokeObjectURL(url) : setUrl((made = url))),
      (error: Error) => gone || setFailed(error.message),
    );
    return () => {
      gone = true;
      if (made) URL.revokeObjectURL(made);
    };
  }, [file.id]);
  if (failed) return <span className="warn">画像を読めない：{failed}</span>;
  if (!url) return <span className="muted">画像を読んでいる。</span>;
  return (
    <>
      <button className="thumb" title="大きく見る" onClick={() => large.current?.showModal()}><img src={url} alt={visible(file.name)} /></button>
      {onFrame(
        <dialog ref={large} className="large" onClick={() => large.current?.close()}>
          <img src={url} alt={visible(file.name)} />
          <p><button>閉じる</button></p>
        </dialog>,
      )}
    </>
  );
}

export const Attached = ({ files }: { files: Attachment[] }) => (
  <ul className="attached" aria-label="添付">
    {files.map((file) => (
      <li key={file.id}>
        {isPicture(file.media_type) && <Picture file={file} />}
        <span className="name">{visible(file.name)}</span>
        <span className="muted">{sizeWords(file.bytes)}</span>
        <Save file={file} />
      </li>
    ))}
  </ul>
);
