//! SOTA API(api-db2.sota.org.uk)からスポットとアラートを取る。
//!
//! SOTA API の利用の決まり(2026-12 に @api-consumers 参加時に受け取ったもの):
//! - User-Agent にアプリ名とコールサインを入れる
//! - リクエストは 60 秒に 1 回まで
//! - スポットは epoch を覚えておき、epoch のエンドポイントと比べて変わったときだけ取る
//! - アラートも同じ。ただしスポットの epoch とアラートの epoch は別物なので別々に覚える
//! - SSO の認証は使わない(読み取りのみ)
//!
//! これを守るため、SOTA API へのリクエストはすべてこのポーラーが 1 本の流れで行い、
//! 1 回の間隔(`SOTA_API_INTERVAL`、60 秒以上)ごとに多くても 1 リクエストしか送らない。
use shaku::HasComponent;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use tokio::time::{Duration, Instant};

use common::config::AppConfig;
use common::error::AppResult;
use common::http;
use domain::model::activation::Alert;
use registry::AppRegistry;
use service::services::AdminPeriodicService;

use super::spot_parse::{first_epoch, parse_items, sota_spots_from_body};
use crate::model::alerts::SotaAlert;

/// 1 回のリクエストにかける時間の上限
const REQUEST_TIMEOUT: Duration = Duration::from_secs(50);

/// ポーラーとアラート更新ジョブが共有するもの
#[derive(Default)]
pub struct SotaFeed {
    /// 最後に取れた SOTA アラート。epoch が変わらない間はこれを使い続ける
    alerts: Mutex<Option<Vec<Alert>>>,
    /// 新しい SOTA アラートが取れたことをアラート更新ジョブに知らせる
    pub alerts_updated: Notify,
}

impl SotaFeed {
    pub fn alerts(&self) -> Vec<Alert> {
        self.alerts
            .lock()
            .map(|g| g.clone().unwrap_or_default())
            .unwrap_or_default()
    }

    fn set_alerts(&self, alerts: Vec<Alert>) {
        if let Ok(mut g) = self.alerts.lock() {
            *g = Some(alerts);
        }
        self.alerts_updated.notify_one();
    }
}

/// 次の 1 回で何をするか
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SotaAction {
    FetchSpots,
    FetchAlerts,
    CheckAlertEpoch,
    CheckSpotEpoch,
    Idle,
}

/// epoch と「取り直しが要るか」を覚えておく。ネットワークに触らない純粋な状態
#[derive(Debug)]
pub struct SotaPollState {
    spot_epoch: Option<String>,
    alert_epoch: Option<String>,
    pending_spot_epoch: Option<String>,
    pending_alert_epoch: Option<String>,
    spots_stale: bool,
    alerts_stale: bool,
    last_alert_check: Option<Instant>,
}

impl Default for SotaPollState {
    fn default() -> Self {
        // 起動直後はまだ何も持っていないので、両方とも取りに行く
        Self {
            spot_epoch: None,
            alert_epoch: None,
            pending_spot_epoch: None,
            pending_alert_epoch: None,
            spots_stale: true,
            alerts_stale: true,
            last_alert_check: None,
        }
    }
}

impl SotaPollState {
    /// 取り直しが要るものを先に、次にアラートの epoch(間隔ごと)、残りはスポットの epoch を見る
    pub fn next_action(
        &self,
        now: Instant,
        spots_enabled: bool,
        alert_check_interval: Duration,
    ) -> SotaAction {
        if spots_enabled && self.spots_stale {
            return SotaAction::FetchSpots;
        }
        if self.alerts_stale {
            return SotaAction::FetchAlerts;
        }
        let alert_check_due = self
            .last_alert_check
            .map(|t| now.duration_since(t) >= alert_check_interval)
            .unwrap_or(true);
        if alert_check_due {
            return SotaAction::CheckAlertEpoch;
        }
        if spots_enabled {
            return SotaAction::CheckSpotEpoch;
        }
        SotaAction::Idle
    }

    pub fn spot_epoch_checked(&mut self, epoch: String) {
        if self.spot_epoch.as_deref() != Some(epoch.as_str()) {
            self.spots_stale = true;
            self.pending_spot_epoch = Some(epoch);
        }
    }

    pub fn alert_epoch_checked(&mut self, now: Instant, epoch: String) {
        self.last_alert_check = Some(now);
        if self.alert_epoch.as_deref() != Some(epoch.as_str()) {
            self.alerts_stale = true;
            self.pending_alert_epoch = Some(epoch);
        }
    }

    /// 一覧が取れた。一覧に入っている epoch を優先し、無ければ確かめたときの epoch を覚える
    pub fn spots_fetched(&mut self, epoch_in_body: Option<String>) {
        self.spot_epoch = epoch_in_body.or(self.pending_spot_epoch.take());
        self.pending_spot_epoch = None;
        self.spots_stale = false;
    }

    pub fn alerts_fetched(&mut self, now: Instant, epoch_in_body: Option<String>) {
        self.alert_epoch = epoch_in_body.or(self.pending_alert_epoch.take());
        self.pending_alert_epoch = None;
        self.alerts_stale = false;
        self.last_alert_check = Some(now);
    }
}

async fn get_body(config: &AppConfig, url: &str) -> Result<Vec<u8>, String> {
    let resp = http::client()
        .get(url)
        .header(http::header::USER_AGENT, &config.sota_user_agent)
        .header(http::header::ACCEPT, "application/json")
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("HTTP {status}"));
    }
    resp.bytes()
        .await
        .map(|b| b.to_vec())
        .map_err(|e| format!("read failed: {e}"))
}

/// epoch のエンドポイントは本文に epoch の文字列だけを返す(引用符付きでも受ける)
pub fn parse_epoch(body: &[u8]) -> Option<String> {
    let s = String::from_utf8_lossy(body);
    let s = s.trim().trim_matches('"').trim();
    (!s.is_empty() && s.len() <= 256).then(|| s.to_string())
}

pub fn sota_alerts_from_body(body: &[u8]) -> Vec<Alert> {
    parse_items::<SotaAlert>(body, "SOTA alert")
        .into_iter()
        .filter_map(|sa| match AppResult::<Alert>::from(sa) {
            Ok(a) => Some(a),
            Err(e) => {
                tracing::warn!("Failed to convert SOTA alert: {:?}", e);
                None
            }
        })
        .collect()
}

async fn step(
    action: SotaAction,
    state: &mut SotaPollState,
    config: &AppConfig,
    registry: &Arc<AppRegistry>,
    feed: &SotaFeed,
) {
    match action {
        SotaAction::Idle => {}
        SotaAction::CheckSpotEpoch => {
            match get_body(config, &config.sota_spot_epoch_endpoint).await {
                Ok(body) => match parse_epoch(&body) {
                    Some(e) => state.spot_epoch_checked(e),
                    None => tracing::warn!("SOTA spot epoch was empty"),
                },
                Err(e) => tracing::error!("Failed to fetch SOTA spot epoch: {e}"),
            }
        }
        SotaAction::CheckAlertEpoch => {
            match get_body(config, &config.sota_alert_epoch_endpoint).await {
                Ok(body) => match parse_epoch(&body) {
                    Some(e) => state.alert_epoch_checked(Instant::now(), e),
                    None => tracing::warn!("SOTA alert epoch was empty"),
                },
                Err(e) => tracing::error!("Failed to fetch SOTA alert epoch: {e}"),
            }
        }
        SotaAction::FetchSpots => match get_body(config, &config.sota_spot_endpoint).await {
            Ok(body) => {
                let spots = sota_spots_from_body(&body);
                tracing::info!("Fetched SOTA spots: {}", spots.len());
                let service: &dyn AdminPeriodicService = registry.resolve_ref();
                match service.update_spots(spots).await {
                    Ok(()) => state.spots_fetched(first_epoch(&body)),
                    Err(e) => tracing::error!("Failed to store SOTA spots: {:?}", e),
                }
            }
            Err(e) => tracing::error!("Failed to fetch SOTA spots: {e}"),
        },
        SotaAction::FetchAlerts => match get_body(config, &config.sota_alert_endpoint).await {
            Ok(body) => {
                let alerts = sota_alerts_from_body(&body);
                tracing::info!("Fetched SOTA alerts: {}", alerts.len());
                feed.set_alerts(alerts);
                state.alerts_fetched(Instant::now(), first_epoch(&body));
            }
            Err(e) => tracing::error!("Failed to fetch SOTA alerts: {e}"),
        },
    }
}

/// SOTA API のポーラー。シャットダウンまで回り続ける
pub async fn run(config: AppConfig, registry: Arc<AppRegistry>, feed: Arc<SotaFeed>) {
    if !config.sota_api_enabled {
        tracing::info!("SOTA API poller is disabled (SOTA_API_ENABLED=false)");
        return;
    }
    let interval = Duration::from_secs(config.sota_api_interval);
    let alert_check_interval = Duration::from_secs(config.alert_update_interval);
    let mut shutdown = config.shutdown_rx.clone();
    let mut state = SotaPollState::default();

    tracing::info!(
        "SOTA API poller: one request per {:?} at most, User-Agent \"{}\", spots {}",
        interval,
        config.sota_user_agent,
        if config.sota_spot_enabled {
            "enabled"
        } else {
            "disabled"
        }
    );

    loop {
        let started = Instant::now();
        let action = state.next_action(started, config.sota_spot_enabled, alert_check_interval);
        tracing::debug!("SOTA API poller: {:?}", action);
        step(action, &mut state, &config, &registry, &feed).await;

        // 前のリクエストの開始から interval たつまで待つ(=リクエストは interval に 1 回まで)
        tokio::select! {
            _ = tokio::time::sleep_until(started + interval) => {}
            _ = shutdown.changed() => {}
        }
        if *shutdown.borrow() {
            tracing::info!("Shutdown SOTA API poller");
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_secs(60);
    const ALERT_EVERY: Duration = Duration::from_secs(600);

    #[test]
    fn fetches_both_lists_first_then_checks_epochs() {
        let t0 = Instant::now();
        let mut s = SotaPollState::default();
        assert_eq!(s.next_action(t0, true, ALERT_EVERY), SotaAction::FetchSpots);
        s.spots_fetched(Some("s1".into()));
        assert_eq!(
            s.next_action(t0, true, ALERT_EVERY),
            SotaAction::FetchAlerts
        );
        s.alerts_fetched(t0, Some("a1".into()));
        // アラートは確かめたばかりなので、スポットの epoch を見る
        assert_eq!(
            s.next_action(t0 + MIN, true, ALERT_EVERY),
            SotaAction::CheckSpotEpoch
        );
    }

    #[test]
    fn spots_are_refetched_only_when_the_epoch_changes() {
        let t0 = Instant::now();
        let mut s = SotaPollState::default();
        s.spots_fetched(Some("s1".into()));
        s.alerts_fetched(t0, Some("a1".into()));

        s.spot_epoch_checked("s1".into());
        assert_eq!(
            s.next_action(t0 + MIN, true, ALERT_EVERY),
            SotaAction::CheckSpotEpoch
        );

        s.spot_epoch_checked("s2".into());
        assert_eq!(
            s.next_action(t0 + MIN, true, ALERT_EVERY),
            SotaAction::FetchSpots
        );
        s.spots_fetched(None);
        // 一覧に epoch が無いときは、確かめた epoch を覚える
        s.spot_epoch_checked("s2".into());
        assert_eq!(
            s.next_action(t0 + MIN, true, ALERT_EVERY),
            SotaAction::CheckSpotEpoch
        );
    }

    #[test]
    fn alert_and_spot_epochs_are_kept_separately() {
        let t0 = Instant::now();
        let mut s = SotaPollState::default();
        s.spots_fetched(Some("same".into()));
        s.alerts_fetched(t0, Some("a1".into()));

        // スポットの epoch と同じ値がアラート側に来ても、アラートの epoch とは比べない
        let t1 = t0 + ALERT_EVERY;
        assert_eq!(
            s.next_action(t1, true, ALERT_EVERY),
            SotaAction::CheckAlertEpoch
        );
        s.alert_epoch_checked(t1, "same".into());
        assert_eq!(
            s.next_action(t1, true, ALERT_EVERY),
            SotaAction::FetchAlerts
        );
        s.alerts_fetched(t1, None);
        s.spot_epoch_checked("same".into());
        assert_eq!(
            s.next_action(t1 + MIN, true, ALERT_EVERY),
            SotaAction::CheckSpotEpoch
        );
    }

    #[test]
    fn alert_epoch_is_checked_once_per_interval() {
        let t0 = Instant::now();
        let mut s = SotaPollState::default();
        s.spots_fetched(Some("s1".into()));
        s.alerts_fetched(t0, Some("a1".into()));
        assert_eq!(
            s.next_action(t0 + ALERT_EVERY - MIN, true, ALERT_EVERY),
            SotaAction::CheckSpotEpoch
        );
        assert_eq!(
            s.next_action(t0 + ALERT_EVERY, true, ALERT_EVERY),
            SotaAction::CheckAlertEpoch
        );
        s.alert_epoch_checked(t0 + ALERT_EVERY, "a1".into());
        assert_eq!(
            s.next_action(t0 + ALERT_EVERY + MIN, true, ALERT_EVERY),
            SotaAction::CheckSpotEpoch
        );
    }

    #[test]
    fn a_failed_fetch_is_retried_on_the_next_turn() {
        let t0 = Instant::now();
        let s = SotaPollState::default();
        // spots_fetched を呼ばない(失敗)と、次も取りに行く
        assert_eq!(s.next_action(t0, true, ALERT_EVERY), SotaAction::FetchSpots);
        assert_eq!(
            s.next_action(t0 + MIN, true, ALERT_EVERY),
            SotaAction::FetchSpots
        );
    }

    #[test]
    fn spots_disabled_only_polls_alerts() {
        let t0 = Instant::now();
        let mut s = SotaPollState::default();
        assert_eq!(
            s.next_action(t0, false, ALERT_EVERY),
            SotaAction::FetchAlerts
        );
        s.alerts_fetched(t0, Some("a1".into()));
        assert_eq!(
            s.next_action(t0 + MIN, false, ALERT_EVERY),
            SotaAction::Idle
        );
    }

    #[test]
    fn epoch_body_is_trimmed() {
        assert_eq!(parse_epoch(b" abc123\n").as_deref(), Some("abc123"));
        assert_eq!(parse_epoch(b"\"abc123\"").as_deref(), Some("abc123"));
        assert_eq!(parse_epoch(b"  "), None);
    }

    #[test]
    fn alerts_are_parsed_one_by_one() {
        let body = br#"[
            {"id":1,"dateActivated":"2026-12-23T01:00:00Z","associationCode":"JA","summitCode":"KN-006",
             "activatingCallsign":"JL1NIE/1","posterCallsign":"JL1NIE","epoch":"e1"},
            {"id":"broken"}
        ]"#;
        let alerts = sota_alerts_from_body(body);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].reference, "JA/KN-006");
        assert_eq!(first_epoch(body).as_deref(), Some("e1"));
    }
}
