//! 依頼と質問の場面を作る道具。`decide_in` と `decide_message` だけで動かす。

use acz_rules::*;

use super::{A, B, BoardStore};

pub const NOW: Time = Time(1_000);
pub const C: ThreadId = ThreadId(3);
pub const M: MessageId = MessageId(1);

pub struct Test {
    pub s: BoardStore,
    pub ids: u128,
    /// 直前の変更で待ちに入ったもの。
    pub got: Vec<(ThreadId, Source)>,
}

pub fn request(confirm: bool) -> MessageKind {
    MessageKind::Request { confirm }
}

pub const DECLINE: ReplyAs = ReplyAs::Decline;
pub const ACCEPT: ReplyAs = ReplyAs::Accept { text: false };
pub const ACCEPT_TEXT: ReplyAs = ReplyAs::Accept { text: true };

impl Test {
    pub fn new() -> Self {
        let (s, ids, got) = (BoardStore::new(&[A, B, C]), 100, vec![]);
        Self { s, ids, got }
    }

    pub fn ids(&mut self) -> impl FnMut() -> InputId + use<> {
        self.ids += 100;
        let mut id = self.ids;
        move || {
            id += 1;
            InputId(id)
        }
    }

    #[track_caller]
    pub fn save(&mut self, decision: Decision<BoardChange>) -> &[(ThreadId, Source)] {
        let Decision::Change(change) = decision else {
            panic!("変わらなかった: {decision:?}")
        };
        self.got = self.s.delivered(&change);
        self.s.save(&change.save);
        self.s.board();
        &self.got
    }

    pub fn decide(&mut self, op: MessageOp) -> Decision<BoardChange> {
        decide_message(&self.s.board(), op, NOW, &mut self.ids())
    }

    #[track_caller]
    pub fn message(&mut self, op: MessageOp) -> &[(ThreadId, Source)] {
        let decision = self.decide(op);
        self.save(decision)
    }

    #[track_caller]
    pub fn send(&mut self, id: u128, kind: MessageKind, from: ThreadId, to: ThreadId) {
        let id = MessageId(id);
        self.message(MessageOp::Send { id, kind, from, to });
    }

    #[track_caller]
    pub fn reply(&mut self, id: u128, by: ThreadId, answer: ReplyAs) -> &[(ThreadId, Source)] {
        let id = MessageId(id);
        self.message(MessageOp::Reply {
            id,
            by,
            answer,
            lacking: false,
        })
    }

    #[track_caller]
    pub fn refused(&mut self, op: MessageOp, rule: Rule, why: Refusal) {
        assert_eq!(self.decide(op), Decision::Refuse(rule, why));
    }

    #[track_caller]
    pub fn op(&mut self, who: ThreadId, op: Op) -> &[(ThreadId, Source)] {
        let decision = decide_in(&self.s.board(), who, op, NOW, &mut self.ids());
        self.save(decision)
    }

    #[track_caller]
    pub fn arrive(&mut self, who: ThreadId, source: Source) -> InputId {
        let id = self.ids()();
        let input = Input::new(id, source);
        let duplicate = false;
        self.op(who, Op::Arrive { input, duplicate });
        id
    }

    /// 待ちのTurnを始めて、受領まで進める。
    #[track_caller]
    pub fn start(&mut self, who: ThreadId) {
        let id = self.ids()().0;
        let (prep, token) = (PrepId(id), Token(id));
        self.op(who, Op::Prepare { prep });
        self.op(
            who,
            Op::Commit {
                prep,
                token,
                left_out: TurnSet::default(),
            },
        );
        self.op(who, Op::Ack { token });
    }

    #[track_caller]
    pub fn end(&mut self, who: ThreadId) {
        let thread = self.s.thread(who).thread();
        let tokens = thread.sent().unwrap().1.tokens().as_slice().to_vec();
        let unread = vec![];
        self.op(who, Op::Complete { tokens, unread });
    }

    #[track_caller]
    pub fn fail(&mut self, who: ThreadId, cause: Cause) -> &[(ThreadId, Source)] {
        let token = self.tokens(who)[0];
        self.op(who, Op::Interrupt { token, cause })
    }

    pub fn follow(&mut self, who: ThreadId) -> Vec<(ThreadId, Source)> {
        match follow_up(&self.s.board(), who, NOW, &mut self.ids()) {
            Decision::RecordOnly(Rule::M3) => vec![],
            decision => self.save(decision).to_vec(),
        }
    }

    pub fn cycles(&mut self) -> usize {
        match find_cycles(&self.s.board(), NOW) {
            Decision::RecordOnly(Rule::M7) => 0,
            Decision::Change(change) => {
                self.s.save(&change.save);
                change.save.len()
            }
            other => panic!("{other:?}"),
        }
    }

    pub fn waiting(&self, who: ThreadId) -> Vec<Source> {
        let thread = self.s.thread(who).thread();
        let inputs = thread.waiting().flat_map(|(_, i, _)| i.as_slice());
        inputs.map(|i| i.source).collect()
    }

    /// AがBに依頼し、Bが受け取って応答している。
    pub fn requested(confirm: bool) -> Self {
        let mut t = Self::new();
        t.send(1, request(confirm), A, B);
        t.start(B);
        t
    }

    /// Bが質問を返し、Aがそれを受け取って応答している。
    pub fn asked_back() -> Self {
        let mut t = Self::requested(false);
        t.reply(1, B, ReplyAs::Question);
        t.end(B);
        t.start(A);
        t
    }

    pub fn holder(&self) -> Option<ThreadId> {
        self.s.message(1).open().map(|(holder, _, _)| holder)
    }

    pub fn end_of(&self, id: u128) -> Ending {
        match self.s.message(id).stage {
            Stage::Done(end) => end,
            stage => panic!("終わっていない: {stage:?}"),
        }
    }
}

pub fn reminder(id: u128) -> Source {
    Source::Acz(Own::Reminder(MessageId(id)))
}

pub fn silent(id: u128) -> Source {
    Source::Acz(Own::Silent(MessageId(id)))
}

pub fn closed(id: u128) -> Source {
    Source::Acz(Own::Closed(MessageId(id)))
}

pub fn reply_from(who: ThreadId) -> Source {
    Source::Thread(who, Mail::Reply(M))
}

impl Test {
    pub fn decide_op(&mut self, who: ThreadId, op: Op) -> Decision<BoardChange> {
        decide_in(&self.s.board(), who, op, NOW, &mut self.ids())
    }

    /// 待ちのTurnを準備し、送ると決める。書き込む権利を返す。
    #[track_caller]
    pub fn commit(&mut self, who: ThreadId, n: u128) -> WritePermit {
        let (prep, token) = (PrepId(n), Token(n));
        self.op(who, Op::Prepare { prep });
        self.write_op(
            who,
            Op::Commit {
                prep,
                token,
                left_out: TurnSet::default(),
            },
        )
    }

    /// 差し込む。入力も番号も `n`。
    #[track_caller]
    pub fn steer(&mut self, who: ThreadId, n: u128, source: Source) -> WritePermit {
        self.write_op(who, steer(n, source))
    }

    #[track_caller]
    fn write_op(&mut self, who: ThreadId, op: Op) -> WritePermit {
        let Decision::Change(mut change) = self.decide_op(who, op) else {
            panic!("書き込めない")
        };
        self.s.save(&change.save);
        match change.then.pop() {
            Some((_, Act::Write(permit))) => permit,
            other => panic!("{other:?}"),
        }
    }

    pub fn first_input(&self, who: ThreadId) -> InputId {
        let thread = self.s.thread(who).thread();
        let first = thread.waiting().next().unwrap();
        first.1.as_slice()[0].id
    }

    /// 今の送信済みのTurnの番号。
    pub fn tokens(&self, who: ThreadId) -> Vec<Token> {
        let thread = self.s.thread(who).thread();
        thread.sent().unwrap().1.tokens().as_slice().to_vec()
    }
}

pub fn steer(n: u128, source: Source) -> Op {
    let input = Input::new(InputId(n), source);
    Op::Steer {
        input,
        token: Token(n),
        supported: true,
    }
}
