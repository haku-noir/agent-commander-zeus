//! 規則の返した変更を、表の決まりに合う順番で書く。
//!
//! 並びは、規則の返した順のまま。ただし、
//! - 差し込みを外す（`TakeSteer`）ときは書かず、次に入る所で、同じ行を動かす。行を消したり作り直したり
//!   しないので、同じ入力が二つになることも、なくなることもない。
//! - 一つの変更の中で、入力とTurnのどちらを先に書くかは、表のトリガーに合わせる（各所の注記）。

use std::collections::BTreeSet;

use acz_rules::{
    BoardSave, Ending, Hold, Input, InputId, Message, MessageId, MessageKind, Nudge, Opening, Own,
    Save, Sending, Source, Stage, SteerFate, ThreadId, Time, Token, TurnNo, TurnSet, UserNotice,
    Why,
};
use rusqlite::{OptionalExtension, Params, params};
use serde_json::json;

use super::names::{self, id};
use super::succeed::LINE;
use super::with::{self, checked};
use super::{Checked, Mismatch, Notice, Removal, Reply, TurnError, With, port, time};
use crate::attachments::{all_of, pointed_by};
use crate::db::WriteTx;
use crate::{Item, StoreError, values};

/// 終わったTurnに添えるわけの、長さの上限（バイト）。表の制約と同じ
const END_NOTE: usize = 2048;

/// `saves` を全部書く。`now` は、規則に渡した時刻
pub(super) fn change(
    tx: &mut WriteTx<'_>,
    saves: &[BoardSave],
    now: Time,
    with: &With,
    reply: Option<Reply>,
) -> Result<Vec<Item>, TurnError> {
    let mut saver = Saver {
        tx,
        saves,
        now: time::write(now)?,
        with,
        reply,
        reply_row: None,
        taken: BTreeSet::new(),
        messages: vec![],
        turns: vec![],
        threads: vec![],
    };
    for save in saves {
        match save {
            BoardSave::Thread(who, save) => saver.thread(*who, save)?,
            BoardSave::Message(message) => saver.message(message)?,
            BoardSave::Count(pair, count) => {
                let (a, b) = pair.threads();
                saver.one(
                    "往復の数",
                    "INSERT INTO thread_pairs (a, b, count) VALUES (?1, ?2, ?3)
                     ON CONFLICT DO UPDATE SET count = ?3",
                    params![id(a.0), id(b.0), count],
                )?;
            }
            BoardSave::Gone(who) => saver.gone(*who)?,
            BoardSave::TellUser(notice) => saver.tell(notice)?,
        }
    }
    if let Some(left) = saver.taken.first() {
        let left = id(left.0);
        return Err(Mismatch::Row(format!("外した差し込みの行き先がない: {left}")).into());
    }
    // 入力をすべて書いた後に、送ったTurnの値を決める
    for (who, turn) in saves.iter().filter_map(read_by_provider) {
        values::sent(saver.tx.conn(), &id(who.0), turn.0.cast_signed())?;
    }
    port::items(saver.tx, &saver.messages, &saver.turns, &saver.threads)
}

/// 規則を通さずに止める。起動し直したときに、食い違ったThreadに使う
pub(super) fn stop(tx: &mut WriteTx<'_>, who: ThreadId, hold: Hold) -> Result<(), TurnError> {
    only(tx, who, Save::AddHold(hold))
}

/// 規則を通さずに、一つだけを書く
pub(super) fn only(tx: &mut WriteTx<'_>, who: ThreadId, one: Save) -> Result<(), TurnError> {
    let now = time::read(&tx.now())?;
    let saves = [BoardSave::Thread(who, one)];
    change(tx, &saves, now, &With::default(), None)?;
    Ok(())
}

struct Saver<'a, 'w> {
    tx: &'a mut WriteTx<'w>,
    saves: &'a [BoardSave],
    now: String,
    with: &'a With,
    reply: Option<Reply>,
    /// 書いた返信の行
    reply_row: Option<String>,
    /// 外して、まだ次のTurnに入れていない差し込み
    taken: BTreeSet<InputId>,
    /// 変わったメッセージとTurnと、新しく作ったか。止め方か片付けの変わったThread
    messages: Vec<(String, bool)>,
    turns: Vec<((ThreadId, TurnNo), bool)>,
    threads: Vec<ThreadId>,
}

impl Saver<'_, '_> {
    /// 変えた行の数
    fn run(&self, sql: &str, params: impl Params) -> Result<usize, TurnError> {
        Ok(self.tx.conn().prepare_cached(sql)?.execute(params)?)
    }

    /// ちょうど一行を書く。ほかの数なら、規則の見た状態と、DBが違う
    fn one(&self, what: &str, sql: &str, params: impl Params) -> Result<(), TurnError> {
        match self.run(sql, params)? {
            1 => Ok(()),
            rows => Err(Mismatch::Row(format!("{what}：一行のはずが {rows} 行")).into()),
        }
    }

    fn thread(&mut self, who: ThreadId, save: &Save) -> Result<(), TurnError> {
        let me = &id(who.0);
        let no = |turn: &TurnNo| turn.0.cast_signed();
        if let Some((turn, created)) = turn_of(save) {
            match self.turns.iter_mut().find(|t| t.0 == (who, turn)) {
                Some(known) => known.1 |= created,
                None => self.turns.push(((who, turn), created)),
            }
        } else if !self.threads.contains(&who) {
            self.threads.push(who);
        }
        match save {
            Save::OpenTurn { turn, opening, at } => self.open(who, *turn, opening, *at),
            Save::PutInput { turn, input } => self.put(who, *turn, input),
            Save::WithdrawInput { turn, input, at } => self.one(
                "取り下げる入力",
                "UPDATE turn_inputs SET withdrawn_at = ?4
                 WHERE id = ?3 AND thread_id = ?1 AND turn = ?2 AND withdrawn_at IS NULL",
                params![me, no(turn), id(input.0), time::write(*at)?],
            ),
            Save::CloseUnsent { turn, at } => self.one(
                "送らないまま終わるTurn",
                "UPDATE turns SET state = 'interrupted', why = 'withdrawn', ended_at = ?3
                 WHERE thread_id = ?1 AND number = ?2 AND state = 'waiting'",
                params![me, no(turn), time::write(*at)?],
            ),
            Save::StartPrep { turn, prep } => self.one(
                "準備するTurn",
                "UPDATE turns SET prep_id = ?3
                 WHERE thread_id = ?1 AND number = ?2 AND state = 'waiting' AND prep_id IS NULL",
                params![me, no(turn), id(prep.0)],
            ),
            Save::ClearPrep { turn } => self.one(
                "準備をやめるTurn",
                "UPDATE turns SET prep_id = NULL
                 WHERE thread_id = ?1 AND number = ?2 AND prep_id IS NOT NULL",
                params![me, no(turn)],
            ),
            Save::MarkSent {
                turn,
                token,
                sending,
                at,
            } => {
                self.one(
                    "送るTurn",
                    "UPDATE turns SET state = 'sent', prep_id = NULL, sent_at = ?3, tokens = ?4,
                            answer_order = ?5, included = ?6
                     WHERE thread_id = ?1 AND number = ?2 AND state = 'waiting'",
                    params![
                        me,
                        no(turn),
                        time::write(*at)?,
                        tokens(&[*token]),
                        sending.order.cast_signed(),
                        included(sending)
                    ],
                )?;
                self.send_with(me, *turn)
            }
            Save::MarkReceived { turn, rest, at } => {
                // 残りを「差し込み中」にしてから、受領にする。逆だと、読まれたように見える時がある
                for left in rest {
                    self.one(
                        "受領していない残り",
                        "UPDATE turn_inputs SET delivery = 'steer', steer_state = 'saving', carried = ?2
                         WHERE id = ?1 AND token = ?3",
                        params![id(left.input.id.0), left.carried, id(left.token.0)],
                    )?;
                }
                let left: Vec<Token> = rest.iter().map(|s| s.token).collect();
                // 替えた先で読まれた。抜いたTurnは、このTurnの記録から分かる
                self.run(
                    "UPDATE threads SET left_out = NULL WHERE id = ?1 AND left_out IS NOT NULL
                     AND provider = (SELECT s.provider FROM turns AS t JOIN sessions AS s ON s.id = t.session_id
                                     WHERE t.thread_id = ?1 AND t.number = ?2)",
                    params![me, no(turn)],
                )?;
                self.one(
                    "受領したTurn",
                    "UPDATE turns SET received_at = ?3, tokens = (
                         SELECT json_group_array(value) FROM json_each(tokens)
                         WHERE value NOT IN (SELECT value FROM json_each(?4)))
                     WHERE thread_id = ?1 AND number = ?2 AND state = 'sent' AND received_at IS NULL",
                    params![me, no(turn), time::write(*at)?, tokens(&left)],
                )
            }
            Save::ReturnToWaiting { turn, silent } => {
                self.one(
                    "待ちに戻すTurn",
                    "UPDATE turns SET state = 'waiting', returned = max(returned, ?3), sent_at = NULL,
                            tokens = NULL, answer_order = NULL, included = NULL,
                            session_id = NULL, model = NULL, effort = NULL,
                            profile_id = NULL, profile_version = NULL
                     WHERE thread_id = ?1 AND number = ?2 AND state = 'sent'",
                    params![me, no(turn), silent],
                )?;
                // 入力の番号を空けられるのは、待ちに戻した後だけ
                self.run(
                    "UPDATE turn_inputs SET token = NULL
                     WHERE thread_id = ?1 AND turn = ?2 AND token IS NOT NULL",
                    params![me, no(turn)],
                )?;
                Ok(())
            }
            Save::Complete { turn, at } => self.one(
                "完了したTurn",
                "UPDATE turns SET state = 'completed', ended_at = ?3, end_note = ?4
                 WHERE thread_id = ?1 AND number = ?2 AND state = 'sent'",
                params![me, no(turn), time::write(*at)?, self.end_note()],
            ),
            Save::Interrupt { turn, why, at } => {
                let (name, by) = names::why(*why);
                let resumed = matches!(
                    why,
                    Why::PlannedStop { resumed: true } | Why::UsageLimit { resumed: true }
                );
                self.one(
                    "中断したTurn",
                    "UPDATE turns SET state = 'interrupted', why = ?3, stopped_by = ?4, resumed = ?5,
                            ended_at = ?6, end_note = ?7
                     WHERE thread_id = ?1 AND number = ?2 AND state IN ('sent', 'unknown')",
                    params![
                        me,
                        no(turn),
                        name,
                        by,
                        resumed,
                        time::write(*at)?,
                        self.end_note()
                    ],
                )?;
                self.withdraw_approvals(me, Some(*turn))
            }
            Save::DoubtCarried { turn } => {
                self.run(
                    "UPDATE turn_inputs SET delivery = 'steer', steer_state = 'unknown', carried = 1
                     WHERE thread_id = ?1 AND turn = ?2 AND withdrawn_at IS NULL",
                    params![me, no(turn)],
                )?;
                Ok(())
            }
            Save::Undo { turn } => self.one(
                "取り消すTurn",
                "UPDATE turns SET undone = 1
                 WHERE thread_id = ?1 AND number = ?2 AND state IN ('completed', 'interrupted')
                     AND undone = 0",
                params![me, no(turn)],
            ),
            Save::MarkResumed { turn } => self.one(
                "続きを始めたTurn",
                "UPDATE turns SET resumed = 1
                 WHERE thread_id = ?1 AND number = ?2 AND why IN ('planned_stop', 'usage_limit') AND resumed = 0",
                params![me, no(turn)],
            ),
            Save::MarkUnknown { turn, at: _ } => {
                self.one(
                    "不明のTurn",
                    "UPDATE turns SET state = 'unknown'
                     WHERE thread_id = ?1 AND number = ?2 AND state = 'sent'",
                    params![me, no(turn)],
                )?;
                self.withdraw_approvals(me, Some(*turn))
            }
            Save::AddSteer { turn, input, token } => self.insert(who, *turn, input, Some(*token)),
            Save::SettleSteer { turn, input, fate } => {
                let fate: SteerFate = *fate;
                self.one(
                    "結果の決まった差し込み",
                    "UPDATE turn_inputs SET steer_state = ?4
                     WHERE id = ?3 AND thread_id = ?1 AND turn = ?2 AND delivery = 'steer'",
                    params![me, no(turn), id(input.0), names::fate(fate)],
                )
            }
            Save::TakeSteer { turn: _, input } => {
                self.taken.insert(*input);
                Ok(())
            }
            Save::AddHold(hold) => {
                // 同じ理由は、新しい方で置き換える
                self.drop_hold(me, *hold)?;
                let (reason, peer, until, tries) = names::hold(*hold)?;
                self.one(
                    "止める理由",
                    "INSERT INTO thread_holds (thread_id, reason, peer, until, tries, at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![me, reason, peer, until, tries, self.now],
                )
            }
            Save::RemoveHold(hold) => match self.drop_hold(me, *hold)? {
                1 => Ok(()),
                _ => Err(Mismatch::Row(format!("{me} に、外す理由がない: {hold:?}")).into()),
            },
        }
    }

    fn drop_hold(&self, me: &str, hold: Hold) -> Result<usize, TurnError> {
        let (reason, peer, ..) = names::hold(hold)?;
        let sql = "DELETE FROM thread_holds WHERE thread_id = ?1 AND reason = ?2 AND peer IS ?3";
        self.run(sql, params![me, reason, peer])
    }

    /// 終わったTurnに添えるわけ。長ければ、文字の間で切る
    fn end_note(&self) -> Option<&str> {
        let note = self.with.end_note.as_deref()?.trim();
        let note = &note[..note.floor_char_boundary(END_NOTE)];
        (!note.is_empty()).then_some(note)
    }

    /// 答えを待つ許可を取り下げる。残すと「利用者の答え待ち」に見え、催促されない。
    /// Turnが終わっただけなら、pushは残す。その場で断ってあり、許可の後に送るのはACZなので、待つプロセスはない
    fn withdraw_approvals(&self, me: &str, turn: Option<TurnNo>) -> Result<(), TurnError> {
        self.run(
            "UPDATE approvals SET state = 'withdrawn', decided_at = ?3
             WHERE thread_id = ?1 AND state = 'waiting'
             AND (?2 IS NULL OR (turn = ?2 AND kind <> 'push'))",
            params![me, turn.map(|no| no.0.cast_signed()), self.now],
        )?;
        Ok(())
    }

    // ── 入力 ──

    fn open(
        &mut self,
        who: ThreadId,
        turn: TurnNo,
        opening: &Opening,
        at: Time,
    ) -> Result<(), TurnError> {
        let at = time::write(at)?;
        // 入力はTurnの行を指すので、Turnを先に作る
        let insert =
            "INSERT INTO turns (thread_id, number, state, created_at, sent_at, received_at,
                          tokens, answer_order, included)
                      VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)";
        let me = id(who.0);
        let no = turn.0.cast_signed();
        let what = "新しいTurn";
        match opening {
            Opening::Waiting(inputs) => {
                let none = None::<String>;
                let row = params![me, no, "waiting", at, none, none, none, none, none];
                self.one(what, insert, row)?;
                let mut inputs = inputs.as_slice().iter();
                inputs.try_for_each(|input| self.put(who, turn, input))
            }
            Opening::Carried {
                inputs,
                tokens: all,
                sending,
            } => {
                let (tokens, order) = (tokens(all.as_slice()), sending.order.cast_signed());
                let row = params![
                    me,
                    no,
                    "sent",
                    at,
                    at,
                    None::<String>,
                    tokens,
                    order,
                    included(sending)
                ];
                self.one(what, insert, row)?;
                for input in inputs.as_slice() {
                    self.move_in(turn, input, true)?;
                }
                // 同じ会話が続くので、Sessionなども同じ
                self.one(
                    "続きのTurn",
                    "UPDATE turns SET (session_id, model, effort, profile_id, profile_version) = (
                         SELECT iif(s.ended_at IS NULL, session_id, NULL), model, effort,
                                was.profile_id, was.profile_version
                         FROM turns AS was LEFT JOIN sessions AS s ON s.id = was.session_id
                         WHERE was.thread_id = ?1 AND was.answer_order < ?3
                         ORDER BY was.answer_order DESC LIMIT 1)
                     WHERE thread_id = ?1 AND number = ?2",
                    params![me, no, order],
                )?;
                self.send_with(&me, turn)
            }
            Opening::SelfStarted { token, sending } => {
                let (tokens, order) = (tokens(&[*token]), sending.order.cast_signed());
                let row = params![me, no, "sent", at, at, at, tokens, order, included(sending)];
                self.one(what, insert, row)?;
                self.send_with(&me, turn)
            }
        }
    }

    /// SessionとモデルとProfileの版。渡されなかった項目は変えない
    fn send_with(&self, me: &str, turn: TurnNo) -> Result<(), TurnError> {
        let Some(with) = &self.with.sending else {
            return Ok(());
        };
        self.one(
            "送るTurnのSession",
            "UPDATE turns SET session_id = ifnull(?3, session_id), model = ifnull(?4, model),
                    effort = ifnull(?5, effort), profile_id = ifnull(?6, profile_id),
                    profile_version = ifnull(?7, profile_version)
             WHERE thread_id = ?1 AND number = ?2",
            params![
                me,
                turn.0.cast_signed(),
                with.session.map(|s| s.to_string()),
                with.model,
                with.effort,
                with.profile.map(|p| p.0.to_string()),
                with.profile.map(|p| p.1)
            ],
        )
    }

    /// 待ちのTurnに入れる
    fn put(&mut self, who: ThreadId, turn: TurnNo, input: &Input) -> Result<(), TurnError> {
        if self.taken.contains(&input.id) {
            return self.move_in(turn, input, false);
        }
        match input.resent_from {
            Some(from) => self.resend(who, turn, input, from),
            None => self.insert(who, turn, input, None),
        }
    }

    /// 外した差し込みを、同じ行のまま移す。続きのTurnへ移すときだけ、番号を残す
    fn move_in(&mut self, turn: TurnNo, input: &Input, keep: bool) -> Result<(), TurnError> {
        if !self.taken.remove(&input.id) {
            return Err(Mismatch::Row(format!("外していない差し込み: {}", id(input.id.0))).into());
        }
        self.one(
            "移す差し込み",
            "UPDATE turn_inputs SET turn = ?2, delivery = 'with_turn', steer_state = NULL,
                    carried = 0, token = iif(?3, token, NULL)
             WHERE id = ?1 AND delivery = 'steer'",
            params![id(input.id.0), turn.0.cast_signed(), keep],
        )
    }

    /// 同じ中身の新しい行を作る（T11）。規則は、送り手と元のIDだけを返す
    fn resend(
        &self,
        who: ThreadId,
        turn: TurnNo,
        input: &Input,
        from: InputId,
    ) -> Result<(), TurnError> {
        self.one(
            "送り直す元の入力",
            "INSERT INTO turn_inputs (id, thread_id, turn, kind, body, attachments, from_thread,
                 message_id, about_turn, approval_id, origin_ref, source_ai, source_checked_at,
                 enforced_ai, read_at, written_turn, written_reads, resent_from, created_at)
             SELECT ?1, thread_id, ?3, kind, body, attachments, from_thread, message_id, about_turn,
                 approval_id, origin_ref, source_ai, source_checked_at, enforced_ai, read_at, written_turn,
                 written_reads, id, ?5
             FROM turn_inputs WHERE id = ?4 AND thread_id = ?2 AND kind = ?6",
            params![
                id(input.id.0),
                id(who.0),
                turn.0.cast_signed(),
                id(from.0),
                self.now,
                names::kind(input.source).name
            ],
        )
    }

    fn insert(
        &self,
        who: ThreadId,
        turn: TurnNo,
        input: &Input,
        steer: Option<Token>,
    ) -> Result<(), TurnError> {
        let kind = names::kind(input.source);
        let mut message = kind.message.map(|m| id(m.0));
        // 中身が届いたのは、外からの入力だけ。やり取りの本文はメッセージにあり、ACZの知らせは本文を持たない
        let outside = matches!(input.source, Source::User | Source::Wmh | Source::Kbp);
        let content = self.with.input.as_ref().filter(|_| outside);
        let mut letter = None;
        if let Source::Thread(..) = input.source {
            letter = self.with.letter.as_ref();
            if kind.name == "reply" {
                // 依頼ではなく、返信の行を指す。読むときに、返した先へ戻す
                message = self.reply_row.clone();
            }
        }
        let empty = Checked::default();
        let (source, at, enforced) = checked(content.map_or(&empty, |c| &c.value))?;
        let attachments = content.map_or(&[][..], |c| &c.attachments);
        // 確かめた後に片付けで消えることがあるので、入力と同じ確定で見る
        let moved = content.and_then(|c| c.moved_from);
        let held = match moved {
            Some(from) => pointed_by(self.tx.conn(), from, attachments)?,
            None => all_of(self.tx.conn(), who, attachments)?,
        };
        if !attachments.is_empty() && !held {
            return Err(Mismatch::Row("添付が、この会話にない".into()).into());
        }
        let attachments: Vec<_> = attachments.iter().map(ToString::to_string).collect();
        self.one(
            "新しい入力",
            "INSERT INTO turn_inputs (id, thread_id, turn, kind, body, attachments, from_thread,
                 message_id, about_turn, approval_id, origin_ref, source_ai, source_checked_at,
                 enforced_ai, written_turn, written_reads, delivery, token, steer_state, created_at,
                 moved_from, read_at, resent_from)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18,
                 ?19, ?20, ?21, ?22, (SELECT resent_from FROM turn_inputs WHERE id = ?21))",
            params![
                id(input.id.0),
                id(who.0),
                turn.0.cast_signed(),
                kind.name,
                content.and_then(|c| c.body.as_ref()),
                json!(attachments).to_string(),
                kind.from.map(|from| id(from.0)),
                message,
                kind.about.map(|no| no.0.cast_signed()),
                (kind.approval.map(|a| id(a.0)))
                    .or_else(|| content.and_then(|c| c.ask).map(|a| a.to_string())),
                content.and_then(|c| c.origin.as_ref()),
                source,
                at,
                enforced,
                letter.map(|l| l.turn.0.cast_signed()),
                letter.map(|l| l.reads.cast_signed()),
                if steer.is_some() { "steer" } else { "with_turn" },
                steer.map(|token| id(token.0)),
                steer.map(|_| "saving"),
                self.now,
                moved.map(|from| from.to_string()),
                content.and_then(|c| c.read_at.as_ref())
            ],
        )
    }

    // ── メッセージ ──

    fn message(&mut self, m: &Message) -> Result<(), TurnError> {
        let (kind, confirm) = match m.kind {
            MessageKind::Request { confirm } => ("request", confirm),
            MessageKind::Question => ("question", false),
            MessageKind::Notice => ("notice", false),
        };
        let (stage, open, ending) = match m.stage {
            Stage::Receiver { accepted, marks } => ("open", Some((accepted, marks)), None),
            Stage::Sender { accepted, marks } => ("asked", Some((accepted, marks)), None),
            Stage::Done(ending) => ("closed", None, Some(ending)),
        };
        let me = id(m.id.0);
        let known = self
            .tx
            .conn()
            .prepare_cached("SELECT 1 FROM messages WHERE id = ?1")?
            .query_row([&me], |_| Ok(()))
            .optional()?
            .is_some();
        if !self.messages.iter().any(|(id, _)| *id == me) {
            self.messages.push((me.clone(), !known));
        }
        if !known {
            return self.write_letter(&me, (m.from, m.to), (kind, stage, ending, confirm), None);
        }
        let (accepted, marks) = open.unwrap_or_default();
        let told = marks.halted.then(|| self.halted_turn(m.id)).flatten();
        // 段階と印は、一度に変える。印を戻せるのは、番が替わるときだけなので。番が替わらない限り、印、
        // 確認、引き受けの時刻は、初めのものを残す。終わったら、そのままにする
        self.one(
            "変えるメッセージ",
            "UPDATE messages SET stage = ?2, ending = ?3, rev = rev + 1,
                    closed_at = iif(?3 IS NULL, NULL, ?4),
                    confirmed_at = iif(confirm = 1 AND NOT ?5, ifnull(confirmed_at, ?4), NULL),
                    accepted_at = CASE WHEN ?3 IS NOT NULL THEN accepted_at
                                       WHEN ?6 THEN ifnull(accepted_at, ?4) END,
                    reminded_at = CASE WHEN ?3 IS NOT NULL THEN reminded_at
                                       WHEN ?7 THEN ifnull(reminded_at, ?4) END,
                    silence_told_at = CASE WHEN ?3 IS NOT NULL THEN silence_told_at
                                           WHEN ?8 THEN ifnull(silence_told_at, ?4) END,
                    halted_turn = CASE WHEN ?3 IS NOT NULL THEN halted_turn
                                       WHEN ?9 THEN ifnull(?10, halted_turn) END
             WHERE id = ?1 AND stage <> 'closed'
             AND (NOT ?9 OR ifnull(?10, halted_turn) IS NOT NULL)",
            params![
                me,
                stage,
                ending.map(names::ending),
                self.now,
                confirm,
                accepted,
                marks.nudge != Nudge::None,
                marks.nudge == Nudge::SilentTold,
                marks.halted,
                told.map(|no| no.0.cast_signed())
            ],
        )?;
        match self.reply {
            Some(reply) if reply.to == m.id => self.reply(m, reply),
            _ => Ok(()),
        }
    }

    /// 番を持つ側の、止まったTurn。規則のメッセージは番号を持たないので、同じ変更にある知らせから取る
    fn halted_turn(&self, message: MessageId) -> Option<TurnNo> {
        let inputs = self.saves.iter().flat_map(|save| match save {
            BoardSave::Thread(_, Save::PutInput { input, .. }) => std::slice::from_ref(input),
            BoardSave::Thread(
                _,
                Save::OpenTurn {
                    opening: Opening::Waiting(inputs),
                    ..
                },
            ) => inputs.as_slice(),
            _ => &[],
        });
        let mut turns = inputs.filter_map(|input| match input.source {
            Source::Acz(Own::Halted(id, turn)) if id == message => Some(turn),
            _ => None,
        });
        turns.next()
    }

    /// 返信の行。相手の入力が指すので、入力より先に書く
    fn reply(&mut self, m: &Message, reply: Reply) -> Result<(), TurnError> {
        let row = self.tx.new_id().map_err(StoreError::from)?.to_string();
        let to = if m.to == reply.by { m.reply_to } else { m.to };
        self.write_letter(
            &row,
            (reply.by, to),
            ("reply", "closed", None, false),
            Some(reply),
        )?;
        self.messages.push((row.clone(), true));
        self.reply_row = Some(row);
        Ok(())
    }

    fn write_letter(
        &self,
        me: &str,
        (from, to): (ThreadId, ThreadId),
        (kind, stage, ending, confirm): (&str, &str, Option<Ending>, bool),
        reply: Option<Reply>,
    ) -> Result<(), TurnError> {
        let letter = self.with.letter.as_ref();
        let letter = letter.ok_or_else(|| Mismatch::Row("メッセージの本文がない".into()))?;
        let (source, at, enforced) = checked(&letter.value)?;
        let task = letter.task.as_ref();
        self.one(
            "新しいメッセージ",
            "INSERT INTO messages (id, kind, from_thread, from_turn, reply_thread, to_thread, reply_to,
                 reply_as, task_ref, task_version, source_ai, source_checked_at, enforced_ai, body,
                 written_reads, stage, ending, confirm, created_at, closed_at)
             VALUES (?1, ?2, ?3, ?4, ?3, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                 ?18, iif(?15 = 'closed', ?18, NULL))",
            params![
                me,
                kind,
                id(from.0),
                letter.turn.0.cast_signed(),
                id(to.0),
                reply.map(|r| id(r.to.0)),
                reply.map(|r| names::reply_as(r.how)),
                task.map(|t| &t.0),
                task.map(|t| t.1),
                source,
                at,
                enforced,
                letter.body,
                letter.reads.cast_signed(),
                stage,
                ending.map(names::ending),
                confirm,
                self.now
            ],
        )
    }

    // ── 片付けと知らせ ──

    fn gone(&mut self, who: ThreadId) -> Result<(), TurnError> {
        self.threads.push(who);
        let me = &id(who.0);
        let sql = match self.with.removal {
            Removal::Archive => {
                "UPDATE threads SET archived_at = ?2, rev = rev + 1
                 WHERE id = ?1 AND archived_at IS NULL AND deleted_at IS NULL"
            }
            Removal::Delete => {
                "UPDATE threads SET deleted_at = ?2, rev = rev + 1
                 WHERE id = ?1 AND archived_at IS NULL AND deleted_at IS NULL"
            }
        };
        self.one("片付けるThread", sql, params![me, self.now])?;
        self.withdraw_approvals(me, None)?;
        // 続きをしていた仕事も終わるので、前の会話に残る問いも、答えの届く先がない
        let sql = format!(
            "{LINE} UPDATE approvals SET state = 'withdrawn', decided_at = ?2
             WHERE kind = 'ask' AND state = 'waiting' AND thread_id IN (SELECT id FROM line)"
        );
        self.run(&sql, params![me, self.now])?;
        // 答えを待つ対象を終え、担当を空ける（7章）
        for sql in [
            "UPDATE awaited SET ended_at = ?2 WHERE thread_id = ?1 AND ended_at IS NULL",
            "UPDATE thread_actors SET detached_at = ?2 WHERE thread_id = ?1 AND detached_at IS NULL",
        ] {
            self.run(sql, params![me, self.now])?;
        }
        Ok(())
    }

    fn tell(&mut self, notice: &UserNotice) -> Result<(), TurnError> {
        let notice = match notice {
            UserNotice::RoundTrip { from, stopped } => Notice {
                kind: "round_trip".into(),
                thread: Some(*stopped),
                body: json!({ "peer": id(from.0) }),
                once: None,
            },
            UserNotice::Cycle(cycle) => {
                let links = cycle.0.iter();
                let links =
                    links.map(|(m, who)| json!({ "message": id(m.0), "holder": id(who.0) }));
                Notice {
                    kind: "cycle".into(),
                    thread: None,
                    body: json!({ "links": links.collect::<Vec<_>>() }),
                    once: Some(names::cycle(cycle)),
                }
            }
        };
        with::notify(self.tx, &notice)?;
        Ok(())
    }
}

/// 送ったか、送ったTurnに入力を足したなら、そのTurn
fn read_by_provider(save: &BoardSave) -> Option<(ThreadId, TurnNo)> {
    let BoardSave::Thread(who, save) = save else {
        return None;
    };
    match save {
        Save::MarkSent { turn, .. }
        | Save::AddSteer { turn, .. }
        | Save::OpenTurn {
            turn,
            opening: Opening::Carried { .. } | Opening::SelfStarted { .. },
            ..
        } => Some((*who, *turn)),
        _ => None,
    }
}

/// 状態か入力の変わったTurnと、新しく作ったか
fn turn_of(save: &Save) -> Option<(TurnNo, bool)> {
    match save {
        Save::OpenTurn { turn, .. } => Some((*turn, true)),
        Save::PutInput { turn, .. }
        | Save::WithdrawInput { turn, .. }
        | Save::CloseUnsent { turn, .. }
        | Save::StartPrep { turn, .. }
        | Save::ClearPrep { turn }
        | Save::MarkSent { turn, .. }
        | Save::MarkReceived { turn, .. }
        | Save::ReturnToWaiting { turn, .. }
        | Save::Complete { turn, .. }
        | Save::Interrupt { turn, .. }
        | Save::DoubtCarried { turn }
        | Save::MarkResumed { turn }
        | Save::Undo { turn }
        | Save::MarkUnknown { turn, .. }
        | Save::AddSteer { turn, .. }
        | Save::SettleSteer { turn, .. }
        | Save::TakeSteer { turn, .. } => Some((*turn, false)),
        Save::AddHold(_) | Save::RemoveHold(_) => None,
    }
}

fn tokens(all: &[Token]) -> String {
    let all: Vec<_> = all.iter().map(|token| id(token.0)).collect();
    json!(all).to_string()
}

/// 会話に入っている、前のTurnの範囲
fn included(sending: &Sending) -> Option<String> {
    sending.context.as_ref().map(ranges_text)
}

/// 番号の範囲の列（`turns.included` と `threads.left_out` の書き方）
pub(super) fn ranges_text(turns: &TurnSet) -> String {
    let ranges: Vec<_> = turns.ranges().iter().map(|(a, b)| [a.0, b.0]).collect();
    json!(ranges).to_string()
}
