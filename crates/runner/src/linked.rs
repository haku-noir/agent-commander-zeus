//! 接続の今の様子。DBには出ない。

use acz_provider_traits::link::{Leftover, Token};

/// 会話のCLIの、今の様子。停止を保存した後は、DBのTurnはもう終わっているので、CLIがまだ動いているかは、
/// ここでしか分からない。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Linked {
    /// 開いていて、応答していない。
    Idle,
    Answering,
    /// 停止は保存したが、プロバイダの応答がまだ終わっていない。終わるまで、次を送らない。
    Stopping,
    /// CLIの終わりを待っている。
    Closing,
}

/// 会話のCLIの様子と、応答の外で残っているもの。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkState {
    pub now: Linked,
    pub left: Leftover,
}

/// 使っていないCLIを、閉じないわけ。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// 裏で動いている処理がある。
    Working(u32),
    /// 後で自分から始める予約が、残っているかもしれない。閉じると失われる。
    Booked,
    /// 残っているかを、プロバイダが知らせない。
    Unknown,
}

impl LinkState {
    /// 応答していないのに閉じないなら、そのわけ。使わないまま時間が経てば閉じるものは `None`。
    pub fn kept(&self) -> Option<Kept> {
        match self.left {
            _ if self.now != Linked::Idle => None,
            Leftover { running: None, .. } => Some(Kept::Unknown),
            Leftover {
                running: Some(n @ 1..),
                ..
            } => Some(Kept::Working(n)),
            Leftover { booked: true, .. } => Some(Kept::Booked),
            Leftover { .. } => None,
        }
    }
}

/// プロバイダが、まだ終わったと言っていないもの。空になるまで、次を送らない。
///
/// 一つの真偽では足りない。送った入力と、自分から始まった応答が重なることと、読まれなかった差し込みで続けて
/// 応答することがあり、一つ目の終わりで、全部が終わったと取り違える。
#[derive(Debug, Default)]
pub(crate) struct Running(Vec<(Token, Begun)>);

type Begun = bool;

impl Running {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn first(&self) -> Option<Token> {
        self.0.first().map(|(token, _)| *token)
    }

    /// 入力を書いた。
    pub fn sent(&mut self, token: Token) {
        self.0.push((token, false));
    }

    /// 書いていなかった。
    pub fn unsent(&mut self, token: Token) {
        self.0.retain(|(t, _)| *t != token);
    }

    pub fn self_began(&mut self, token: Token) {
        self.0.push((token, true));
    }

    /// 知らない番号なら、今の応答の中で読まれた差し込みか、CLIが付けた番号。その終わりは、応答の番号で届く。
    pub fn began(&mut self, token: Token) {
        let known = self.0.iter_mut().filter(|(t, _)| *t == token);
        known.for_each(|(_, begun)| *begun = true);
    }

    /// 応答は一度に一つなので、始まっていたものは、どれも終わった。`unread` で、続けて応答する。
    pub fn completed(&mut self, read: &[Token], unread: &[Token]) {
        self.0.retain(|(t, begun)| !begun && !read.contains(t));
        self.0.extend(unread.iter().map(|t| (*t, false)));
    }

    /// 始まらないまま取り消されたのなら、その入力だけが終わった。ほかは、応答が途中で終わった。
    pub fn broken(&mut self, token: Token) {
        let waiting = self.0.iter().position(|one| *one == (token, false));
        match waiting {
            Some(at) => drop(self.0.remove(at)),
            None => self.0.retain(|(_, begun)| !begun),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SENT: Token = Token(1);
    const OWN: Token = Token(2);
    const STEER: Token = Token(3);

    fn both() -> Running {
        let mut running = Running::default();
        running.sent(SENT);
        running.self_began(OWN);
        running
    }

    #[test]
    fn one_end_does_not_end_the_other() {
        // 自分から始まった応答だけが終わった。送った入力は、これから始まる
        let mut running = both();
        running.completed(&[OWN], &[]);
        assert_eq!(running.first(), Some(SENT));
        let mut running = both();
        running.broken(OWN);
        assert_eq!(running.first(), Some(SENT));
        // 送った入力だけが、始まらずに取り消された
        let mut running = both();
        running.broken(SENT);
        assert_eq!(running.first(), Some(OWN));
    }

    #[test]
    fn an_input_read_inside_the_other_ends_with_it() {
        for by_steer in [false, true] {
            let mut running = both();
            running.began(SENT);
            // 終わりは、送った番号か、読まれた差し込みの番号で届く
            running.broken(if by_steer { STEER } else { SENT });
            assert!(running.is_empty(), "{running:?}");
            let mut running = both();
            running.completed(&[OWN, SENT], &[]);
            assert!(running.is_empty());
        }
    }

    #[test]
    fn an_unread_steer_goes_on() {
        let mut running = Running::default();
        running.sent(SENT);
        running.began(SENT);
        running.began(STEER);
        running.completed(&[SENT], &[STEER]);
        assert_eq!(running.first(), Some(STEER));
        running.began(STEER);
        running.broken(STEER);
        assert!(running.is_empty());
    }
}
