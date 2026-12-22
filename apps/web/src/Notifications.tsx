import { useState } from "react";

import { type NotificationItem, markAllNotificationsRead, markNotificationRead } from "./api";
import { formatTime } from "./labels";
import { MarkdownBody } from "./MarkdownView";
import type { ServerView } from "./useServer";

const levels = { info: "お知らせ", warn: "注意", action: "要確認" };
const colors = { info: "", warn: "count-warn", action: "count-alert" };

export function Notifications({ server, onSelectThread }: {
  server: ServerView;
  onSelectThread: (id: string) => void;
}) {
  const [onlyUnread, setOnlyUnread] = useState(false);
  const [saving, setSaving] = useState(false);
  const [failed, setFailed] = useState(false);
  const items = server.notifications.filter((item) => !onlyUnread || item.read_at === null);

  const read = async (item?: NotificationItem) => {
    if (item && item.read_at !== null) return;
    setSaving(true);
    setFailed(false);
    try {
      if (item) await markNotificationRead(item.notification_id);
      else await markAllNotificationsRead();
      server.refreshNotifications();
    } catch {
      setFailed(true);
    } finally {
      setSaving(false);
    }
  };

  return (
    <section className="page notifications">
      <header className="actions">
        <h2 className="page-title">通知</h2>
        <span className="md-toggle" role="group" aria-label="通知の絞り込み">
          <button type="button" aria-pressed={onlyUnread} onClick={() => setOnlyUnread(true)}>未読のみ</button>
          <button type="button" aria-pressed={!onlyUnread} onClick={() => setOnlyUnread(false)}>すべて</button>
        </span>
        {server.unreadNotifications > 0 && (
          <button type="button" className="button" disabled={saving} onClick={() => void read()}>
            すべて既読にする
          </button>
        )}
      </header>
      {failed && <p className="problem" role="alert">既読にできませんでした。</p>}
      {server.notificationError && (
        <p className="problem">通知を取得できませんでした。<button type="button" className="link"
          onClick={server.refreshNotifications}>再試行</button></p>
      )}
      {!items.length && !server.notificationError && (
        <p className="empty">{onlyUnread ? "未読の通知はありません。" : "通知はありません。"}</p>
      )}
      {items.map((item) => {
        const unread = item.read_at === null;
        return (
          <article className="page-card" key={item.notification_id}>
            <div className="actions hint">
              <span className={`count ${colors[item.level]}`}>{levels[item.level]}</span>
              {unread && <strong>未読</strong>}
              <time>{formatTime(item.created_at)}</time>
            </div>
            <h3 className="page-sub">{item.title}</h3>
            <MarkdownBody source={item.body} raw={false} />
            <div className="actions">
              <button type="button" className="button" title={item.thread_title ?? undefined}
                onClick={() => { void read(item); onSelectThread(item.thread_id); }}>
                スレッドを開く
              </button>
              {unread && (
                <button type="button" className="button" disabled={saving} onClick={() => void read(item)}>
                  既読にする
                </button>
              )}
            </div>
          </article>
        );
      })}
    </section>
  );
}
