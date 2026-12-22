use anyhow::{Context, Result};
use chrono::Duration;
use tokio::sync::watch;

#[derive(Clone)]
pub struct AppConfig {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub run_migration: bool,
    pub migration_path: String,
    pub cors_origin: Option<String>,
    pub auth_token_ttl: Duration,
    /// Cloudflare Access のチームのドメイン(例 https://team.cloudflareaccess.com)。
    /// これと `cf_access_aud` の両方があるときだけ、Access の署名を検証する
    pub cf_access_team_domain: Option<String>,
    /// Cloudflare Access のアプリの Application Audience (AUD) Tag
    pub cf_access_aud: Option<String>,
    /// 手元の開発用: この人として管理画面に入れる。デバッグビルドでだけ読む(リリースビルドでは常に None)
    pub admin_dev_email: Option<String>,
    /// キャッシュ(MiniKvs)に持つエントリ数の上限。超えると最も長く使われていないものから捨てる
    pub kvs_capacity: usize,
    pub log_level: String,
    /// SOTA API(api-db2.sota.org.uk)のアラート一覧
    pub sota_alert_endpoint: String,
    /// アラートの epoch。一覧はこれが変わったときだけ取り直す
    pub sota_alert_epoch_endpoint: String,
    /// SOTA API のスポット一覧
    pub sota_spot_endpoint: String,
    /// スポットの epoch。一覧はこれが変わったときだけ取り直す(アラートの epoch とは別物)
    pub sota_spot_epoch_endpoint: String,
    /// SOTA API(スポットとアラート)を呼ぶか。E2E テストなど、本物の API に触れたくないときに false
    pub sota_api_enabled: bool,
    /// SOTA スポットの取得を行うか
    pub sota_spot_enabled: bool,
    /// SOTA API に送る User-Agent(アプリ名とコールサインを入れる決まり)
    pub sota_user_agent: String,
    /// SOTA API へのリクエストの最短間隔(秒)。決まりで 60 秒に 1 回まで。60 未満は 60 にする
    pub sota_api_interval: u64,
    pub pota_alert_endpoint: String,
    pub pota_spot_endpoint: String,
    pub sota_summitlist_endpoint: String,
    pub sota_summitlist_update_schedule: String,
    pub pota_parklist_endpoint: String,
    pub pota_parklist_update_schedule: String,
    pub geomag_endpoint: String,
    pub geomag_update_schedule: String,
    pub mapcode_endpoint: String,
    pub alert_update_interval: u64,
    pub alert_expire: Duration,
    pub spot_update_interval: u64,
    pub spot_expire: Duration,
    pub aprs_log_expire: Duration,
    pub pota_log_expire: Duration,
    pub aprs_host: String,
    pub aprs_user: String,
    pub aprs_password: String,
    pub aprs_exclude_user: Option<String>,
    pub aprs_arrival_mesg_regex: Option<String>,
    pub openapi_level: OpenApiLevel,
    // アワード設定
    pub award_template_dir: String,
    pub award_config_path: String,
    pub shutdown_tx: watch::Sender<bool>,
    pub shutdown_rx: watch::Receiver<bool>,
}

/// OpenAPI公開レベル
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OpenApiLevel {
    /// 非公開（Swagger UI無効）
    #[default]
    None,
    /// 公開API（admin系を除く）
    Public,
    /// すべてのAPI（admin含む）
    All,
}

/// OpenApiLevelのパースエラー
#[derive(Debug, Clone)]
pub struct OpenApiLevelParseError(String);

impl std::fmt::Display for OpenApiLevelParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for OpenApiLevelParseError {}

impl std::str::FromStr for OpenApiLevel {
    type Err = OpenApiLevelParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "none" | "off" | "false" | "0" => Ok(OpenApiLevel::None),
            "public" | "user" => Ok(OpenApiLevel::Public),
            "all" | "full" | "admin" => Ok(OpenApiLevel::All),
            _ => Err(OpenApiLevelParseError(format!(
                "無効なOPENAPI_LEVEL: {} (none/public/all)",
                s
            ))),
        }
    }
}

/// 環境変数を取得（必須）
fn env_required(key: &str) -> Result<String> {
    std::env::var(key).with_context(|| format!("環境変数 {} が設定されていません", key))
}

/// 環境変数を取得してパース（デフォルト値あり）
fn env_parse_or<T: std::str::FromStr>(key: &str, default: T) -> T
where
    T::Err: std::error::Error + Send + Sync + 'static,
{
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// 空でない環境変数だけを返す
fn env_non_empty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// `ADMIN_DEV_EMAIL` はデバッグビルドでだけ読む(Docker のリリースビルドでは効かない)
#[cfg(debug_assertions)]
fn admin_dev_email() -> Option<String> {
    env_non_empty("ADMIN_DEV_EMAIL").map(|e| e.to_lowercase())
}

#[cfg(not(debug_assertions))]
fn admin_dev_email() -> Option<String> {
    None
}

/// SOTA API(api-db2)の既定のエンドポイント
pub const SOTA_ALERT_ENDPOINT: &str = "https://api-db2.sota.org.uk/api/alerts/24/all/all";
pub const SOTA_ALERT_EPOCH_ENDPOINT: &str = "https://api-db2.sota.org.uk/api/alerts/epoch";
/// `-1` は直近 1 時間分。epoch が変わったときだけ取るので、これで取りこぼさない
pub const SOTA_SPOT_ENDPOINT: &str = "https://api-db2.sota.org.uk/api/spots/-1/all/all";
pub const SOTA_SPOT_EPOCH_ENDPOINT: &str = "https://api-db2.sota.org.uk/api/spots/epoch";
/// SOTA API に名乗る User-Agent。アプリ名・コールサイン・連絡先
pub const SOTA_USER_AGENT: &str = "sotaapp2/0.1.0 (JL1NIE; https://www.sotalive.net)";
/// SOTA API の決まり: リクエストは 60 秒に 1 回まで
pub const SOTA_API_MIN_INTERVAL_SECS: u64 = 60;

/// SOTA のエンドポイントを環境変数から読む。廃止された旧 API(api2.sota.org.uk)を
/// 指したままの設定は使わず、既定(api-db2)にする
fn sota_endpoint_or(key: &str, default: &str) -> String {
    match env_non_empty(key) {
        Some(v) if !v.contains("api2.sota.org.uk") => v,
        _ => default.to_string(),
    }
}

/// 環境変数を取得（デフォルト値あり）
fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

/// 必須環境変数のリスト
const REQUIRED_ENV_VARS: &[&str] = &["DATABASE_URL", "APRSUSER", "APRSPASSWORD"];

impl AppConfig {
    /// 必須環境変数を事前検証
    pub fn validate_required_env() -> Result<()> {
        let missing: Vec<_> = REQUIRED_ENV_VARS
            .iter()
            .filter(|key| std::env::var(key).is_err())
            .collect();

        if !missing.is_empty() {
            anyhow::bail!(
                "必須環境変数が設定されていません: {}",
                missing.into_iter().copied().collect::<Vec<_>>().join(", ")
            );
        }
        Ok(())
    }

    pub fn new() -> Result<Self> {
        Self::validate_required_env()?;

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        Ok(Self {
            // 必須の設定
            host: env_or("HOST", "0.0.0.0"),
            port: env_parse_or("PORT", 8080),
            log_level: env_or("LOG_LEVEL", "info,aprs_message=error"),
            database: env_required("DATABASE_URL")?,
            migration_path: env_or("MIGRATION_PATH", "./migrations"),

            // オプションの設定
            run_migration: env_parse_or("RUN_MIGRATION", false),
            cors_origin: std::env::var("CORS_ORIGIN").ok(),

            // 認証
            auth_token_ttl: Duration::hours(env_parse_or("AUTH_TOKEN_TTL", 24)),
            cf_access_team_domain: env_non_empty("CF_ACCESS_TEAM_DOMAIN"),
            cf_access_aud: env_non_empty("CF_ACCESS_AUD"),
            admin_dev_email: admin_dev_email(),
            kvs_capacity: env_parse_or("KVS_CAPACITY", 256),

            // SOTA エンドポイント(api-db2.sota.org.uk。利用の決まりは docs/sota-api.md)
            sota_alert_endpoint: sota_endpoint_or("SOTA_ALERT_ENDPOINT", SOTA_ALERT_ENDPOINT),
            sota_alert_epoch_endpoint: sota_endpoint_or(
                "SOTA_ALERT_EPOCH_ENDPOINT",
                SOTA_ALERT_EPOCH_ENDPOINT,
            ),
            sota_spot_endpoint: sota_endpoint_or("SOTA_SPOT_ENDPOINT", SOTA_SPOT_ENDPOINT),
            sota_spot_epoch_endpoint: sota_endpoint_or(
                "SOTA_SPOT_EPOCH_ENDPOINT",
                SOTA_SPOT_EPOCH_ENDPOINT,
            ),
            sota_api_enabled: env_parse_or("SOTA_API_ENABLED", true),
            sota_spot_enabled: env_parse_or("SOTA_SPOT_ENABLED", true),
            sota_user_agent: env_non_empty("SOTA_USER_AGENT")
                .unwrap_or_else(|| SOTA_USER_AGENT.to_string()),
            sota_api_interval: env_parse_or("SOTA_API_INTERVAL", SOTA_API_MIN_INTERVAL_SECS)
                .max(SOTA_API_MIN_INTERVAL_SECS),
            sota_summitlist_endpoint: env_or(
                "SOTA_SUMMITLIST_ENDPOINT",
                "https://www.sotadata.org.uk/summitslist.csv",
            ),
            sota_summitlist_update_schedule: env_or("SUMMITLIST_SCHEDULE", "0 0 9 * * *"),

            // POTA エンドポイント
            pota_alert_endpoint: env_or("POTA_ALERT_ENDPOINT", "https://api.pota.app/activation/"),
            pota_spot_endpoint: env_or(
                "POTA_SPOT_ENDPOINT",
                "https://api.pota.app/spot/activator/",
            ),
            pota_parklist_endpoint: env_or(
                "POTA_PARKLIST_ENDPOINT",
                "https://pota.app/all_parks_ext.csv",
            ),
            pota_parklist_update_schedule: env_or("PARKLIST_SCHEDULE", "0 0 10 * * *"),

            // Geomag
            geomag_endpoint: env_or(
                "GEOMAG_ENDPOINT",
                "https://services.swpc.noaa.gov/text/daily-geomagnetic-indices.txt",
            ),
            geomag_update_schedule: env_or("GEOMAG_SCHEDULE", "0 0 */3 * * *"),

            // Mapcode
            mapcode_endpoint: env_or("MAPCODE_ENDPOINT", "https://japanmapcode.com/mapcode"),

            // 更新間隔（秒）
            alert_update_interval: env_parse_or("ALERT_INTERVAL", 600),
            spot_update_interval: env_parse_or("SPOT_INTERVAL", 120),

            // 有効期限
            alert_expire: Duration::hours(env_parse_or("ALERT_EXPIRE", 24)),
            spot_expire: Duration::hours(env_parse_or("SPOT_EXPIRE", 48)),
            aprs_log_expire: Duration::days(env_parse_or("APRS_LOG_EXPIRE", 10)),
            pota_log_expire: Duration::days(env_parse_or("POTA_LOG_EXPIRE", 180)),

            // APRS
            aprs_host: env_or("APRSHOST", "rotate.aprs2.net:14580"),
            aprs_user: env_required("APRSUSER")?,
            aprs_password: env_required("APRSPASSWORD")?,
            aprs_exclude_user: std::env::var("APRS_EXCLUDE_USER").ok(),
            aprs_arrival_mesg_regex: std::env::var("APRS_ARRIVAL_MESG_REGEX").ok(),

            // その他
            openapi_level: env_parse_or("OPENAPI_LEVEL", OpenApiLevel::None),

            // アワード設定
            award_template_dir: env_or("AWARD_TEMPLATE_DIR", "./data/award_templates"),
            award_config_path: env_or("AWARD_CONFIG_PATH", "./data/award_config.json"),

            shutdown_rx,
            shutdown_tx,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    #[test]
    fn test_sota_endpoint_ignores_legacy_api2() {
        std::env::set_var(
            "SOTA_ENDPOINT_LEGACY_FOR_TEST",
            "https://api2.sota.org.uk/api/spots/20?",
        );
        assert_eq!(
            sota_endpoint_or("SOTA_ENDPOINT_LEGACY_FOR_TEST", SOTA_SPOT_ENDPOINT),
            SOTA_SPOT_ENDPOINT
        );
        std::env::set_var(
            "SOTA_ENDPOINT_CUSTOM_FOR_TEST",
            "https://api-db2.sota.org.uk/api/spots/-2/all/all",
        );
        assert_eq!(
            sota_endpoint_or("SOTA_ENDPOINT_CUSTOM_FOR_TEST", SOTA_SPOT_ENDPOINT),
            "https://api-db2.sota.org.uk/api/spots/-2/all/all"
        );
        assert_eq!(
            sota_endpoint_or("SOTA_ENDPOINT_UNSET_FOR_TEST", SOTA_ALERT_ENDPOINT),
            SOTA_ALERT_ENDPOINT
        );
    }

    #[test]
    fn test_sota_defaults_follow_api_guidelines() {
        assert!(SOTA_SPOT_ENDPOINT.starts_with("https://api-db2.sota.org.uk/"));
        assert!(SOTA_ALERT_ENDPOINT.starts_with("https://api-db2.sota.org.uk/"));
        assert!(SOTA_USER_AGENT.contains("JL1NIE"));
        const { assert!(SOTA_API_MIN_INTERVAL_SECS >= 60) };
    }

    #[test]
    fn test_openapi_level_from_str_none() {
        assert_eq!(OpenApiLevel::from_str("none").unwrap(), OpenApiLevel::None);
        assert_eq!(OpenApiLevel::from_str("off").unwrap(), OpenApiLevel::None);
        assert_eq!(OpenApiLevel::from_str("false").unwrap(), OpenApiLevel::None);
        assert_eq!(OpenApiLevel::from_str("0").unwrap(), OpenApiLevel::None);
        assert_eq!(OpenApiLevel::from_str("NONE").unwrap(), OpenApiLevel::None);
    }

    #[test]
    fn test_openapi_level_from_str_public() {
        assert_eq!(
            OpenApiLevel::from_str("public").unwrap(),
            OpenApiLevel::Public
        );
        assert_eq!(
            OpenApiLevel::from_str("user").unwrap(),
            OpenApiLevel::Public
        );
        assert_eq!(
            OpenApiLevel::from_str("PUBLIC").unwrap(),
            OpenApiLevel::Public
        );
    }

    #[test]
    fn test_openapi_level_from_str_all() {
        assert_eq!(OpenApiLevel::from_str("all").unwrap(), OpenApiLevel::All);
        assert_eq!(OpenApiLevel::from_str("full").unwrap(), OpenApiLevel::All);
        assert_eq!(OpenApiLevel::from_str("admin").unwrap(), OpenApiLevel::All);
        assert_eq!(OpenApiLevel::from_str("ALL").unwrap(), OpenApiLevel::All);
    }

    #[test]
    fn test_openapi_level_from_str_invalid() {
        let result = OpenApiLevel::from_str("invalid");
        assert!(result.is_err());
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("無効なOPENAPI_LEVEL"));
    }

    #[test]
    fn test_openapi_level_default() {
        assert_eq!(OpenApiLevel::default(), OpenApiLevel::None);
    }
}
