export type SpeakerKind = "user" | "child" | "peer" | "coordinator" | "auto" | "unknown";

interface Speaker {
  tag: string;
  kind: SpeakerKind;
  badge?: string;
  rewindable?: true;
}

/** user_message のうち、印のない古い記録と user だけを人の発言として扱う。 */
export function speakerOf(speaker: unknown): Speaker {
  if (speaker === undefined || speaker === "" || speaker === "user") {
    return { tag: "あなた", kind: "user", rewindable: true };
  }
  if (speaker === "auto_resume") {
    return { tag: "自動再開", kind: "auto", badge: "ACZ" };
  }
  if (speaker === "coordinator") {
    return { tag: "統括のスレッド", kind: "coordinator", badge: "統括" };
  }
  if (typeof speaker === "string") {
    if (speaker.startsWith("child:")) {
      return { tag: speaker.slice("child:".length) || "子スレッド", kind: "child", badge: "子スレッド" };
    }
    if (speaker.startsWith("peer:")) {
      return { tag: speaker.slice("peer:".length) || "（題なし）", kind: "peer", badge: "ピア" };
    }
    return { tag: "不明な話者", kind: "unknown", badge: speaker };
  }
  return { tag: "不明な話者", kind: "unknown" };
}
