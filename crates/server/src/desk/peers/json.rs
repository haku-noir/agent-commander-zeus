//! 相手の返事のJSON。同じ項目が二度あるものは、読まない。
//!
//! 多くの部品は、後の値で上書きする。`{"all":"deny","all":"allow"}` のような値が、ACZでだけ「送れる」になるのを防ぐ
//! （製品間の約束4章）。

use std::fmt;

use serde::de::{Deserialize, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};

/// 読めなければ `None`。わけに中身が入り得るので、返さない。
pub(super) fn read(text: &[u8]) -> Option<Value> {
    serde_json::from_slice::<Strict>(text)
        .ok()
        .map(|Strict(value)| value)
}

struct Strict(Value);

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        input.deserialize_any(Any).map(Self)
    }
}

struct Any;

impl<'de> Visitor<'de> for Any {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON")
    }

    fn visit_unit<E: Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_bool<E: Error>(self, value: bool) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_i64<E: Error>(self, value: i64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_u64<E: Error>(self, value: u64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_f64<E: Error>(self, value: f64) -> Result<Value, E> {
        Ok(Number::from_f64(value).map_or(Value::Null, Value::Number))
    }

    fn visit_str<E: Error>(self, value: &str) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut all = vec![];
        while let Some(Strict(one)) = seq.next_element()? {
            all.push(one);
        }
        Ok(all.into())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut all = Map::new();
        while let Some((key, Strict(value))) = map.next_entry::<String, _>()? {
            if all.insert(key, value).is_some() {
                return Err(A::Error::custom("同じ項目が二度ある"));
            }
        }
        Ok(all.into())
    }
}

#[test]
fn a_repeated_name_is_not_read() {
    let fine = r#"{"a":[1,-2,0.5,null,true,"文"],"b":{"a":{}}}"#;
    assert_eq!(read(fine.as_bytes()), serde_json::from_str(fine).ok());
    for wrong in [
        r#"{"ai":{"all":"deny","all":"allow"}}"#,
        r#"{"a":1} {"a":2}"#,
        r#"{"a":"#,
        "",
    ] {
        assert_eq!(read(wrong.as_bytes()), None, "{wrong}");
    }
}
