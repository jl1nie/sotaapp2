//! 変換のオプションと、変換の結果

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// 自局の参照を読む場所
///
/// 画面の「運用先」の指定(`myQTH`)。API では `rmks1` / `rmks2` / `form`。未知の値は `form` として扱う(旧版と同じ)。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MyQth {
    /// 備考1の列
    Rmks1,
    /// 備考2の列
    Rmks2,
    /// 画面で入力した参照(`Summit` / `Park`)
    #[default]
    #[serde(other)]
    Form,
}

/// 相手局の参照を読む場所
///
/// 画面の「相手局」の指定(`QTH`)。API では `none` / `rmks1` / `rmks2` / `qth`。未知の値は `none` として扱う(旧版と同じ)。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HisQth {
    /// 備考1の列
    Rmks1,
    /// 備考2の列
    Rmks2,
    /// QTH の列
    Qth,
    /// 指定しない
    #[default]
    #[serde(other)]
    None,
}

/// 公園(POTA)の ADIF の書き方
///
/// pota.app は 2026-11-12 から、ADIF の `MY_POTA_REF`・`POTA_REF`(公園のコンマ区切りの並び。ADIF 3.1.4)を
/// 読む。複数の公園を1ファイルで上げたときの扱いは公式の説明がまだないので、従来の書き方を既定に残す。
/// API では `combined` / `per_park`。未知の値は `per_park` として扱う(`#[serde(other)]` は最後の値に付ける)。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PotaFormat {
    /// 新形式: 自局の公園の組み合わせ(1回の運用)ごとに1ファイル。1交信1記録で、自局の公園を `MY_POTA_REF`、
    /// 相手の公園を `POTA_REF` にコンマ区切りで並べる
    Combined,
    /// 従来: 自局の公園ごとに別ファイル(`MY_SIG_INFO`)。相手の公園が複数なら、公園ごとの別の記録(`SIG_INFO`)
    #[default]
    #[serde(other)]
    PerPark,
}

/// Conversion options
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConversionOptions {
    /// 自局の参照を読む場所
    pub my_qth: MyQth,
    /// 相手局の参照を読む場所
    pub his_qth: HisQth,
    /// 自局の山の参照(`my_qth` が `Form` のとき。SOTA アクティベーター)
    pub summit: String,
    /// 自局の公園の参照(`my_qth` が `Form` のとき。ADIF)。`JAFF-0005 JP-0014` のように複数を書ける
    pub park: Vec<String>,
    /// SOTA activator callsign
    pub sota_activator: String,
    /// POTA activator callsign
    pub pota_activator: String,
    /// POTA operator callsign
    pub pota_operator: String,
    /// 公園(POTA)の所在地。ADIF の MY_STATE になる(例: `JP-0117` → `TK`)。引けなかった公園は入っていない
    #[serde(default)]
    pub park_states: std::collections::HashMap<String, String>,
    /// 公園(POTA)の ADIF の書き方
    #[serde(default)]
    pub pota_format: PotaFormat,
}

/// Conversion result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversionResult {
    pub status: String,
    pub error_log: Vec<String>,
    pub log_text: Vec<Vec<String>>,
    pub file_list: Vec<String>,
    /// 出力ファイル(ZIP にする)。確認の JSON には入れない(画面は使わない。大きなログでは、応答とメモリの大半になる)
    #[serde(skip)]
    pub files: HashMap<String, String>,
}

impl Default for ConversionResult {
    fn default() -> Self {
        Self {
            status: "OK".to_string(),
            error_log: Vec::new(),
            log_text: Vec::new(),
            file_list: Vec::new(),
            files: HashMap::new(),
        }
    }
}
