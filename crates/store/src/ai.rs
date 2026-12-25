//! AIに送ってよいかの値の、書く形と読む口（製品間の約束4章）。
//!
//! DB、WMHとKBPの返事、会話の値のファイルのどれでも、値は必ずここを通して書き、読む。
//! 読み方が二つあると、同じ文字列が、片方では「送れない」、もう片方では「送れる」になる。
//! 例えば `{"all":"deny","all":"allow"}` は、SQLiteでは初めの値、多くのJSONの部品では後の値になる。
//! 値の合わせ方と、どう使うかは、`acz-rules` が決める。

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use rusqlite::types::{Assign, FromSql, FromSqlError, FromSqlResult, ToSql, ValueRef};
use serde::de::{Error, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    Allow,
    Deny,
}

/// 一括の値と、プロバイダごとの値。読めたものは、形が正しい
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AiValue {
    all: Access,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    except: BTreeMap<String, Access>,
}

/// 形の違う値。読めなければ、確かめたことのない値として扱い、どこにも送らない
#[derive(Debug, thiserror::Error)]
#[error("AIに送ってよいかの値の形が違う: {0}")]
pub struct AiValueError(#[from] serde_json::Error);

impl AiValue {
    pub fn new(
        all: Access,
        except: impl IntoIterator<Item = (String, Access)>,
    ) -> Result<Self, AiValueError> {
        let mut found = BTreeMap::new();
        for (name, access) in except {
            add::<serde_json::Error>(&mut found, name, access)?;
        }
        Ok(Self { all, except: found })
    }

    pub fn all(&self) -> Access {
        self.all
    }

    /// このプロバイダに送ってよい
    pub fn allows(&self, provider: &str) -> bool {
        self.of(provider) == Access::Allow
    }

    /// どのプロバイダにも、これから増えるものにも送ってよい
    pub fn is_open(&self) -> bool {
        *self == Self::open()
    }

    /// どのプロバイダにも送れる
    pub(crate) fn open() -> Self {
        Self {
            all: Access::Allow,
            except: BTreeMap::new(),
        }
    }

    /// どのプロバイダにも送れない
    pub(crate) fn closed() -> Self {
        Self {
            all: Access::Deny,
            except: BTreeMap::new(),
        }
    }

    /// どちらかで送れないプロバイダには、送れない
    pub(crate) fn strictest(&self, other: &Self) -> Self {
        let named = self.except.keys().chain(other.except.keys());
        let either = |a, b| {
            if a == Access::Deny || b == Access::Deny {
                Access::Deny
            } else {
                Access::Allow
            }
        };
        let all = either(self.all, other.all);
        let except = named
            .map(|name| (name.clone(), either(self.of(name), other.of(name))))
            .filter(|(_, access)| *access != all);
        Self {
            all,
            except: except.collect(),
        }
    }

    /// このプロバイダに効く値
    pub(crate) fn of(&self, provider: &str) -> Access {
        self.except.get(provider).copied().unwrap_or(self.all)
    }

    /// プロバイダごとに書かれた値。書かれていないプロバイダには、一括の値が効く
    pub fn except(&self) -> impl Iterator<Item = (&str, Access)> {
        self.except
            .iter()
            .map(|(name, access)| (name.as_str(), *access))
    }
}

impl FromStr for AiValue {
    type Err = AiValueError;

    fn from_str(text: &str) -> Result<Self, AiValueError> {
        // 一度 `Value` にすると、重なった鍵が消えて分からなくなるので、文字列から直接読む
        Ok(serde_json::from_str(text)?)
    }
}

impl fmt::Display for AiValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&serde_json::to_string(self).map_err(|_| fmt::Error)?)
    }
}

impl ToSql for AiValue {
    fn to_sql(&self, to: Assign) -> rusqlite::Result<()> {
        self.to_string().to_sql(to)
    }
}

impl FromSql for AiValue {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let read = value.as_str()?.parse();
        read.map_err(|error: AiValueError| FromSqlError::Other(Box::new(error)))
    }
}

// 自動で作る読み方（derive）は、`["allow",{}]` や `{"all":{"allow":null}}` も同じ値として読むので、
// 使わない

impl<'de> Deserialize<'de> for Access {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        match String::deserialize(input)?.as_str() {
            "allow" => Ok(Self::Allow),
            "deny" => Ok(Self::Deny),
            _ => Err(D::Error::custom("値は、allow か deny で書く")),
        }
    }
}

impl<'de> Deserialize<'de> for AiValue {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Form;

        impl<'de> Visitor<'de> for Form {
            type Value = AiValue;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("all と except の組")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<AiValue, A::Error> {
                let (mut all, mut except) = (None, None);
                while let Some(key) = map.next_key::<String>()? {
                    let again = match key.as_str() {
                        "all" => all.replace(map.next_value()?).is_some(),
                        "except" => except.replace(map.next_value::<Except>()?).is_some(),
                        _ => return Err(A::Error::custom("知らない項目がある")),
                    };
                    if again {
                        return Err(A::Error::custom("同じ項目が二度ある"));
                    }
                }
                Ok(AiValue {
                    all: all.ok_or_else(|| A::Error::missing_field("all"))?,
                    except: except.map(|Except(found)| found).unwrap_or_default(),
                })
            }
        }

        input.deserialize_map(Form)
    }
}

struct Except(BTreeMap<String, Access>);

impl<'de> Deserialize<'de> for Except {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Providers;

        impl<'de> Visitor<'de> for Providers {
            type Value = Except;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("プロバイダの名前と値の組")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Except, A::Error> {
                let mut found = BTreeMap::new();
                while let Some((name, access)) = map.next_entry()? {
                    add::<A::Error>(&mut found, name, access)?;
                }
                Ok(Except(found))
            }
        }

        input.deserialize_map(Providers)
    }
}

/// 名前は、接続の名前（`claude` など）と同じ書き方だけ。`CODEX` を別のプロバイダとして受け入れると、
/// `codex` に送れないという指定が、効かないまま残る
fn add<E: Error>(
    found: &mut BTreeMap<String, Access>,
    name: String,
    access: Access,
) -> Result<(), E> {
    let plain =
        |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_".contains(&byte);
    if name.is_empty() || name.len() > 32 || !name.bytes().all(plain) {
        return Err(E::custom(
            "プロバイダの名前は、英小文字、数字、-、_ の32文字までで書く",
        ));
    }
    if found.insert(name, access).is_some() {
        return Err(E::custom("同じプロバイダが二度ある"));
    }
    Ok(())
}
