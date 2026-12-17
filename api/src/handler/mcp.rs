//! MCP サーバー(MCP Apps): SOTA/POTA の検索と、山頂のアクティベーションゾーンの地図を、
//! AI クライアント(Claude など)の会話の中に出す。
//!
//! - 入口は `POST /api/v2/mcp`(Streamable HTTP)。セッションを持たない(1 要求 = 1 応答)、認証なし、読み取りだけ。
//! - ツールは 3 つ(`search_references`・`show_summit_map`・`show_map`)。どれも同じ UI(`ui://sotaapp2/map.html`)を指す。
//! - UI の HTML は `mcp-app/` で作り、`api/assets/mcp_map.html` に置いたものを埋め込む。
//!
//! 使い方は `docs/mcp-manual.ja.md`。

use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use rmcp::{
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
        ListResourcesResult, ListToolsResult, MetaObject, PaginatedRequestParams,
        ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource,
        ResourceContents, ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
    },
    service::{RequestContext, RoleServer},
    transport::streamable_http_server::{
        session::never::NeverSessionManager, StreamableHttpServerConfig, StreamableHttpService,
    },
    ErrorData as McpError, ServerHandler,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use validator::Validate;

use super::map::nearby_query;
use crate::model::map::{MapParam, MapView, NearbyRef, RefKind};
use common::error::AppResult;
use common::utils::calculate_distance;
use domain::model::event::{FindRef, FindRefBuilder, FindResult};
use domain::model::sota::{ParkCoverage, SummitCode, SummitMap, SummitPota};
use registry::{AppRegistry, AppState};
use service::services::UserService;
use shaku::HasComponent;

/// UI のリソースの URI
pub const UI_URI: &str = "ui://sotaapp2/map.html";
/// MCP Apps の HTML の MIME type
pub const UI_MIME: &str = "text/html;profile=mcp-app";
/// UI の本体(`mcp-app/` の `npm run build` の出力)
const UI_HTML: &str = include_str!("../../assets/mcp_map.html");
/// UI が読むタイルのホスト(UI の CSP に宣言する)
pub const TILE_DOMAINS: [&str; 2] = [
    "https://cyberjapandata.gsi.go.jp",
    "https://tile.openstreetmap.org",
];
/// 要求の本文の上限
const MAX_BODY_BYTES: usize = 64 * 1024;
/// 既定で受け付ける Host(DNS rebinding の対策。`MCP_ALLOWED_HOSTS` で上書きする)
pub const DEFAULT_ALLOWED_HOSTS: [&str; 3] = ["sotaapp2.sotalive.net", "localhost", "127.0.0.1"];

/// 検索の件数の上限と既定
const SEARCH_MAX: u32 = 50;
const SEARCH_DEFAULT: u32 = 20;
/// 座標で探すときの半径の上限(km)と既定
const SEARCH_MAX_RADIUS_KM: f64 = 20.0;
/// 座標で探すときに DB から取る件数(種類ごと)。DB はコードの順に並べてから切るので、
/// 範囲の中を全部取ってから距離で並べ替える。20 km の円を覆う箱なら、山の多い地域でもこれで足りる
const SEARCH_CENTER_FETCH: i32 = 500;
const SEARCH_DEFAULT_RADIUS_KM: f64 = 5.0;
/// 山頂の地図に出す近傍の半径(m)
const SUMMIT_NEARBY_RADIUS_M: u32 = 3000;

/// MCP のツールが読むデータ(テストで差し替えるための狭いポート)
#[async_trait]
pub trait McpData: Send + Sync + 'static {
    async fn find_references(&self, query: FindRef) -> AppResult<FindResult>;
    async fn find_summit_map(&self, code: SummitCode) -> AppResult<Option<SummitMap>>;
    async fn find_summit_pota(&self, code: SummitCode) -> AppResult<Vec<SummitPota>>;
}

/// 本番: `UserService` をそのまま使う
struct UserServiceData(Arc<dyn UserService>);

#[async_trait]
impl McpData for UserServiceData {
    async fn find_references(&self, query: FindRef) -> AppResult<FindResult> {
        self.0.find_references(query).await
    }
    async fn find_summit_map(&self, code: SummitCode) -> AppResult<Option<SummitMap>> {
        self.0.find_summit_map(code).await
    }
    async fn find_summit_pota(&self, code: SummitCode) -> AppResult<Vec<SummitPota>> {
        self.0.find_summit_pota(code).await
    }
}

/// `/api/v2/mcp` のルート。`allowed_hosts` は受け付ける Host
pub fn routes(state: &AppState, allowed_hosts: Vec<String>) -> Router<AppState> {
    let registry: Arc<AppRegistry> = state.into();
    let user_service: Arc<dyn UserService> = registry.resolve();
    mcp_router(Arc::new(UserServiceData(user_service)), allowed_hosts)
}

fn mcp_router<S: Clone + Send + Sync + 'static>(
    data: Arc<dyn McpData>,
    allowed_hosts: Vec<String>,
) -> Router<S> {
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_sse_keep_alive(None)
        .with_max_request_body_bytes(MAX_BODY_BYTES)
        .with_allowed_hosts(allowed_hosts);
    let service = StreamableHttpService::new(
        move || Ok(SotaMcp { data: data.clone() }),
        Arc::new(NeverSessionManager::default()),
        config,
    );
    Router::new().route_service("/api/v2/mcp", service)
}

#[derive(Clone)]
pub struct SotaMcp {
    data: Arc<dyn McpData>,
}

const INSTRUCTIONS: &str = "SOTA (Summits on the Air) and POTA (Parks on the Air) reference search and maps, \
mainly for Japan. Use search_references to find summits/parks by name, code or location; \
show_summit_map to show a SOTA summit's activation zone (Japan only) with municipality borders and POTA parks; \
show_map to show a point with nearby summits and parks. Results are also drawn on an interactive map.";

impl ServerHandler for SotaMcp {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .build(),
        );
        info.server_info = Implementation::new("sotaapp2", env!("CARGO_PKG_VERSION"));
        info.instructions = Some(INSTRUCTIONS.into());
        info
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let args = Value::Object(request.arguments.unwrap_or_default());
        let result = match request.name.as_ref() {
            "search_references" => self.search_references(args).await,
            "show_summit_map" => self.show_summit_map(args).await,
            "show_map" => self.show_map(args).await,
            other => {
                return Err(McpError::invalid_params(
                    format!("unknown tool: {other}"),
                    None,
                ))
            }
        };
        Ok(result.unwrap_or_else(|e| e.into_result()).into())
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        let mut resource = Resource::new(UI_URI, "sotaapp2-map")
            .with_title("SOTA/POTA map")
            .with_description("Interactive map for SOTA summits and POTA parks");
        resource.mime_type = Some(UI_MIME.into());
        resource.meta = Some(ui_resource_meta());
        Ok(ListResourcesResult::with_all_items(vec![resource]))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        if request.uri != UI_URI {
            return Err(McpError::resource_not_found(
                format!("unknown resource: {}", request.uri),
                None,
            ));
        }
        let contents = ResourceContents::TextResourceContents {
            uri: UI_URI.into(),
            mime_type: Some(UI_MIME.into()),
            text: UI_HTML.into(),
            meta: Some(ui_resource_meta()),
        };
        Ok(ReadResourceResult::new(vec![contents]).into())
    }
}

fn meta(value: Value) -> MetaObject {
    match value {
        Value::Object(map) => MetaObject(map),
        _ => MetaObject(Map::new()),
    }
}

/// UI のリソースの `_meta`: タイルのホストだけを読み込み先として宣言する(データはツールの結果で渡す)
fn ui_resource_meta() -> MetaObject {
    meta(json!({
        "ui": {
            "csp": {
                "resourceDomains": TILE_DOMAINS,
                "connectDomains": [],
            },
            "prefersBorder": true,
        }
    }))
}

/// ツールの `_meta`: UI を指す。UI からも呼べる(マーカーから山頂の地図に切り替える)
fn ui_tool_meta() -> MetaObject {
    meta(json!({
        "ui": { "resourceUri": UI_URI, "visibility": ["model", "app"] },
        // 古いホスト向けの書き方
        "ui/resourceUri": UI_URI,
    }))
}

fn schema(value: Value) -> Arc<Map<String, Value>> {
    match value {
        Value::Object(map) => Arc::new(map),
        _ => Arc::new(Map::new()),
    }
}

fn tool(name: &'static str, title: &'static str, description: &'static str, input: Value) -> Tool {
    let mut annotations = ToolAnnotations::new();
    annotations.title = Some(title.into());
    annotations.read_only_hint = Some(true);
    annotations.destructive_hint = Some(false);
    annotations.idempotent_hint = Some(true);
    annotations.open_world_hint = Some(false);
    Tool::new(name, description, schema(input))
        .with_annotations(annotations)
        .with_meta(ui_tool_meta())
}

fn tools() -> Vec<Tool> {
    vec![
        tool(
            "search_references",
            "Search SOTA/POTA",
            "Search SOTA summits and POTA parks by name or reference code (partial match, \
             Japanese or English), and/or around a coordinate. Give `query`, or `lat` and `lon`, or both. \
             Returns up to `limit` references and shows them on a map.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "maxLength": 100,
                        "description": "Name or code, partial match (e.g. \"富士山\", \"JA/ST\", \"JP-0001\")" },
                    "lat": { "type": "number", "minimum": -90, "maximum": 90, "description": "Latitude of the center" },
                    "lon": { "type": "number", "minimum": -180, "maximum": 180, "description": "Longitude of the center" },
                    "radius_km": { "type": "number", "exclusiveMinimum": 0, "maximum": SEARCH_MAX_RADIUS_KM,
                        "description": "Search radius around lat/lon in km (default 5)" },
                    "kind": { "type": "string", "enum": ["sota", "pota", "both"], "description": "Program (default both)" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": SEARCH_MAX, "description": "Max results (default 20)" }
                }
            }),
        ),
        tool(
            "show_summit_map",
            "SOTA summit map",
            "Show a SOTA summit's activation zone map: the activation zone (25 m below the summit), \
             municipality borders, POTA parks overlapping the zone (whole or partial), and nearby summits/parks. \
             Activation zone maps exist for Japanese summits (JA*/...); other summits show the summit point only.",
            json!({
                "type": "object",
                "properties": {
                    "summit_code": { "type": "string", "maxLength": 20,
                        "description": "SOTA summit reference, e.g. \"JA/ST-004\"" }
                },
                "required": ["summit_code"]
            }),
        ),
        tool(
            "show_map",
            "Map around a point",
            "Show a map centered on a coordinate with the Maidenhead grid locator and nearby SOTA summits and POTA parks.",
            json!({
                "type": "object",
                "properties": {
                    "lat": { "type": "number", "minimum": -90, "maximum": 90 },
                    "lon": { "type": "number", "minimum": -180, "maximum": 180 },
                    "radius_m": { "type": "integer", "minimum": 1, "maximum": 10000,
                        "description": "Radius to look for nearby references in meters (default 1000)" },
                    "label": { "type": "string", "maxLength": 100, "description": "Label for the center pin" }
                },
                "required": ["lat", "lon"]
            }),
        ),
    ]
}

/// ツールの失敗。引数の誤りと見つからないものは、理由をツールの結果(isError)で返す。
/// 内部の誤りは中身を出さない
enum ToolError {
    Invalid(String),
    Internal,
}

impl ToolError {
    fn into_result(self) -> CallToolResult {
        let text = match self {
            ToolError::Invalid(msg) => msg,
            ToolError::Internal => {
                "Internal error. Please try again later. / 内部のエラーです。時間をおいて試してください。"
                    .into()
            }
        };
        CallToolResult::error(vec![ContentBlock::text(text)])
    }
}

impl From<common::error::AppError> for ToolError {
    fn from(e: common::error::AppError) -> Self {
        tracing::warn!("MCP のツールでエラー: {e}");
        ToolError::Internal
    }
}

fn parse_args<T: for<'de> Deserialize<'de>>(args: Value) -> Result<T, ToolError> {
    serde_json::from_value(args).map_err(|e| ToolError::Invalid(format!("Invalid arguments: {e}")))
}

/// 結果: 会話に返す文(content)・UI 用のデータ(structuredContent)・大きなデータ(_meta。モデルには渡さない)
fn tool_result(text: String, structured: Value, extra_meta: Option<Value>) -> CallToolResult {
    let mut result = CallToolResult::success(vec![ContentBlock::text(text)]);
    result.structured_content = Some(structured);
    result.meta = extra_meta.map(meta);
    result
}

#[derive(Debug, Deserialize)]
struct SearchArgs {
    query: Option<String>,
    lat: Option<f64>,
    lon: Option<f64>,
    radius_km: Option<f64>,
    kind: Option<String>,
    limit: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct SummitArgs {
    summit_code: String,
}

#[derive(Debug, Deserialize)]
struct PointArgs {
    lat: f64,
    lon: f64,
    radius_m: Option<u32>,
    label: Option<String>,
}

/// 山頂の情報(UI と会話の両方で使う)
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SummitInfo {
    code: String,
    name: String,
    name_j: Option<String>,
    latitude: f64,
    longitude: f64,
    alt_m: Option<i32>,
    points: Option<i32>,
    location: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SummitPark {
    pota_code: String,
    park_name: Option<String>,
    muni_name: String,
    /// "all"(その市区町村の区域は全部公園の中)か "part"(一部だけ)
    coverage: &'static str,
}

/// SOTA の山頂コード(例: `JA/ST-004`、`W6/CT-001`)か
fn is_summit_code(code: &str) -> bool {
    let Some((assoc, rest)) = code.split_once('/') else {
        return false;
    };
    let Some((region, num)) = rest.split_once('-') else {
        return false;
    };
    let upper_alnum = |s: &str| {
        s.chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    };
    (1..=4).contains(&assoc.len())
        && upper_alnum(assoc)
        && (1..=3).contains(&region.len())
        && upper_alnum(region)
        && num.len() == 3
        && num.chars().all(|c| c.is_ascii_digit())
}

/// SOTA と POTA を交互に並べる(それぞれの中の順は保つ)
fn interleave_by_kind(refs: Vec<NearbyRef>) -> Vec<NearbyRef> {
    let (sota, pota): (Vec<_>, Vec<_>) = refs.into_iter().partition(|r| r.kind == RefKind::Sota);
    let mut out = Vec::with_capacity(sota.len() + pota.len());
    let (mut a, mut b) = (sota.into_iter(), pota.into_iter());
    loop {
        match (a.next(), b.next()) {
            (None, None) => break,
            (x, y) => out.extend(x.into_iter().chain(y)),
        }
    }
    out
}

fn display_name(r: &NearbyRef) -> String {
    match &r.name_j {
        Some(j) if !j.is_empty() && j != &r.name => format!("{} ({})", j, r.name),
        _ => r.name.clone(),
    }
}

fn describe_ref(r: &NearbyRef, with_distance: bool) -> String {
    let mut line = format!("- {} {}", r.code, display_name(r));
    if let (Some(alt), Some(pts)) = (r.alt_m, r.points) {
        line.push_str(&format!(", {alt} m, {pts} pt"));
    }
    if let Some(loc) = &r.location {
        line.push_str(&format!(", {loc}"));
    }
    if with_distance {
        line.push_str(&format!(", {:.1} km", r.distance_m as f64 / 1000.0));
    }
    line
}

impl SotaMcp {
    async fn search_references(&self, args: Value) -> Result<CallToolResult, ToolError> {
        let args: SearchArgs = parse_args(args)?;
        let query = args
            .query
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(str::to_string);
        if query.as_ref().is_some_and(|q| q.chars().count() > 100) {
            return Err(ToolError::Invalid(
                "query must be 100 characters or less".into(),
            ));
        }
        let center = match (args.lat, args.lon) {
            (Some(lat), Some(lon)) => {
                if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
                    return Err(ToolError::Invalid("lat/lon out of range".into()));
                }
                Some((lat, lon))
            }
            (None, None) => None,
            _ => return Err(ToolError::Invalid("Give both lat and lon".into())),
        };
        if query.is_none() && center.is_none() {
            return Err(ToolError::Invalid(
                "Give `query`, or `lat` and `lon`. / query か lat・lon を指定してください。".into(),
            ));
        }
        let radius_km = args.radius_km.unwrap_or(SEARCH_DEFAULT_RADIUS_KM);
        if !(radius_km > 0.0 && radius_km <= SEARCH_MAX_RADIUS_KM) {
            return Err(ToolError::Invalid(format!(
                "radius_km must be in (0, {SEARCH_MAX_RADIUS_KM}]"
            )));
        }
        let limit = args.limit.unwrap_or(SEARCH_DEFAULT).clamp(1, SEARCH_MAX);

        let mut builder = FindRefBuilder::default();
        builder = match args.kind.as_deref().unwrap_or("both") {
            "sota" => builder.sota(),
            "pota" => builder.pota(),
            "both" => builder.sota().pota(),
            other => return Err(ToolError::Invalid(format!("Unknown kind: {other}"))),
        };
        if let Some(q) = &query {
            builder = builder.name(q.clone());
        }
        let radius_m = radius_km * 1000.0;
        if let Some((lat, lon)) = center {
            builder = builder.center(lon, lat, radius_m);
        }
        let fetch = if center.is_some() {
            SEARCH_CENTER_FETCH
        } else {
            // 種類ごとに 1 件多く取って、まだあるかを知る
            limit as i32 + 1
        };
        let found = self
            .data
            .find_references(builder.limit(fetch).build())
            .await?;
        let hit_cap = [
            found.sota.as_ref().map(Vec::len),
            found.pota.as_ref().map(Vec::len),
        ]
        .into_iter()
        .flatten()
        .any(|n| n >= fetch as usize);
        let mut refs = NearbyRef::from_result(found);
        if let Some((lat, lon)) = center {
            for r in refs.iter_mut() {
                r.distance_m = calculate_distance(lat, lon, r.latitude, r.longitude).round() as u32;
            }
            refs.retain(|r| r.distance_m as f64 <= radius_m);
            refs.sort_by_key(|r| r.distance_m);
        } else {
            // 名前だけのときは、SOTA と POTA を交互に並べる(片方だけで埋まらないように)
            refs = interleave_by_kind(refs);
        }
        // まだほかにあるか(座標のときは、DB の上限に当たったら全部は見ていない)
        let more = refs.len() > limit as usize || hit_cap;
        refs.truncate(limit as usize);

        let mut text = match (&query, center) {
            (Some(q), Some((lat, lon))) => {
                format!("\"{q}\" within {radius_km} km of {lat:.5}, {lon:.5}: ")
            }
            (Some(q), None) => format!("\"{q}\": "),
            (None, Some((lat, lon))) => format!("Within {radius_km} km of {lat:.5}, {lon:.5}: "),
            (None, None) => unreachable!(),
        };
        if refs.is_empty() {
            text.push_str("no SOTA/POTA references found.");
        } else {
            text.push_str(&format!("{} shown", refs.len()));
            if more {
                text.push_str(" (more exist; narrow the query or radius)");
            }
            text.push_str(".\n");
            let lines: Vec<_> = refs
                .iter()
                .map(|r| describe_ref(r, center.is_some()))
                .collect();
            text.push_str(&lines.join("\n"));
        }

        let structured = json!({
            "view": "search",
            "query": query,
            "center": center.map(|(lat, lon)| json!({ "latitude": lat, "longitude": lon })),
            "radiusM": center.map(|_| radius_m.round() as u32),
            "more": more,
            "results": refs,
        });
        Ok(tool_result(text, structured, None))
    }

    async fn show_summit_map(&self, args: Value) -> Result<CallToolResult, ToolError> {
        let args: SummitArgs = parse_args(args)?;
        let code = args.summit_code.trim().to_ascii_uppercase();
        if !is_summit_code(&code) {
            return Err(ToolError::Invalid(
                "Invalid summit code. Use the form JA/ST-004.".into(),
            ));
        }

        let found = self
            .data
            .find_references(
                FindRefBuilder::default()
                    .sota()
                    .sota_code(code.clone())
                    .build(),
            )
            .await?;
        let Some(summit) = NearbyRef::from_result(found)
            .into_iter()
            .find(|r| r.kind == RefKind::Sota && r.code == code)
        else {
            return Err(ToolError::Invalid(format!(
                "Summit not found: {code} / 山頂が見つかりません"
            )));
        };

        let map = self
            .data
            .find_summit_map(SummitCode::new(code.clone()))
            .await?;
        let parks: Vec<SummitPark> = self
            .data
            .find_summit_pota(SummitCode::new(code.clone()))
            .await?
            .into_iter()
            .filter_map(|p| {
                let coverage = match p.coverage {
                    ParkCoverage::All => "all",
                    ParkCoverage::Part => "part",
                    ParkCoverage::None => return None,
                };
                Some(SummitPark {
                    pota_code: p.pota_code,
                    park_name: p.park_name,
                    muni_name: p.muni_name,
                    coverage,
                })
            })
            .collect();
        let nearby: Vec<NearbyRef> = match self
            .data
            .find_references(nearby_query(
                summit.latitude,
                summit.longitude,
                SUMMIT_NEARBY_RADIUS_M,
            ))
            .await
        {
            Ok(result) => NearbyRef::collect(
                result,
                summit.latitude,
                summit.longitude,
                SUMMIT_NEARBY_RADIUS_M,
            )
            .into_iter()
            .filter(|r| r.code != code)
            .collect(),
            Err(e) => {
                tracing::warn!("MCP: 近傍の検索に失敗: {e}");
                Vec::new()
            }
        };

        let geojson: Option<Value> = map.and_then(|m| match serde_json::from_str(&m.geojson) {
            Ok(v) => Some(v),
            Err(e) => {
                tracing::warn!("MCP: {code} の地図の GeoJSON を読めない: {e}");
                None
            }
        });

        let mut text = describe_ref(&summit, false)
            .trim_start_matches("- ")
            .to_string();
        text.push_str(&format!(
            "\nPosition: {:.5}, {:.5}",
            summit.latitude, summit.longitude
        ));
        if geojson.is_some() {
            text.push_str("\nActivation zone map: shown.");
        } else {
            text.push_str(
                "\nActivation zone map: not available for this summit (summit point only).",
            );
        }
        if parks.is_empty() {
            text.push_str("\nPOTA parks in the activation zone: none known.");
        } else {
            text.push_str("\nPOTA parks in the activation zone (all = whole municipality part of the zone is inside the park, part = check on site):");
            for p in &parks {
                text.push_str(&format!(
                    "\n- {} {} ({}: {})",
                    p.pota_code,
                    p.park_name.as_deref().unwrap_or(""),
                    p.muni_name,
                    p.coverage
                ));
            }
        }
        if !nearby.is_empty() {
            text.push_str(&format!(
                "\nNearby within {} km:\n",
                SUMMIT_NEARBY_RADIUS_M / 1000
            ));
            let lines: Vec<_> = nearby.iter().map(|r| describe_ref(r, true)).collect();
            text.push_str(&lines.join("\n"));
        }

        let summit_info = SummitInfo {
            code: summit.code.clone(),
            name: summit.name.clone(),
            name_j: summit.name_j.clone(),
            latitude: summit.latitude,
            longitude: summit.longitude,
            alt_m: summit.alt_m,
            points: summit.points,
            location: summit.location.clone(),
        };
        let structured = json!({
            "view": "summit",
            "summit": summit_info,
            "hasMap": geojson.is_some(),
            "parks": parks,
            "nearby": nearby,
        });
        // 地図の GeoJSON は大きいので、モデルに渡さない _meta に入れる(UI だけが読む)
        let extra = geojson.map(|g| json!({ "sotaapp2/summitMap": g }));
        Ok(tool_result(text, structured, extra))
    }

    async fn show_map(&self, args: Value) -> Result<CallToolResult, ToolError> {
        let args: PointArgs = parse_args(args)?;
        let param = MapParam {
            lat: args.lat,
            lon: args.lon,
            zoom: None,
            label: args.label,
            tile: None,
            embed: None,
            refs: None,
            radius: args.radius_m,
        };
        param.validate().map_err(|e| {
            ToolError::Invalid(format!("Invalid arguments: {}", e).replace('\n', " "))
        })?;
        let radius = param.radius_m();
        let nearby = match self
            .data
            .find_references(nearby_query(param.lat, param.lon, radius))
            .await
        {
            Ok(result) => NearbyRef::collect(result, param.lat, param.lon, radius),
            Err(e) => {
                tracing::warn!("MCP: 近傍の検索に失敗: {e}");
                Vec::new()
            }
        };
        let view = MapView::from(&param).with_nearby(nearby);

        let mut text = format!(
            "{:.5}, {:.5} (grid {})",
            view.latitude, view.longitude, view.maidenhead
        );
        if view.nearby.is_empty() {
            text.push_str(&format!("\nNo SOTA/POTA within {radius} m."));
        } else {
            text.push_str(&format!("\nWithin {radius} m:\n"));
            let lines: Vec<_> = view.nearby.iter().map(|r| describe_ref(r, true)).collect();
            text.push_str(&lines.join("\n"));
        }
        let mut structured = serde_json::to_value(&view).unwrap_or(Value::Null);
        if let Value::Object(map) = &mut structured {
            map.insert("view".into(), json!("point"));
            map.insert("label".into(), json!(param.label));
            map.insert("radiusM".into(), json!(radius));
        }
        Ok(tool_result(text, structured, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use std::sync::Mutex;
    use tower::ServiceExt;

    struct FakeData {
        sota: Vec<domain::model::sota::SotaReference>,
        pota: Vec<domain::model::pota::PotaRefLog>,
        map: Option<String>,
        queries: Mutex<Vec<FindRef>>,
    }

    #[async_trait]
    impl McpData for FakeData {
        async fn find_references(&self, query: FindRef) -> AppResult<FindResult> {
            // DB と同じく、コードの順に並べてから種類ごとに limit で切る
            let code = query.sota_code.clone();
            let limit = query.limit.map_or(usize::MAX, |l| l as usize);
            self.queries.lock().unwrap().push(query);
            let mut sota: Vec<_> = self
                .sota
                .iter()
                .filter(|s| code.as_ref().is_none_or(|c| &s.summit_code == c))
                .cloned()
                .collect();
            sota.sort_by(|a, b| a.summit_code.cmp(&b.summit_code));
            sota.truncate(limit);
            let mut pota: Vec<_> = if code.is_some() {
                vec![]
            } else {
                self.pota
                    .iter()
                    .map(|p| park(&p.pota_code, p.latitude, p.longitude))
                    .collect()
            };
            pota.truncate(limit);
            Ok(FindResult {
                sota: Some(sota),
                pota: Some(pota),
            })
        }
        async fn find_summit_map(&self, code: SummitCode) -> AppResult<Option<SummitMap>> {
            Ok(self.map.clone().map(|geojson| SummitMap {
                summit_code: code.inner_ref().clone(),
                geojson,
            }))
        }
        async fn find_summit_pota(&self, code: SummitCode) -> AppResult<Vec<SummitPota>> {
            Ok(vec![SummitPota {
                summit_code: code.inner_ref().clone(),
                muni_key: "19".into(),
                muni_name: "北杜市".into(),
                pota_code: "JP-0010".into(),
                park_name: Some("Chichibu Tama Kai".into()),
                coverage: ParkCoverage::Part,
                verified: true,
            }])
        }
    }

    fn summit(code: &str, lat: f64, lon: f64) -> domain::model::sota::SotaReference {
        domain::model::sota::SotaReference {
            summit_code: code.to_string(),
            association_name: String::new(),
            region_name: String::new(),
            summit_name: "Kinpusan".into(),
            summit_name_j: Some("金峰山".into()),
            city: None,
            city_j: Some("北杜市".into()),
            alt_m: 2599,
            alt_ft: 8527,
            grid_ref1: String::new(),
            grid_ref2: String::new(),
            longitude: lon,
            latitude: lat,
            maidenhead: String::new(),
            points: 10,
            bonus_points: 3,
            valid_from: chrono::NaiveDate::from_ymd_opt(2000, 1, 1).unwrap(),
            valid_to: chrono::NaiveDate::from_ymd_opt(2099, 12, 31).unwrap(),
            activation_count: 0,
            activation_date: None,
            activation_call: None,
        }
    }

    fn park(code: &str, lat: f64, lon: f64) -> domain::model::pota::PotaRefLog {
        domain::model::pota::PotaRefLog {
            pota_code: code.to_string(),
            wwff_code: String::new(),
            park_name: code.to_string(),
            park_name_j: String::new(),
            park_location: String::new(),
            park_locid: String::new(),
            park_type: String::new(),
            park_inactive: false,
            park_area: 0,
            longitude: lon,
            latitude: lat,
            maidenhead: String::new(),
            attempts: None,
            activations: None,
            first_qso_date: None,
            qsos: None,
        }
    }

    fn router(map: Option<&str>) -> Router {
        router_with(FakeData {
            sota: vec![summit("JA/YN-001", 35.8714, 138.6253)],
            pota: vec![],
            map: map.map(str::to_string),
            queries: Mutex::new(vec![]),
        })
    }

    fn router_with(data: FakeData) -> Router {
        mcp_router(
            Arc::new(data),
            DEFAULT_ALLOWED_HOSTS
                .iter()
                .map(|s| s.to_string())
                .collect(),
        )
    }

    async fn post(router: Router, host: &str, body: Value) -> (StatusCode, Option<String>, Value) {
        let response = router
            .oneshot(
                Request::post("/api/v2/mcp")
                    .header("host", host)
                    .header("content-type", "application/json")
                    .header("accept", "application/json, text/event-stream")
                    .header("mcp-protocol-version", "2025-11-25")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let session = response
            .headers()
            .get("mcp-session-id")
            .map(|v| v.to_str().unwrap().to_string());
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&bytes).to_string();
        // JSON か、SSE の data 行
        let json = serde_json::from_str(&text).unwrap_or_else(|_| {
            text.lines()
                .filter_map(|l| l.strip_prefix("data:"))
                .find_map(|d| serde_json::from_str(d.trim()).ok())
                .unwrap_or(Value::Null)
        });
        (status, session, json)
    }

    fn rpc(id: u32, method: &str, params: Value) -> Value {
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
    }

    fn initialize() -> Value {
        rpc(
            1,
            "initialize",
            json!({
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": { "name": "test", "version": "0" }
            }),
        )
    }

    async fn call(name: &str, args: Value, map: Option<&str>) -> Value {
        let (status, _, body) = post(
            router(map),
            "localhost:8080",
            rpc(3, "tools/call", json!({ "name": name, "arguments": args })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["result"].clone()
    }

    #[tokio::test]
    async fn initialize_does_not_create_session() {
        let (status, session, body) = post(router(None), "localhost:8080", initialize()).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["result"]["serverInfo"]["name"], "sotaapp2");
        assert!(body["result"]["capabilities"]["resources"].is_object());
        assert_eq!(session, None, "セッションを作らない(stateless)");
    }

    #[tokio::test]
    async fn tools_point_to_ui_resource() {
        let (status, _, body) = post(
            router(None),
            "sotaapp2.sotalive.net",
            rpc(2, "tools/list", json!({})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let tools = body["result"]["tools"].as_array().expect("tools");
        let names: Vec<_> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["search_references", "show_summit_map", "show_map"]);
        for t in tools {
            assert_eq!(t["_meta"]["ui"]["resourceUri"], UI_URI, "{t}");
            assert_eq!(t["annotations"]["readOnlyHint"], true);
        }
    }

    #[tokio::test]
    async fn ui_resource_is_mcp_app_with_tile_csp() {
        let (status, _, body) = post(
            router(None),
            "localhost",
            rpc(2, "resources/read", json!({ "uri": UI_URI })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let content = &body["result"]["contents"][0];
        assert_eq!(content["mimeType"], UI_MIME);
        assert!(content["text"].as_str().unwrap().contains("<html"));
        let domains = content["_meta"]["ui"]["csp"]["resourceDomains"]
            .as_array()
            .expect("resourceDomains");
        for d in TILE_DOMAINS {
            assert!(domains.iter().any(|v| v == d), "{d}");
        }

        let (_, _, list) = post(
            router(None),
            "localhost",
            rpc(3, "resources/list", json!({})),
        )
        .await;
        assert_eq!(list["result"]["resources"][0]["uri"], UI_URI);
        assert_eq!(list["result"]["resources"][0]["mimeType"], UI_MIME);
    }

    #[tokio::test]
    async fn rejects_unknown_host() {
        let (status, _, _) = post(router(None), "evil.example.com", initialize()).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn summit_map_returns_geojson_in_meta_and_parks() {
        let geojson =
            r#"{"type":"FeatureCollection","bbox":[138.6,35.86,138.64,35.88],"features":[]}"#;
        let result = call(
            "show_summit_map",
            json!({ "summit_code": "ja/yn-001" }),
            Some(geojson),
        )
        .await;
        assert_eq!(result["isError"], false, "{result}");
        let s = &result["structuredContent"];
        assert_eq!(s["view"], "summit");
        assert_eq!(s["summit"]["code"], "JA/YN-001");
        assert_eq!(s["hasMap"], true);
        assert_eq!(s["parks"][0]["potaCode"], "JP-0010");
        assert_eq!(s["parks"][0]["coverage"], "part");
        // GeoJSON は _meta だけ(モデルに渡す structuredContent・content には入れない)
        assert_eq!(result["_meta"]["sotaapp2/summitMap"]["bbox"][0], 138.6);
        assert!(s.get("map").is_none());
        let text = result["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains("JA/YN-001") && text.contains("JP-0010"),
            "{text}"
        );
        assert!(!text.contains("FeatureCollection"));
    }

    #[tokio::test]
    async fn summit_without_map_says_so() {
        let result = call(
            "show_summit_map",
            json!({ "summit_code": "JA/YN-001" }),
            None,
        )
        .await;
        assert_eq!(result["structuredContent"]["hasMap"], false);
        assert!(result
            .get("_meta")
            .is_none_or(|m| m.get("sotaapp2/summitMap").is_none()));
    }

    #[tokio::test]
    async fn bad_or_unknown_summit_is_tool_error() {
        let result = call("show_summit_map", json!({ "summit_code": "Fuji" }), None).await;
        assert_eq!(result["isError"], true);
        let result = call(
            "show_summit_map",
            json!({ "summit_code": "JA/YN-999" }),
            None,
        )
        .await;
        assert_eq!(result["isError"], true);
        assert!(result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("not found"));
    }

    #[tokio::test]
    async fn search_needs_query_or_center() {
        let result = call("search_references", json!({}), None).await;
        assert_eq!(result["isError"], true);
        let result = call("search_references", json!({ "lat": 35.0 }), None).await;
        assert_eq!(result["isError"], true);
    }

    #[tokio::test]
    async fn search_by_center_filters_by_distance() {
        // 中心から約 1.3 km の山頂。半径 1 km では外れ、2 km では入る
        let near = json!({ "lat": 35.86, "lon": 138.6253, "radius_km": 1 });
        let result = call("search_references", near, None).await;
        assert_eq!(
            result["structuredContent"]["results"],
            json!([]),
            "{result}"
        );
        let wide = json!({ "lat": 35.86, "lon": 138.6253, "radius_km": 2 });
        let result = call("search_references", wide, None).await;
        let s = &result["structuredContent"];
        assert_eq!(s["view"], "search");
        assert_eq!(s["results"][0]["code"], "JA/YN-001");
        assert!(s["results"][0]["distanceM"].as_u64().unwrap() > 1000);
    }

    #[tokio::test]
    async fn show_map_validates_and_returns_point_view() {
        let result = call("show_map", json!({ "lat": 35.8714, "lon": 138.6253 }), None).await;
        let s = &result["structuredContent"];
        assert_eq!(s["view"], "point");
        assert_eq!(s["maidenhead"], "PM95hu59");
        assert_eq!(s["nearby"][0]["code"], "JA/YN-001");
        let result = call("show_map", json!({ "lat": 95.0, "lon": 138.0 }), None).await;
        assert_eq!(result["isError"], true);
    }

    async fn call_with(data: FakeData, name: &str, args: Value) -> Value {
        let (status, _, body) = post(
            router_with(data),
            "localhost",
            rpc(3, "tools/call", json!({ "name": name, "arguments": args })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["result"].clone()
    }

    #[tokio::test]
    async fn search_by_center_finds_nearest_even_if_code_sorts_last() {
        // コードの若い遠い山が 40 座、いちばん近い山はコードが最後。DB は コード順 → LIMIT なので、
        // 取る件数が少ないと、近い山が切られる
        let mut sota: Vec<_> = (0..40)
            .map(|i| summit(&format!("JA/NN-{i:03}"), 35.9 + 0.001 * i as f64, 138.7))
            .collect();
        sota.push(summit("JA/NN-999", 35.8001, 138.6001));
        let data = FakeData {
            sota,
            pota: vec![],
            map: None,
            queries: Mutex::new(vec![]),
        };
        let args = json!({ "lat": 35.8, "lon": 138.6, "radius_km": 20, "limit": 5 });
        let result = call_with(data, "search_references", args).await;
        let s = &result["structuredContent"];
        assert_eq!(s["results"][0]["code"], "JA/NN-999", "{s}");
        assert_eq!(s["more"], true);
    }

    #[tokio::test]
    async fn search_by_name_mixes_sota_and_pota() {
        let data = FakeData {
            sota: (0..5)
                .map(|i| summit(&format!("JA/YN-{i:03}"), 35.8, 138.6))
                .collect(),
            pota: vec![park("JP-0010", 35.8, 138.6)],
            map: None,
            queries: Mutex::new(vec![]),
        };
        let result = call_with(
            data,
            "search_references",
            json!({ "query": "a", "limit": 2 }),
        )
        .await;
        let codes: Vec<_> = result["structuredContent"]["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["code"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(codes, ["JA/YN-000", "JP-0010"]);
        assert_eq!(result["structuredContent"]["more"], true);
    }

    #[test]
    fn summit_code_format() {
        for ok in [
            "JA/YN-001",
            "JA5/KC-012",
            "W6/CT-001",
            "VK3/VC-001",
            "HB/BE-001",
        ] {
            assert!(is_summit_code(ok), "{ok}");
        }
        for bad in [
            "",
            "JA/YN",
            "JA/YN-1",
            "ja/yn-001",
            "JA/YN-001%",
            "JAPAN/YN-001",
            "JA-YN-001",
        ] {
            assert!(!is_summit_code(bad), "{bad}");
        }
    }
}
