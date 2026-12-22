use serde::{Deserialize, Serialize};

/// スレッドの、モデルを問わない使用量の累計。
///
/// 各欄は、値が報告された記録だけの合計。どの記録にも値が無ければ `None`。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageTotals {
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cache_read_tokens: Option<i64>,
    pub cache_write_tokens: Option<i64>,
    pub cost_usd: Option<f64>,
}
