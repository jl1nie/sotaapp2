# MCP サーバー(MCP Apps) マニュアル

Claude などの AI クライアントから、SOTA 山岳・POTA 公園を探し、山頂のアクティベーションゾーンの地図を会話の中に出します。
地図は、会話の中に対話できる地図(Leaflet、背景は地理院地図または OpenStreetMap)として出ます。
MCP Apps に対応していないクライアントでも、同じ内容を文章で返します。

認証は不要です。読み取りだけで、データを変える操作はありません。

## 登録

| 項目 | 値 |
|------|----|
| URL | `https://sotaapp2.sotalive.net/api/v2/mcp` |
| 方式 | Streamable HTTP(セッションなし) |
| 認証 | なし |

Claude では、設定の「コネクタ」から「カスタムコネクタを追加」を選び、上の URL を入れます。

## ツール

### `search_references` — SOTA/POTA を探す

名前・コードの一部、または座標の周りで探します。`query` か、`lat` と `lon` の少なくとも一方が必要です(両方も可)。

| 引数 | 既定 | 説明 |
|------|------|------|
| `query` | なし | 名前(日本語・英語)またはコードの一部。例: `武甲`、`JA/ST`、`JP-1151` |
| `lat` `lon` | なし | 中心の座標 |
| `radius_km` | `5` | 中心からの半径(km)。20 まで |
| `kind` | `both` | `sota`・`pota`・`both` |
| `limit` | `20` | 返す件数。50 まで |

座標を指定したときは近い順です。名前だけのときは、SOTA と POTA を交互に並べます(片方だけで埋まらないように)。
件数の上限で切ったときは、結果の `more` が `true` になり、文章でも「ほかにもある」と言います。

### `show_summit_map` — 山頂の地図

| 引数 | 説明 |
|------|------|
| `summit_code` | 山頂のコード。例: `JA/ST-004`(小文字でも可) |

出るもの:

- アクティベーションゾーン(赤)、市区町村境(破線)、ゾーンに一部だけかかる公園の区域(色ごと)、山頂(▲)
- 市区町村ごとの POTA(全部入るものはコードだけ、一部だけのものは「(一部)」)
- 山頂から 3 km 以内の SOTA 山岳・POTA 公園(マーカー)

地図は FLEonline に配っているもの(`/api/v2/sota/summits/{code}/map`)と同じです。管理画面で答えを直すと、ここにもすぐ出ます。
ゾーンの地図があるのは日本の山頂だけです。ほかの山頂は、山頂の位置と近傍だけを出します。

### `show_map` — 座標の周りの地図

| 引数 | 既定 | 説明 |
|------|------|------|
| `lat` `lon` | (必須) | 中心の座標 |
| `radius_m` | `1000` | 近傍を探す半径(m)。10000 まで |
| `label` | なし | 中心のピンに出す名称。100 文字まで |

`/api/v2/map` と同じ内容(グリッドロケーターと近傍の SOTA/POTA)です。

## 地図の操作

- マーカーを押すと、コード・名称・標高・ポイント・距離と、SOTAdata / POTA / 地理院地図へのリンクが出ます。
- SOTA のマーカーの「この山の地図」で、その山頂の地図に切り替わります(`show_summit_map` を地図から呼びます)。
- 右上のボタンで、背景を地理院の標準地図・写真・OpenStreetMap から選べます。日本の外は OpenStreetMap になります。

## 仕組み(開発者向け)

- 実装: `api/src/handler/mcp.rs`(`rmcp`)。UI: `mcp-app/`(Vite で 1 枚の HTML にし、`api/assets/mcp_map.html` に置いて Rust に埋め込む)。
  UI を直したら `cd mcp-app && npm ci && npm run build` で `api/assets/mcp_map.html` を作り直してコミットします(`scripts/verify.sh` の clean の段階が、作り直し忘れを見つけます)。
- UI のリソースは `ui://sotaapp2/map.html`(`text/html;profile=mcp-app`)。CSP で許すのはタイルのホスト(`cyberjapandata.gsi.go.jp`・`tile.openstreetmap.org`)だけで、データはツールの結果で渡します。
- 山頂の地図の GeoJSON は、ツールの結果の `_meta["sotaapp2/summitMap"]` に入れます(UI だけが読み、モデルには渡さない)。モデルには `content` の文章と `structuredContent` の要約が渡ります。
- 受け付ける `Host` は、既定で `sotaapp2.sotalive.net`・`localhost`・`127.0.0.1`(DNS rebinding の対策)。環境変数 `MCP_ALLOWED_HOSTS`(カンマ区切り)で変えられます。ほかの Host は 403 です。
- 要求の本文は 64 KB まで。キャッシュはしません([caching.md](caching.md))。

## 制限

- POTA 公園の近傍は、区域ではなく中心の 1 点との距離で判定します。
- 非アクティブな POTA 公園は出しません。
- 手元で試すときは `cargo make run` のあと、MCP Inspector(`npx @modelcontextprotocol/inspector`)で `http://localhost:8080/api/v2/mcp` に接続します。
