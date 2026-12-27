//! 偽の `wmh` と `kbp` をつないだサーバー。「あなたの番」と、判断を送る口の試験の土台。

use acz_fake_provider::binary;
use acz_fake_provider::harness::Script;
use acz_fake_provider::peer::{calls, script};
use serde_json::{Value, json};

use super::live::*;
use super::wmh::USER;

const AUTOMATION: &str = "wmh:actor/00000000000000000000000009";

pub fn data(data: Value) -> Value {
    json!({ "data": data })
}

pub fn refuse(code: &str) -> Value {
    json!({ "error": [code, "架空のわけ"] })
}

/// 両方をつないであり、利用者の担当を結んである
pub fn house(wmh: &Value, kbp: &Value) -> House {
    house_with(&Script::new(), wmh, kbp)
}

pub fn house_with(turns: &Script, wmh: &Value, kbp: &Value) -> House {
    let house = House::new(Kind::Claude, turns);
    let rest = std::fs::read_to_string(house.at("conf/rest.toml")).unwrap();
    let programs = ["wmh", "kbp"].map(|name| {
        let program = binary(&format!("fake-{name}"));
        format!("{name} = '{program}'\n")
    });
    let rest = rest.replace(
        "[programs]\n",
        &format!("[programs]\n{}", programs.concat()),
    );
    std::fs::write(house.at("conf/rest.toml"), rest).unwrap();
    house.sql(&format!(
        r#"INSERT INTO settings VALUES ('user_actor', '"{USER}"', 'x'), ('automation_actor', '"{AUTOMATION}"', 'x'),
            ('linked_products', '["kbp","wmh"]', 'x')"#
    ));
    set(&house, wmh, kbp);
    house
}

pub fn set(house: &House, wmh: &Value, kbp: &Value) {
    script(&house.at("conf"), "wmh", wmh);
    script(&house.at("conf"), "kbp", kbp);
}

/// その操作で呼ばれた引数と、渡された中身
pub fn sent(house: &House, name: &str, operation: &str) -> Vec<(Vec<String>, Value)> {
    let all = calls(&house.at("conf"), name).into_iter();
    let all = all.filter(|call| call["operation"] == operation);
    let words = |call: &Value| serde_json::from_value(call["argv"].clone()).unwrap();
    all.map(|call| (words(&call), call["input"].clone()))
        .collect()
}

pub fn bearer(house: &House) -> String {
    format!("Bearer {}", house.key)
}
