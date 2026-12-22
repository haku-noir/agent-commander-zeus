// 画面のアイコン。すべてこのファイルの中の SVG で、外の画像やフォントは使わない。

import type { ReactNode } from "react";

interface IconProps {
  size?: number;
  className?: string;
}

/** 線で描くアイコンの土台。飾りとして扱い、読み上げには出さない。 */
function Stroke({ size = 16, className, children }: IconProps & { children: ReactNode }) {
  return (
    <svg
      className={className}
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
    >
      {children}
    </svg>
  );
}

export const TrashIcon = (props: IconProps) => (
  <Stroke {...props}>
    <path d="M3 6h18M9 6V3h6v3M5 6l1 15h12l1-15M10 10v7m4-7v7" />
  </Stroke>
);

export const ArchiveIcon = (props: IconProps) => (
  <Stroke {...props}>
    <path d="M3 4h18v5H3zM5 9v11h14V9M9 13h6" />
  </Stroke>
);

export const RestoreIcon = (props: IconProps) => (
  <Stroke {...props}>
    <path d="M4 4v7h7M4 11a8 8 0 1 1 2 7" />
  </Stroke>
);

export const BellIcon = (props: IconProps) => (
  <Stroke {...props}>
    <path d="M5 10a7 7 0 0 1 14 0c0 5 2 5 2 7H3c0-2 2-2 2-7Z" />
    <path d="M10 20a2.5 2.5 0 0 0 4 0" />
  </Stroke>
);

export const PlusIcon = (props: IconProps) => (
  <Stroke {...props}>
    <path d="M12 5v14M5 12h14" />
  </Stroke>
);

export const ChevronIcon = ({ open, ...props }: IconProps & { open: boolean }) => (
  <Stroke {...props}>
    <path d={open ? "M6 9l6 6 6-6" : "M9 6l6 6-6 6"} />
  </Stroke>
);

export const FolderIcon = (props: IconProps) => (
  <Stroke {...props}>
    <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
  </Stroke>
);

export const ChatIcon = (props: IconProps) => (
  <Stroke {...props}>
    <path d="M20 12a8 8 0 0 1-11.6 7.1L4 20l1-4.1A8 8 0 1 1 20 12z" />
  </Stroke>
);

export const AlertCircleIcon = (props: IconProps) => (
  <Stroke {...props}>
    <circle cx="12" cy="12" r="9" />
    <path d="M12 7.5v5.5M12 16.4v.1" />
  </Stroke>
);

export const PaperclipIcon = (props: IconProps) => (
  <Stroke {...props}>
    <path d="M20 11.5l-8.1 8.1a5 5 0 0 1-7.1-7.1l8.5-8.5a3.3 3.3 0 0 1 4.7 4.7l-8.4 8.4a1.7 1.7 0 0 1-2.4-2.4l7.7-7.7" />
  </Stroke>
);

export const ArrowUpIcon = (props: IconProps) => (
  <Stroke {...props}>
    <path d="M12 19V5M6 11l6-6 6 6" />
  </Stroke>
);

export const StopIcon = ({ size = 16, className }: IconProps) => (
  <svg
    className={className}
    width={size}
    height={size}
    viewBox="0 0 24 24"
    aria-hidden="true"
    focusable="false"
  >
    <rect x="6" y="6" width="12" height="12" rx="2" fill="currentColor" />
  </svg>
);

export const RefreshIcon = (props: IconProps) => (
  <Stroke {...props}>
    <path d="M4 12a8 8 0 1 0 2.6-5.9" />
    <path d="M4 4.5v4.2h4.2" />
  </Stroke>
);

export const SunIcon = (props: IconProps) => (
  <Stroke {...props}>
    <circle cx="12" cy="12" r="4" />
    <path d="M12 3v2M12 19v2M3 12h2M19 12h2M5.6 5.6l1.4 1.4M17 17l1.4 1.4M5.6 18.4L7 17M17 7l1.4-1.4" />
  </Stroke>
);

export const MoonIcon = (props: IconProps) => (
  <Stroke {...props}>
    <path d="M20 14.5A8 8 0 0 1 9.5 4a8 8 0 1 0 10.5 10.5z" />
  </Stroke>
);

export const PanelIcon = (props: IconProps) => (
  <Stroke {...props}>
    <rect x="3.5" y="4.5" width="17" height="15" rx="2" />
    <path d="M14.5 4.5v15" />
  </Stroke>
);

export const BranchIcon = (props: IconProps) => (
  <Stroke {...props}>
    <circle cx="7" cy="6" r="2" />
    <circle cx="7" cy="18" r="2" />
    <circle cx="17" cy="8" r="2" />
    <path d="M7 8v8M17 10c0 4-10 2-10 6" />
  </Stroke>
);

export const UndoIcon = (props: IconProps) => (
  <Stroke {...props}>
    <path d="M9 14 4 9l5-5" />
    <path d="M4 9h10a6 6 0 0 1 0 12h-3" />
  </Stroke>
);

export const PencilIcon = (props: IconProps) => (
  <Stroke {...props}>
    <path d="M4 20l1-4L16 5l3 3L8 19zM14 7l3 3" />
  </Stroke>
);

export const UpIcon = (props: IconProps) => (
  <Stroke {...props}>
    <path d="M9 14l-4-4 4-4" />
    <path d="M5 10h9a5 5 0 0 1 5 5v3" />
  </Stroke>
);

export const ArrowLeftIcon = (props: IconProps) => (
  <Stroke {...props}>
    <path d="M19 12H5M11 6l-6 6 6 6" />
  </Stroke>
);

export const ArrowRightIcon = (props: IconProps) => (
  <Stroke {...props}>
    <path d="M5 12h14M13 6l6 6-6 6" />
  </Stroke>
);

export const CloseIcon = (props: IconProps) => (
  <Stroke {...props}>
    <path d="M6 6l12 12M18 6L6 18" />
  </Stroke>
);

export const UserIcon = (props: IconProps) => (
  <Stroke {...props}>
    <circle cx="12" cy="8.5" r="3.5" />
    <path d="M5 20a7 7 0 0 1 14 0" />
  </Stroke>
);

/** アプリの印。重ねた 3 枚の板。 */
export const BrandMark = ({ size = 22, className }: IconProps) => (
  <svg
    className={className}
    width={size}
    height={size}
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    strokeWidth="2"
    strokeLinejoin="round"
    aria-hidden="true"
    focusable="false"
  >
    <path d="M12 3l9 4.5-9 4.5-9-4.5z" fill="currentColor" fillOpacity="0.18" />
    <path d="M3 12l9 4.5 9-4.5M3 16.5L12 21l9-4.5" />
  </svg>
);

const RAYS = [0, 30, 60, 90, 120, 150];

/**
 * プロバイダの印。プロバイダごとに形と色を変えた、このアプリの中だけの記号。
 * 知らないプロバイダは、頭文字の代わりに丸を出す。
 */
export function ProviderIcon({
  provider,
  size = 18,
  className,
}: IconProps & { provider: string | null }) {
  const common = {
    className: `provider-icon${className ? ` ${className}` : ""}`,
    width: size,
    height: size,
    viewBox: "0 0 24 24",
    "aria-hidden": true,
    focusable: false,
  } as const;
  switch (provider) {
    case "claude":
      // 放射状の線。
      return (
        <svg {...common} stroke="#d97757" strokeWidth="2.2" strokeLinecap="round" fill="none">
          {RAYS.map((angle) => (
            <path key={angle} d="M12 3.5v17" transform={`rotate(${angle} 12 12)`} />
          ))}
        </svg>
      );
    case "codex":
      // 六角形と、中心へ向かう 3 本の線。
      return (
        <svg
          {...common}
          stroke="currentColor"
          strokeWidth="1.8"
          strokeLinejoin="round"
          strokeLinecap="round"
          fill="none"
        >
          <path d="M12 3l7.8 4.5v9L12 21l-7.8-4.5v-9z" />
          <path d="M12 12V3M12 12l7.8 4.5M12 12l-7.8 4.5" />
        </svg>
      );
    case "agy":
      // 山形の「A」。
      return (
        <svg {...common} fill="none" strokeLinejoin="round" strokeLinecap="round">
          <path d="M4 20L12 4l8 16" stroke="#4f6df5" strokeWidth="3" />
          <path d="M8.5 20L12 13l3.5 7" stroke="#a855f7" strokeWidth="2.4" />
        </svg>
      );
    default:
      return (
        <svg {...common} fill="none" stroke="currentColor" strokeWidth="1.8">
          <circle cx="12" cy="12" r="7" />
          <circle cx="12" cy="12" r="2" fill="currentColor" stroke="none" />
        </svg>
      );
  }
}
