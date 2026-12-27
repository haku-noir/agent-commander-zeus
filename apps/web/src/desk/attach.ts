// 添付を上げる前の確かめ。画面の部品から離してあり、単独で試験する。サーバーの上限と同じ。

export const MOST_BYTES = 20 * 1024 * 1024;
export const MOST_FILES = 8;

export function sizeWords(bytes: number): string {
  if (bytes < 1024) return `${bytes}バイト`;
  if (bytes < 1024 * 1024) return `${Math.ceil(bytes / 1024)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/** 上げるものと、上げないわけ。`have` は、もう添えてある数。 */
export function choose<T extends { name: string; size: number }>(files: T[], have: number): { take: T[]; refused: { name: string; why: string }[] } {
  const take: T[] = [];
  const refused: { name: string; why: string }[] = [];
  for (const file of files) {
    const why = file.size === 0 ? "空のファイルは添えられない"
      : file.size > MOST_BYTES ? `20 MBを超える（${sizeWords(file.size)}）`
      : have + take.length >= MOST_FILES ? `添えられるのは${MOST_FILES}個まで`
      : null;
    if (why) refused.push({ name: file.name, why });
    else take.push(file);
  }
  return { take, refused };
}

/** 画面の中で、絵として出すもの。サーバーが、その形で返すのもこの4つだけ。 */
export const isPicture = (type: string) => ["image/png", "image/jpeg", "image/webp", "image/gif"].includes(type);
