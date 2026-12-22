use shaku::HasComponent;
use std::sync::Arc;

use common::config::AppConfig;
use common::error::AppResult;
use common::http;
use domain::model::activation::{Alert, Spot};
use registry::AppRegistry;
use service::services::AdminPeriodicService;

use super::spot_parse::pota_spots_from_body;
use crate::model::alerts::PotaAlert;

/// SOTA のアラートは SOTA API のポーラー(`sota.rs`)が取ったものを受け取る。ここでは POTA だけ取りに行く
pub async fn update_alerts(
    config: &AppConfig,
    registry: &Arc<AppRegistry>,
    sota_alerts: Vec<Alert>,
) -> AppResult<()> {
    let service: &dyn AdminPeriodicService = registry.resolve_ref();
    let client = http::client();

    let mut requests: Vec<Alert> = sota_alerts;

    let endpoint = config.pota_alert_endpoint.clone();
    match client.get(&endpoint).send().await {
        Err(e) => {
            tracing::error!("Failed to fetch POTA alerts: {:?}", e);
        }
        Ok(resp) => match resp.json::<Vec<PotaAlert>>().await {
            Err(e) => {
                tracing::error!("Failed to parse POTA alerts: {:?}", e);
            }
            Ok(pota_alerts) => {
                let total = pota_alerts.len();
                let converted: Vec<Alert> = pota_alerts
                    .into_iter()
                    .filter_map(|pa| match AppResult::<Alert>::from(pa) {
                        Ok(a) => Some(a),
                        Err(e) => {
                            tracing::warn!("Failed to convert POTA alert: {:?}", e);
                            None
                        }
                    })
                    .collect();
                tracing::info!(
                    "Fetched POTA alerts: {}/{} converted",
                    converted.len(),
                    total
                );
                requests.extend(converted);
            }
        },
    }

    tracing::info!("Updating {} alerts total.", requests.len());

    service.update_alerts(requests).await?;
    Ok(())
}

/// 取得元ごとに失敗を分離する。片方が失敗しても、もう片方のスポットは更新する。
async fn fetch_body(client: &reqwest::Client, endpoint: &str, label: &str) -> Option<Vec<u8>> {
    let resp = match client.get(endpoint).send().await {
        Ok(r) => r,
        Err(e) => {
            tracing::error!("Failed to fetch {} spots: {:?}", label, e);
            return None;
        }
    };
    match resp.bytes().await {
        Ok(b) => Some(b.to_vec()),
        Err(e) => {
            tracing::error!("Failed to read {} spots: {:?}", label, e);
            None
        }
    }
}

/// POTA のスポットを取る。SOTA のスポットは SOTA API のポーラー(`sota.rs`)が取って保存する
pub async fn update_spots(config: &AppConfig, registry: &Arc<AppRegistry>) -> AppResult<()> {
    let service: &dyn AdminPeriodicService = registry.resolve_ref();
    let client = http::client();

    let mut requests: Vec<Spot> = vec![];

    if let Some(body) = fetch_body(client, &config.pota_spot_endpoint, "POTA").await {
        let spots = pota_spots_from_body(&body);
        tracing::info!("Fetched POTA spots: {}", spots.len());
        requests.extend(spots);
    }

    tracing::info!("Updating {} POTA spots.", requests.len());

    service.update_spots(requests).await?;
    Ok(())
}
