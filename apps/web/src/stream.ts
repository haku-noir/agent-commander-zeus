// offset は JavaScript の文字列と同じ UTF-16 コード単位。
// 再接続直後は HTTP の先頭部分より先に WS の末尾だけが届くことがある。
export interface Stream {
  generation: number;
  offset: number;
  text: string;
}

export function mergeStream(a: Stream | undefined, b: Stream): Stream {
  if (!a || b.generation > a.generation) return b;
  if (a.generation > b.generation) return a;
  const [first, last] = a.offset <= b.offset ? [a, b] : [b, a];
  const overlap = first.offset + first.text.length - last.offset;
  if (overlap < 0) return last;
  if (overlap >= last.text.length) return first;
  return { ...first, text: first.text + last.text.slice(overlap) };
}
