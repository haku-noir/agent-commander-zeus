import { useEffect, useRef, useState } from "react";

import { CloseIcon, PaperclipIcon } from "./icons";
import {
  type AttachmentMeta,
  type AttachmentKind,
  attachmentProblem,
  attachmentUrl,
  classifyAttachment,
  formatAttachmentSize,
} from "./api";

export interface PendingAttachment {
  key: string;
  file: File;
}

let nextKey = 0;

export function addAttachments(current: PendingAttachment[], files: File[]) {
  const pending = [...current];
  const problems: string[] = [];
  for (const file of files) {
    const reason = attachmentProblem(file, pending.length);
    if (reason) problems.push(`${file.name}：${reason}`);
    else pending.push({ key: `p${++nextKey}`, file });
  }
  return { pending, problem: problems.join(" ") || null };
}

export const filesOf = (data: DataTransfer | null): File[] => (data ? Array.from(data.files) : []);

function Preview({ file }: { file: File }) {
  const [src, setSrc] = useState<string>();
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    const reader = new FileReader();
    reader.onload = () => setSrc(String(reader.result));
    reader.onerror = () => setFailed(true);
    reader.readAsDataURL(file);
    return () => reader.abort();
  }, [file]);
  if (failed) return <span>プレビュー不可</span>;
  return src ? <img src={src} alt={file.name} onError={() => setFailed(true)} /> : null;
}

const labels = { audio: "音声", video: "動画", office: "文書", text: "テキスト", pdf: "PDF" };

function FileInfo({ name, bytes, kind }: {
  name: string;
  bytes: number;
  kind: Exclude<AttachmentKind, "image"> | null;
}) {
  const label = name.toLowerCase().endsWith(".md") ? "MD" : kind ? labels[kind] : "ファイル";
  return (
    <span className="file-info">
      <PaperclipIcon size={18} />
      <span>
        <bdi className="file-name">{name}</bdi>
        <span className="file-kind">{label}</span> {formatAttachmentSize(bytes)}
      </span>
    </span>
  );
}

export function PendingAttachments({ pending, disabled, onRemove }: {
  pending: PendingAttachment[];
  disabled: boolean;
  onRemove: (key: string) => void;
}) {
  if (!pending.length) return null;
  return (
    <ul className="thumbs" aria-label="添付するファイル">
      {pending.map(({ key, file }) => {
        const kind = classifyAttachment(file.name, file.type);
        return (
          <li key={key} className={kind === "image" ? "thumb" : "file-card pending-file"}>
            {kind === "image" ? <Preview file={file} /> :
              <FileInfo name={file.name} bytes={file.size} kind={kind} />}
            <button
              type="button"
              className="thumb-remove"
              disabled={disabled}
              aria-label={`${file.name} を取り除く`}
              onClick={() => onRemove(key)}
            >
              <CloseIcon />
            </button>
          </li>
        );
      })}
    </ul>
  );
}

/** 画像を大きく出す。Esc か、画像の外を押すと閉じる。 */
function Lightbox({ image, onClose }: { image: AttachmentMeta; onClose: () => void }) {
  const close = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    document.addEventListener("keydown", onKey);
    // 開く前に操作していた場所を覚えておき、閉じたら戻す。
    const before = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    close.current?.focus();
    return () => {
      document.removeEventListener("keydown", onKey);
      before?.focus();
    };
  }, [onClose]);
  return (
    <div
      className="lightbox"
      role="dialog"
      aria-modal="true"
      aria-label={image.filename}
      onClick={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <img src={attachmentUrl(image.id)} alt={image.filename} />
      <div className="lightbox-bar">
        <span>{image.filename}</span>
        <button ref={close} type="button" className="button" onClick={onClose}>
          閉じる
        </button>
      </div>
    </div>
  );
}

const isMeta = (value: unknown): value is AttachmentMeta =>
  typeof value === "object" &&
  value !== null &&
  typeof (value as AttachmentMeta).filename === "string" &&
  typeof (value as AttachmentMeta).mime === "string" &&
  Number.isSafeInteger((value as AttachmentMeta).bytes) &&
  typeof (value as AttachmentMeta).id === "string" &&
  /^[0-9a-f]{32}$/.test((value as AttachmentMeta).id);

/** 記録の中の添付の並びを読む。形の合わないものは捨てる。 */
export const attachmentsOf = (value: unknown): AttachmentMeta[] =>
  Array.isArray(value) ? value.filter(isMeta) : [];

export function AttachmentList({ attachments }: { attachments: AttachmentMeta[] }) {
  const [open, setOpen] = useState<AttachmentMeta | null>(null);
  if (!attachments.length) return null;
  return (
    <>
      <ul className="thumbs" aria-label="添付ファイル">
        {attachments.map((attachment) => {
          const { id, filename, bytes, mime } = attachment;
          const kind = classifyAttachment(filename, mime);
          const url = attachmentUrl(id);
          if (kind === "image") {
            return (
              <li key={id} className="thumb">
                <button
                  type="button"
                  className="thumb-open"
                  aria-label={`${filename} を大きく表示する`}
                  onClick={() => setOpen(attachment)}
                >
                  <img src={url} alt={filename} loading="lazy" />
                </button>
              </li>
            );
          }
          return (
            <li key={id} className="file-card">
              <a href={url} download={filename} aria-label={`${filename} をダウンロード`}>
                <FileInfo name={filename} bytes={bytes} kind={kind} />
                {kind === "audio" && "ダウンロード"}
              </a>
              {kind === "audio" && <audio controls preload="metadata" src={url} aria-label={filename} />}
            </li>
          );
        })}
      </ul>
      {open && <Lightbox image={open} onClose={() => setOpen(null)} />}
    </>
  );
}
