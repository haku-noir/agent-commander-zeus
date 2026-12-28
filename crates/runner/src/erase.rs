//! 秘密を消す（docs/DETAIL.md 11章「秘密を消す」）。会話の持ち主がメモリに持つ分も、書き出させてから消す。
//!
//! 順番：書き出す → 探す → 書き出す → DBから消す → 書き出す → 控えを直して確かめる。
//!
//! - 初めの書き出しで、応答の途中の文章も、件数に入る。
//! - 二度目は、探している間に届いた分を、DBから消す分に入れる。
//! - 三度目は、消している間に届いた分を保存させ、終わりの確かめで見つける。消す前に読んだ準備も、作り直させる。
//!
//! 応答は止めない。会話の保存を待たせるのは、DBを変える間だけ。

use std::sync::mpsc::channel;
use std::time::Instant;

use acz_rules::ThreadId;
use acz_store::{Look, Ready, RedactError, Redacted, Secrets, StoreError, Wish};

use crate::news::News;
use crate::owner::Msg;
use crate::runner::{Runner, Stopped};

/// 会話の持ち主の、書き出した後の様子。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Memory {
    /// 決めた時間に答えなかった。何を持っているか分からない。
    pub silent: Vec<ThreadId>,
    /// 鍵の途中に見えるので、保存せずに持っているものがある。
    pub held: Vec<ThreadId>,
    /// 応答している。この後に、同じ文字列をまた書くことがある。
    pub answering: Vec<ThreadId>,
}

impl Memory {
    /// 保存していないものが、残っていない。
    pub fn is_settled(&self) -> bool {
        self.silent.is_empty() && self.held.is_empty()
    }
}

/// 消した結果。
#[derive(Debug)]
pub struct Cleared {
    /// `None` なら、DBにもファイルにも見つからなかったが、メモリの分を見切れていない。操作IDは覚えていないので、
    /// 同じIDで、もう一度行える。
    pub done: Option<Redacted>,
    pub memory: Memory,
}

impl Cleared {
    /// まだ消し切れていないか、確かめ切れていない。
    pub fn is_pending(&self) -> bool {
        match &self.done {
            None => true,
            Some(Redacted::Done(done)) => done.pending,
            Some(Redacted::Before(_) | Redacted::Nothing(_)) => !self.memory.is_settled(),
        }
    }
}

impl Runner {
    /// 消す前に示すものを集める。応答の途中の文章は、保存してから探す。
    pub fn look_for(
        &self,
        secrets: &Secrets,
    ) -> Result<Result<(Look, Memory), StoreError>, Stopped> {
        let memory = self.pour(false)?;
        let redactor = self.save(|writer| writer.redactor())?;
        Ok(redactor.look(secrets).map(|look| (look, memory)))
    }

    /// 消す。控えを直し終えるまで返らない。**会話の持ち主のスレッドから呼ばない。** 互いに待って固まる。
    pub fn redact(&self, wish: Wish) -> Result<Result<Cleared, RedactError>, Stopped> {
        let memory = self.pour(false)?;
        let redactor = self.save(|writer| writer.redactor())?;
        let prepared = match redactor.prepare(wish) {
            Err(why) => return Ok(Err(why)),
            Ok(Ready::Go(prepared)) => prepared,
            Ok(Ready::Before(past)) => {
                let done = Some(Redacted::Before(past));
                return Ok(Ok(Cleared { done, memory }));
            }
            // 見切れていないのに、「どこにもない」とは答えない
            Ok(Ready::Nothing(_)) if !memory.is_settled() => {
                return Ok(Ok(Cleared { done: None, memory }));
            }
            Ok(Ready::Nothing(unfound)) => {
                let noted = self.save(|writer| writer.note_unfound(unfound))?;
                (self.shared.news)(News::Erased);
                return Ok(noted.map(|searched| Cleared {
                    done: Some(Redacted::Nothing(searched)),
                    memory,
                }));
            }
        };
        self.pour(false)?;
        let erasing = match self.save(|writer| writer.erase(*prepared))? {
            Ok(erasing) => erasing,
            Err(why) => return Ok(Err(why)),
        };
        // 控えを直し終えるまで待たせない。画面には、もう消えたものが出ている
        (self.shared.news)(News::Erased);
        // ここから先で止まっても、途中の印が残る
        let memory = self.pour(true)?;
        let erasing = match memory.is_settled() {
            true => erasing,
            false => erasing.unsettled(),
        };
        Ok(erasing.finish().map(|done| Cleared {
            done: Some(Redacted::Done(Box::new(done))),
            memory,
        }))
    }

    /// 消す前に読んだ準備を、作り直させる。WMHとKBPで消された対象の写しを、消した後に呼ぶ。
    /// **会話の持ち主のスレッドから呼ばない。**
    pub fn forget_prepared(&self) -> Result<Memory, Stopped> {
        self.pour(true)
    }

    /// すべての会話の持ち主に、メモリの分を書き出させる。
    fn pour(&self, erased: bool) -> Result<Memory, Stopped> {
        if self.shared.is_over() {
            return Err(Stopped);
        }
        let until = Instant::now() + self.shared.waits.pour;
        let (reply, answered) = channel();
        let ask = || Msg::Pour {
            erased,
            reply: reply.clone(),
        };
        let mut silent = self.shared.tell_seated(ask);
        // 答えずに終わった持ち主も、待ち続けない
        drop(reply);
        let mut memory = Memory::default();
        while !silent.is_empty() {
            let wait = until.saturating_duration_since(Instant::now());
            let Ok((who, told)) = answered.recv_timeout(wait) else {
                break;
            };
            silent.retain(|one| *one != who);
            if told.held {
                memory.held.push(who);
            }
            if told.answering {
                memory.answering.push(who);
            }
        }
        if self.shared.is_over() {
            return Err(Stopped);
        }
        memory.silent = silent;
        for all in [&mut memory.silent, &mut memory.held, &mut memory.answering] {
            all.sort();
        }
        Ok(memory)
    }
}
