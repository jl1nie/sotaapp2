# SOTA API の使い方

sotaapp2 は、SOTA のスポットとアラートを SOTA API(`api-db2.sota.org.uk`)から読み取る。2026-12-22 に SOTA Reflector の `@api-consumers` への参加が認められ、そのときに次の決まりを受け取った。

| 決まり | sotaapp2 での守り方 |
|---|---|
| User-Agent にコールサインかアプリ名を入れる | `sotaapp2/0.1.0 (JL1NIE; https://www.sotalive.net)`(`SOTA_USER_AGENT` で変えられる)。山のリスト(`sotadata.org.uk`)の取得も同じ名前を名乗る |
| リクエストは 60 秒に 1 回まで | SOTA API を呼ぶのは `api/src/aggregator/sota.rs` のポーラーだけ。1 回の間隔(`SOTA_API_INTERVAL`、既定 60 秒、60 未満は 60)に多くても 1 リクエスト |
| スポットは epoch を覚え、`/api/spots/epoch` と比べて変わったときだけ取る | `SotaPollState` が epoch を覚え、変わったときだけ一覧を取る |
| アラートも同じ。ただしスポットの epoch とは別に覚える | アラートの epoch は別に覚える。確かめるのは `ALERT_INTERVAL` ごと |
| SSO の認証は使わない(読み取りのみ) | 認証のヘッダーは送らない。スポットやアラートを書き込まない |

公式の説明は Reflector の [API Information](https://reflector.sota.org.uk/c/api-information/55)(グループのメンバーだけが読める)。

## 1 回ごとに何をするか

ポーラーは、間隔ごとに次のうち 1 つだけをする。

1. スポットの epoch が変わっていたら、スポットの一覧を取る(`SOTA_SPOT_ENDPOINT`、既定 `/api/spots/-1/all/all` = 直近 1 時間)
2. アラートの epoch が変わっていたら、アラートの一覧を取る(`SOTA_ALERT_ENDPOINT`、既定 `/api/alerts/24/all/all`)
3. 前にアラートの epoch を確かめてから `ALERT_INTERVAL` たっていたら、`/api/alerts/epoch` を見る
4. それ以外は `/api/spots/epoch` を見る

起動直後は両方の一覧を取る。取得に失敗したら、次の回にもう一度取る。スポットは epoch を確かめた次の回に取るので、新しいスポットが届くまで多くて約 2 分。

アラートは、取れた一覧をメモリに持ち続け、POTA のアラートと合わせて `ALERT_INTERVAL` ごと(新しい SOTA のアラートが取れたときはすぐ)に保存する。APRS のバディリストも、この一覧から作る。

## 形の違い(旧 API との違い)

- スポットの `summitCode` は `JA/KN-006` のような完全な番号。アラートの `summitCode` は `KN-006` で、`associationCode` と合わせる。どちらの形でも受ける。
- 時刻は `Z` 付きの UTC。`Z` のない旧形式も UTC として読む。
- スポットの `frequency` は文字列でも数値でも受ける。

## 設定

| 環境変数 | 既定 | 意味 |
|---|---|---|
| `SOTA_API_ENABLED` | `true` | `false` で SOTA API を一切呼ばない(E2E テストで使う) |
| `SOTA_SPOT_ENABLED` | `true` | `false` でスポットを取らない(アラートだけ) |
| `SOTA_API_INTERVAL` | `60` | リクエストの最短間隔(秒) |
| `SOTA_USER_AGENT` | 上の名前 | |
| `SOTA_SPOT_ENDPOINT` ほか | `api-db2` の URL | 旧 API(`api2.sota.org.uk`)を指す値は無視して既定にする |
