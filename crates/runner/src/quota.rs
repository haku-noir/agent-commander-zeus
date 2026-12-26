//! 利用枠について、最後に知らされたこと。会話をまたいで覚える。

use std::collections::BTreeMap;

use acz_provider_traits::{ProviderQuotaSnapshot, QuotaStatus, QuotaWindow};
use acz_rules::{QuotaSeen, Time};
use serde_json::{Value, json};

/// 枠の名前ごと。プロバイダの分をまとめて渡されても、いつの値かは枠ごとに違う。
pub(crate) type Windows = BTreeMap<String, QuotaSeen>;

/// 画面に出す、枠の値。
#[derive(Debug, Clone, PartialEq)]
pub struct Told {
    pub window: QuotaWindow,
    /// 知らされた時刻（1970年からのミリ秒）。値を一度も知らされていなければ `None`
    pub seen_at_ms: Option<i64>,
}

#[derive(Clone, Default)]
pub(crate) struct Quotas {
    seen: BTreeMap<String, Windows>,
    told: BTreeMap<String, BTreeMap<String, Told>>,
}

impl Quotas {
    /// `fresh` は、今の知らせに値のあった枠。ほかは前に知らされたままなので、時刻を進めない。
    pub fn learn(&mut self, provider: &str, snapshot: &ProviderQuotaSnapshot, fresh: &[String]) {
        let known = self.seen.entry(provider.to_string()).or_default();
        let told = self.told.entry(provider.to_string()).or_default();
        for window in snapshot.windows.iter().filter(|w| fresh.contains(&w.label)) {
            let seen = QuotaSeen {
                spent: match window.status {
                    QuotaStatus::Exhausted => Some(true),
                    QuotaStatus::Ok | QuotaStatus::Warning => Some(false),
                    QuotaStatus::Unknown => None,
                },
                resets_at: window.resets_at_ms.map(Time),
                seen_at: Time(snapshot.observed_at_ms),
            };
            known.insert(window.label.clone(), seen);
            let value = Told {
                window: window.clone(),
                seen_at_ms: Some(snapshot.observed_at_ms),
            };
            told.insert(window.label.clone(), value);
        }
        // 値を一度も知らされていない枠。ないことにすると、空いていると取り違える
        for window in &snapshot.windows {
            let unknown = QuotaSeen {
                spent: None,
                resets_at: None,
                seen_at: Time(0),
            };
            known.entry(window.label.clone()).or_insert(unknown);
            told.entry(window.label.clone()).or_insert_with(|| Told {
                window: QuotaWindow::unknown(&window.label, window.window_mins),
                seen_at_ms: None,
            });
        }
    }

    pub fn of(&self, provider: &str) -> Windows {
        self.seen.get(provider).cloned().unwrap_or_default()
    }

    /// プロバイダごとの、覚えている値。
    pub fn told(&self) -> BTreeMap<String, Vec<Told>> {
        let each = self
            .told
            .iter()
            .map(|(provider, windows)| (provider.clone(), windows.values().cloned().collect()));
        each.collect()
    }
}

/// 上限で終わったときに、会話に残す形。起動し直した後も、続けてよいかを決められるように。
pub(crate) fn write(windows: &Windows, until: Option<Time>) -> Value {
    let windows = windows.iter().map(|(label, w)| {
        json!({ "label": label, "spent": w.spent, "resets_at": w.resets_at.map(|at| at.0),
                "seen_at": w.seen_at.0 })
    });
    json!({ "until": until.map(|at| at.0), "windows": windows.collect::<Vec<_>>() })
}

/// 残した形と、今覚えていることを合わせる。枠ごとに、新しい方を採る。
pub(crate) fn merged(kept: Option<&Value>, mut now: Windows) -> Vec<QuotaSeen> {
    let kept = kept.and_then(|kept| kept["windows"].as_array());
    for one in kept.into_iter().flatten() {
        let seen = QuotaSeen {
            spent: one["spent"].as_bool(),
            resets_at: one["resets_at"].as_i64().map(Time),
            seen_at: Time(one["seen_at"].as_i64().unwrap_or(0)),
        };
        let label = one["label"].as_str().unwrap_or_default().to_string();
        let newer = |known: &QuotaSeen| known.seen_at >= seen.seen_at;
        if !now.get(&label).is_some_and(newer) {
            now.insert(label, seen);
        }
    }
    now.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(at: i64, windows: &[(&str, Option<f64>)]) -> ProviderQuotaSnapshot {
        let windows = windows.iter().map(|(label, used)| QuotaWindow {
            used_percent: *used,
            status: QuotaStatus::of_percent(*used),
            resets_at_ms: Some(900),
            ..QuotaWindow::unknown(label, None)
        });
        ProviderQuotaSnapshot {
            provider: "p".into(),
            windows: windows.collect(),
            observed_at_ms: at,
            source: "x".into(),
        }
    }

    /// 重ねた知らせの中の、古い枠の値を、新しい値と取り違えない
    #[test]
    fn each_window_keeps_the_time_it_was_really_told() {
        let mut quotas = Quotas::default();
        let first = snapshot(
            1,
            &[("5h", Some(10.0)), ("weekly", Some(20.0)), ("other", None)],
        );
        quotas.learn("p", &first, &["5h".into(), "weekly".into()]);
        let second = snapshot(
            5,
            &[("5h", Some(100.0)), ("weekly", Some(20.0)), ("other", None)],
        );
        quotas.learn("p", &second, &["5h".into()]);
        let known = quotas.of("p");
        let seen = |label: &str| (known[label].spent, known[label].seen_at.0);
        assert_eq!(seen("5h"), (Some(true), 5));
        assert_eq!(seen("weekly"), (Some(false), 1));
        assert_eq!(seen("other"), (None, 0));
        assert!(quotas.of("q").is_empty());

        // 画面に出す値も、知らされた時刻のまま。知らされていない値は、0にしない
        let told = &quotas.told()["p"];
        let told = |label: &str| {
            let one = told.iter().find(|one| one.window.label == label).unwrap();
            (one.window.used_percent, one.seen_at_ms)
        };
        assert_eq!(told("5h"), (Some(100.0), Some(5)));
        assert_eq!(told("weekly"), (Some(20.0), Some(1)));
        assert_eq!(told("other"), (None, None));

        // 会話に残し、起動し直した後に読む
        let kept = write(&known, None);
        let again = merged(Some(&kept), Windows::new());
        assert_eq!(again, known.values().copied().collect::<Vec<_>>());
        // 後から知らされていれば、そちらを採る
        let mut later = Quotas::default();
        later.learn(
            "p",
            &snapshot(9, &[("weekly", Some(100.0))]),
            &["weekly".into()],
        );
        let all = merged(Some(&kept), later.of("p"));
        let weekly = all.iter().find(|w| w.seen_at == Time(9)).unwrap();
        assert_eq!((weekly.spent, all.len()), (Some(true), 3));
    }
}
