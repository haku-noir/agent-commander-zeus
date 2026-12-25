//! AIに送ってよいかの値（製品間の約束4章、9章「値の付け方」）。3製品で同じ答えになる。

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;

/// プロバイダの名前。ACZの接続の単位（`claude`、`codex`、`agy` など）。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Provider(pub String);

impl From<&str> for Provider {
    fn from(name: &str) -> Self {
        Self(name.into())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Access {
    Allow,
    Deny,
}

/// 一括の値と、それと違うプロバイダの値。
///
/// 名前の書いていないプロバイダには、後から増えたものも含めて、一括の値が効く。
/// 一括と同じ値は持たないので、意味が同じなら `==` も成り立つ。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visibility {
    all: Access,
    except: BTreeSet<Provider>,
}

/// 読む相手（`--for`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reader {
    /// このプロバイダに送ってよいもの。
    Ai(Provider),
    /// すべてのプロバイダに送ってよいもの。相手が分からないときも、これにする。
    AnyAi,
    /// 一つ以上のプロバイダに送ってよいもの。自動処理だけが使える。
    Index,
    /// すべて。
    Human,
}

impl Reader {
    /// `--for` と `ACZ_FOR` の書き方。違えば `None`。
    pub fn named(text: &str) -> Option<Self> {
        let plain =
            |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_');
        Some(match text {
            "ai" => Self::AnyAi,
            "index" => Self::Index,
            "human" => Self::Human,
            _ => {
                let name = text.strip_prefix("ai:")?;
                let usable = (1..=32).contains(&name.len()) && name.bytes().all(plain);
                Self::Ai(usable.then(|| name.into())?)
            }
        })
    }

    pub fn name(&self) -> String {
        match self {
            Self::Ai(provider) => ["ai:", &provider.0].concat(),
            Self::AnyAi => "ai".into(),
            Self::Index => "index".into(),
            Self::Human => "human".into(),
        }
    }

    /// 会話の相手か。値のファイルに書き足すのは、このときだけ。
    pub fn is_ai(&self) -> bool {
        matches!(self, Self::Ai(_) | Self::AnyAi)
    }
}

impl Visibility {
    pub fn new(all: Access, except: impl IntoIterator<Item = (Provider, Access)>) -> Self {
        // 同じ名前が二度あれば、送れない方にする
        let mut table: BTreeMap<Provider, Access> = BTreeMap::new();
        for (name, value) in except {
            let old = table.entry(name).or_insert(value);
            *old = value.max(*old);
        }
        let except = table.into_iter().filter(|(_, v)| *v != all);
        Self {
            all,
            except: except.map(|(name, _)| name).collect(),
        }
    }

    /// どのプロバイダにも送ってよい。
    pub fn open() -> Self {
        Self::new(Access::Allow, [])
    }

    /// どのプロバイダにも送れない。値を確かめたことのないものも、これとして扱う（ACZ-23）。
    pub fn closed() -> Self {
        Self::new(Access::Deny, [])
    }

    pub fn all(&self) -> Access {
        self.all
    }

    /// 一括の値と違うプロバイダと、その値。
    pub fn except(&self) -> impl Iterator<Item = (&Provider, Access)> {
        let other = match self.all {
            Access::Allow => Access::Deny,
            Access::Deny => Access::Allow,
        };
        self.except.iter().map(move |name| (name, other))
    }

    pub fn get(&self, provider: &Provider) -> Access {
        let mut except = self.except();
        except
            .find(|(name, _)| *name == provider)
            .map_or(self.all, |(_, value)| value)
    }

    pub fn allows(&self, provider: &Provider) -> bool {
        self.get(provider) == Access::Allow
    }

    pub fn readable(&self, reader: &Reader) -> bool {
        match reader {
            Reader::Ai(provider) => self.allows(provider),
            Reader::AnyAi => self.all == Access::Allow && self.except.is_empty(),
            Reader::Index => self.all == Access::Allow || !self.except.is_empty(),
            Reader::Human => true,
        }
    }

    /// 名前の出てくる全部のプロバイダと一括の値に、`f` を当てる。
    fn merge(values: &[&Self], f: impl Fn(&dyn Fn(&Self) -> Access) -> Access) -> Self {
        let names: BTreeSet<&Provider> = values.iter().flat_map(|v| &v.except).collect();
        let except = names.into_iter().map(|name| {
            let value = f(&|v: &Self| v.get(name));
            (name.clone(), value)
        });
        Self::new(f(&|v: &Self| v.all), except)
    }

    /// 合わせる。プロバイダごとに、一つでも不可なら不可（ACZ-22）。
    pub fn and(&self, other: &Self) -> Self {
        Self::merge(&[self, other], |of| of(self).max(of(other)))
    }

    /// 厳しくする。元の値が `before` から `after` に変わって、新しく不可になったものだけを不可にする。
    /// 元で変わっていないプロバイダと、緩んだプロバイダの値は動かさない。
    pub fn tighten(&self, before: &Self, after: &Self) -> Self {
        Self::merge(&[self, before, after], |of| {
            if of(before) < of(after) {
                Access::Deny
            } else {
                of(self)
            }
        })
    }

    /// `self` から `after` で、可から不可になったプロバイダ（か一括の値）があるか。
    pub fn tightened_in(&self, after: &Self) -> bool {
        self.and(after) != *self
    }
}

/// プロバイダごとに最も厳しい値（値の合成）。何もなければ、すべて可。
pub fn combine<'a>(values: impl IntoIterator<Item = &'a Visibility>) -> Visibility {
    let open = Visibility::open();
    values.into_iter().fold(open, |sum, v| sum.and(v))
}

/// 元の値の、二つの覚え方。渡したものの一覧、届いて待っている入力の元、依頼に付いたTaskで、同じ計算を使う。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Kept {
    /// 相手から最後に読んだ値。
    source: Option<Visibility>,
    /// ACZが使う値。
    enforced: Option<Visibility>,
}

/// 元を開き直した結果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reread {
    Value(Visibility),
    /// 届かないか、開けなくなった（`unavailable`、`lost`、`not_found`）。
    Unavailable,
}

/// 開き直した後の値と、変わり方。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Updated {
    pub kept: Kept,
    /// 使う値が厳しくなった。これを元にした値を、計算し直す。
    pub tightened: bool,
    /// 元は緩んだが、使う値はまだ厳しい。自動では緩めず、利用者に示す。
    pub loosened: bool,
}

impl Kept {
    /// 保存してあった値から作る。使う値だけがなければ、最後に読んだ値を使う。
    pub fn new(source: Option<Visibility>, enforced: Option<Visibility>) -> Self {
        let enforced = enforced.or_else(|| source.clone());
        Self { source, enforced }
    }

    pub fn source(&self) -> Option<&Visibility> {
        self.source.as_ref()
    }

    pub fn enforced(&self) -> Option<&Visibility> {
        self.enforced.as_ref()
    }

    /// 送ってよいかを決める値。確かめたことがなければ、どこにも送れない。
    pub fn usable(&self) -> Visibility {
        self.enforced.clone().unwrap_or_else(Visibility::closed)
    }

    /// 開き直した値を反映する。相手の側で新しく不可になったプロバイダだけを、使う値に反映する。
    ///
    /// 丸ごと置き換えると、相手が控えから戻って緩んだ値で、守っていた「送れない」が消える。
    pub fn reread(&self, read: Reread) -> Updated {
        let Reread::Value(now) = read else {
            // 最後に確かめた値を使い続ける
            return Updated {
                kept: self.clone(),
                tightened: false,
                loosened: false,
            };
        };
        let enforced = match (&self.enforced, &self.source) {
            (None, _) => now.clone(),
            // 相手の値を知らないまま厳しくしてあった。どちらの制限も残す
            (Some(enforced), None) => enforced.and(&now),
            (Some(enforced), Some(before)) => enforced.tighten(before, &now),
        };
        let was = self.usable();
        let eased = self.source.as_ref().is_some_and(|s| now.tightened_in(s));
        Updated {
            tightened: was.tightened_in(&enforced),
            loosened: eased && now.tightened_in(&enforced),
            kept: Self {
                source: Some(now),
                enforced: Some(enforced),
            },
        }
    }

    /// 利用者が画面で決めた値にする。緩められるのは、これだけ。
    pub fn decided_by_user(&self, value: Visibility) -> Self {
        Self {
            source: self.source.clone(),
            enforced: Some(value),
        }
    }
}
