/**
 * MCP Apps の地図 UI。sotaapp2 の MCP サーバー(api/src/handler/mcp.rs)のツールの結果を、
 * Leaflet の地図(地理院タイル / OSM)に描く。
 *
 * - view: "search"  … 検索の結果のマーカー
 * - view: "summit"  … 山頂のアクティベーションゾーンの地図(GeoJSON は result._meta["sotaapp2/summitMap"])
 * - view: "point"   … 座標の中心と近傍
 *
 * 外へ出す通信はタイルだけ(サーバーの UI リソースの CSP に宣言してある)。データはツールの結果で受け取る。
 */
import { App } from '@modelcontextprotocol/ext-apps/app-with-deps'
import L from 'leaflet'
import 'leaflet/dist/leaflet.css'
import './style.css'
import { parkCodesOf, parkStyleOf, withoutPrefecture, type Feature, type SummitMap, asSummitMap } from './summitMap'

// ---- ツールの結果の形(mcp.rs と揃える) ----

interface Ref {
  kind: 'sota' | 'pota'
  code: string
  name: string
  nameJ?: string | null
  latitude: number
  longitude: number
  distanceM: number
  altM?: number | null
  points?: number | null
  location?: string | null
}

interface SummitPark {
  potaCode: string
  parkName?: string | null
  muniName: string
  coverage: 'all' | 'part'
}

interface SearchView {
  view: 'search'
  query?: string | null
  center?: { latitude: number; longitude: number } | null
  radiusM?: number | null
  /** まだほかにある(件数の上限で切った) */
  more: boolean
  results: Ref[]
}

interface SummitView {
  view: 'summit'
  summit: Omit<Ref, 'kind' | 'distanceM'>
  hasMap: boolean
  parks: SummitPark[]
  nearby: Ref[]
}

interface PointView {
  view: 'point'
  latitude: number
  longitude: number
  zoom: number
  maidenhead: string
  label?: string | null
  radiusM: number
  nearby: Ref[]
}

type View = SearchView | SummitView | PointView

interface ToolResult {
  content?: Array<{ type: string; text?: string }>
  structuredContent?: unknown
  isError?: boolean
  _meta?: Record<string, unknown>
}

// ---- 色(管理画面・FLEonline の地図と揃える) ----

const COLOR = {
  sota: '#1d4ed8',
  pota: '#15803d',
  zone: '#dc2626',
  border: '#374151',
  center: '#dc2626',
}

// ---- 地図 ----

const infoEl = document.getElementById('info') as HTMLDivElement
const mapEl = document.getElementById('map') as HTMLDivElement

const map = L.map(mapEl, { zoomControl: true, attributionControl: true }).setView([36.0, 138.0], 5)

const gsiAttr = '<a href="https://maps.gsi.go.jp/development/ichiran.html" target="_blank" rel="noopener">地理院タイル</a>'
const baseLayers = {
  '地理院 標準': L.tileLayer('https://cyberjapandata.gsi.go.jp/xyz/std/{z}/{x}/{y}.png', {
    attribution: gsiAttr,
    maxZoom: 18,
  }),
  '地理院 写真': L.tileLayer('https://cyberjapandata.gsi.go.jp/xyz/seamlessphoto/{z}/{x}/{y}.jpg', {
    attribution: gsiAttr,
    maxZoom: 18,
  }),
  OpenStreetMap: L.tileLayer('https://tile.openstreetmap.org/{z}/{x}/{y}.png', {
    attribution: '&copy; <a href="https://www.openstreetmap.org/copyright" target="_blank" rel="noopener">OpenStreetMap</a>',
    maxZoom: 19,
  }),
}
let currentBase: L.TileLayer = baseLayers['地理院 標準']
currentBase.addTo(map)
L.control.layers(baseLayers, undefined, { position: 'topright' }).addTo(map)
map.on('baselayerchange', (e: L.LayersControlEvent) => {
  currentBase = e.layer as L.TileLayer
})
L.control.scale({ imperial: false }).addTo(map)

/** 日本(地理院タイルが使える範囲)のおおまかな箱 */
const inJapan = (lat: number, lon: number) => lat > 20 && lat < 46.5 && lon > 122 && lon < 154.5

/** 場所に合う背景にする(日本の外は OSM)。利用者が選んだ写真は残す */
function chooseBase(lat: number, lon: number) {
  const want =
    inJapan(lat, lon) && currentBase !== baseLayers.OpenStreetMap
      ? currentBase
      : inJapan(lat, lon)
        ? baseLayers['地理院 標準']
        : baseLayers.OpenStreetMap
  if (want !== currentBase) {
    map.removeLayer(currentBase)
    want.addTo(map)
    currentBase = want
  }
}

let overlay = L.layerGroup().addTo(map)
let legend: L.Control | null = null

function clearMap() {
  overlay.remove()
  overlay = L.layerGroup().addTo(map)
  legend?.remove()
  legend = null
}

// ---- 小さな DOM の道具(利用者の文字列は textContent で入れる) ----

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  attrs: Record<string, string> = {},
  ...children: Array<Node | string | null | undefined>
): HTMLElementTagNameMap[K] {
  const e = document.createElement(tag)
  for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, v)
  for (const c of children) if (c != null) e.append(c)
  return e
}

function link(text: string, url: string): HTMLAnchorElement {
  const a = el('a', { href: url, target: '_blank', rel: 'noopener' }, text)
  a.addEventListener('click', (ev) => {
    ev.preventDefault()
    // サンドボックスの中からは、ホストに開いてもらう
    app.openLink({ url }).catch(() => window.open(url, '_blank', 'noopener'))
  })
  return a
}

const gsiUrl = (lat: number, lon: number, z = 15) => `https://maps.gsi.go.jp/#${z}/${lat.toFixed(6)}/${lon.toFixed(6)}/`
const sotaUrl = (code: string) => `https://www.sotadata.org.uk/en/summit/${code}`
const potaUrl = (code: string) => `https://pota.app/#/park/${code.split('/')[0]}`

function nameOf(r: { name: string; nameJ?: string | null }): string {
  return r.nameJ && r.nameJ !== r.name ? `${r.nameJ} (${r.name})` : r.name
}

function km(m: number): string {
  return m >= 1000 ? `${(m / 1000).toFixed(1)} km` : `${m} m`
}

function refPopup(r: Ref, withDistance: boolean): HTMLElement {
  const lines: Array<Node | string> = [el('div', { class: 'code' }, r.code), el('div', {}, nameOf(r))]
  const facts: string[] = []
  if (r.altM != null) facts.push(`${r.altM} m`)
  if (r.points != null) facts.push(`${r.points} pt`)
  if (r.location) facts.push(r.location)
  if (withDistance && r.distanceM > 0) facts.push(km(r.distanceM))
  if (facts.length) lines.push(el('div', {}, facts.join(' · ')))
  const links = el('div', {}, link(r.kind === 'sota' ? 'SOTAdata' : 'POTA', r.kind === 'sota' ? sotaUrl(r.code) : potaUrl(r.code)), ' · ', link('地理院地図', gsiUrl(r.latitude, r.longitude)))
  lines.push(links)
  if (r.kind === 'sota') {
    const btn = el('button', { type: 'button' }, 'この山の地図 / Summit map')
    btn.addEventListener('click', () => void openSummit(r.code))
    lines.push(el('div', {}, btn))
  }
  return el('div', {}, ...lines)
}

function addRefMarkers(refs: Ref[], withDistance: boolean) {
  for (const r of refs) {
    const color = r.kind === 'sota' ? COLOR.sota : COLOR.pota
    L.circleMarker([r.latitude, r.longitude], {
      radius: 7,
      color: '#fff',
      weight: 2,
      fillColor: color,
      fillOpacity: 0.9,
    })
      .bindPopup(() => refPopup(r, withDistance))
      .bindTooltip(el('span', {}, r.code), { direction: 'top', offset: [0, -6] })
      .addTo(overlay)
  }
}

function addLegend(items: Array<[string, string, 'dot' | 'box' | 'line']>) {
  legend = new L.Control({ position: 'bottomright' })
  legend.onAdd = () => {
    const box = el('div', { class: 'legend' })
    for (const [color, label, shape] of items) {
      const style =
        shape === 'dot'
          ? `background:${color};border-radius:50%`
          : shape === 'line'
            ? `border-top:2px dashed ${color};height:0;vertical-align:3px`
            : `background:${color}55;border:1px solid ${color}`
      box.append(el('div', {}, el('i', { style }), label))
    }
    return box
  }
  legend.addTo(map)
}

function setInfo(...children: Array<Node | string | null | undefined>) {
  infoEl.replaceChildren(...children.filter((c): c is Node | string => c != null))
}

function fitTo(points: Array<[number, number]>, maxZoom = 15) {
  if (points.length === 0) return
  if (points.length === 1) {
    map.setView(points[0], Math.min(maxZoom, 14))
    return
  }
  map.fitBounds(L.latLngBounds(points), { padding: [24, 24], maxZoom })
}

// ---- view ごとの描画 ----

function renderSearch(v: SearchView) {
  clearMap()
  const pts: Array<[number, number]> = v.results.map((r) => [r.latitude, r.longitude])
  if (v.center) {
    const c: [number, number] = [v.center.latitude, v.center.longitude]
    chooseBase(...c)
    L.circleMarker(c, { radius: 5, color: COLOR.center, fillOpacity: 1 }).addTo(overlay)
    if (v.radiusM) {
      L.circle(c, { radius: v.radiusM, color: COLOR.center, weight: 1, dashArray: '4 4', fill: false }).addTo(overlay)
    }
    pts.push(c)
  } else if (pts.length) {
    chooseBase(...pts[0])
  }
  addRefMarkers(v.results, !!v.center)
  addLegend([
    [COLOR.sota, 'SOTA', 'dot'],
    [COLOR.pota, 'POTA', 'dot'],
  ])
  fitTo(pts)
  const what = v.query ? `「${v.query}」` : '周辺'
  setInfo(
    el('div', { class: 'title' }, `SOTA/POTA 検索 ${what}`),
    el(
      'div',
      { class: 'sub' },
      v.results.length === 0
        ? '見つかりませんでした / No results'
        : `${v.results.length} 件${v.more ? '(ほかにもあります。条件を絞ってください)' : ''} · マーカーを押すと詳細`,
    ),
  )
}

function featureStyle(f: Feature, codes: string[]): L.PathOptions {
  switch (f.properties.kind) {
    case 'zone':
      return { color: COLOR.zone, weight: 2, fillColor: COLOR.zone, fillOpacity: 0.25 }
    case 'border':
      return { color: COLOR.border, weight: 2, dashArray: '6 4', fill: false }
    case 'park': {
      const st = parkStyleOf(codes, f.properties.code ?? '')
      return { color: st.color, weight: 1.5, dashArray: '3 2', fillColor: st.color, fillOpacity: 0.22 }
    }
    default:
      // muni の多角形などは描かない(文字だけ)
      return { stroke: false, fill: false }
  }
}

function labelIcon(lines: string[], cls: string, color?: string): L.DivIcon {
  const div = el('div', color ? { style: `color:${color}` } : {})
  lines.forEach((l, i) => {
    if (i > 0) div.append(el('br'))
    div.append(l)
  })
  return L.divIcon({ className: `map-label ${cls}`, html: div, iconSize: undefined as unknown as L.PointExpression })
}

function drawSummitMap(m: SummitMap, summitCode: string, summitName: string) {
  const codes = parkCodesOf(m)
  const order: Record<string, number> = { park: 0, zone: 1, border: 2 }
  const shapes = m.features
    .filter((f) => f.geometry.type !== 'Point' && f.properties.kind in order)
    .sort((a, b) => order[a.properties.kind] - order[b.properties.kind])
  L.geoJSON(shapes as unknown as GeoJSON.Feature[], {
    style: (f) => featureStyle(f as unknown as Feature, codes),
    interactive: false,
  }).addTo(overlay)

  for (const f of m.features) {
    const p = f.properties
    if (f.geometry.type !== 'Point') continue
    const [lon, lat] = f.geometry.coordinates
    if (p.kind === 'muni') {
      const pota = p.pota ?? []
      const lines = [
        withoutPrefecture(p.name ?? ''),
        ...(pota.length ? pota.map((q) => (q.coverage === 'all' ? q.code : `${q.code}(一部)`)) : ['POTA なし']),
      ]
      L.marker([lat, lon], { icon: labelIcon(lines, 'muni'), interactive: false, keyboard: false }).addTo(overlay)
    } else if (p.kind === 'summit') {
      L.marker([lat, lon], {
        icon: L.divIcon({ className: '', html: el('div', { class: 'peak' }), iconSize: [14, 12], iconAnchor: [7, 8] }),
        interactive: false,
        keyboard: false,
      }).addTo(overlay)
      L.marker([lat, lon], {
        icon: L.divIcon({
          className: 'map-label summit',
          html: el('div', {}, [summitCode, summitName].filter(Boolean).join(' ')),
          iconSize: undefined as unknown as L.PointExpression,
          iconAnchor: [-10, 10],
        }),
        interactive: false,
        keyboard: false,
      }).addTo(overlay)
    }
  }
  // 公園の番号は、区域の真ん中あたりに
  for (const f of m.features) {
    if (f.properties.kind !== 'park' || !f.properties.code) continue
    const layer = L.geoJSON(f as unknown as GeoJSON.Feature)
    const c = layer.getBounds().getCenter()
    const st = parkStyleOf(codes, f.properties.code)
    L.marker(c, { icon: labelIcon([f.properties.code], 'park', st.color), interactive: false, keyboard: false }).addTo(overlay)
  }
  return codes
}

function renderSummit(v: SummitView, geo: SummitMap | null) {
  clearMap()
  const s = v.summit
  chooseBase(s.latitude, s.longitude)
  const name = s.nameJ || s.name
  let codes: string[] = []
  if (geo) {
    codes = drawSummitMap(geo, s.code, name)
    const [w, so, e, n] = geo.bbox
    map.fitBounds(
      [
        [so, w],
        [n, e],
      ],
      { padding: [8, 8] },
    )
  } else {
    L.marker([s.latitude, s.longitude], {
      icon: L.divIcon({ className: '', html: el('div', { class: 'peak' }), iconSize: [14, 12], iconAnchor: [7, 8] }),
    }).addTo(overlay)
    map.setView([s.latitude, s.longitude], 14)
  }
  addRefMarkers(v.nearby, true)

  const legendItems: Array<[string, string, 'dot' | 'box' | 'line']> = []
  if (geo) {
    legendItems.push([COLOR.zone, 'アクティベーションゾーン', 'box'], [COLOR.border, '市区町村境', 'line'])
    // 区域を描いた公園(ゾーンに一部だけかかるもの)だけを凡例に出す
    const drawn = new Set(geo.features.filter((f) => f.properties.kind === 'park').map((f) => f.properties.code))
    for (const c of codes) if (drawn.has(c)) legendItems.push([parkStyleOf(codes, c).color, c, 'box'])
  }
  if (v.nearby.length) legendItems.push([COLOR.sota, 'SOTA', 'dot'], [COLOR.pota, 'POTA', 'dot'])
  if (legendItems.length) addLegend(legendItems)

  const facts = [s.altM != null ? `${s.altM} m` : null, s.points != null ? `${s.points} pt` : null, s.location]
    .filter(Boolean)
    .join(' · ')
  // 公園ごとに、ゾーンにかかる市区町村をまとめる(一部だけのものに印)
  const byPark = new Map<string, { name: string; munis: string[] }>()
  for (const p of v.parks) {
    const e = byPark.get(p.potaCode) ?? { name: p.parkName ?? '', munis: [] }
    e.munis.push(withoutPrefecture(p.muniName) + (p.coverage === 'part' ? '(一部)' : ''))
    byPark.set(p.potaCode, e)
  }
  const parks = byPark.size
    ? el(
        'div',
        { class: 'parks' },
        ...[...byPark].map(([code, p]) =>
          el(
            'span',
            { class: 'chip', title: p.munis.join('・') },
            el('span', { class: 'sw', style: `background:${parkStyleOf(codes, code).color}` }),
            `${code} ${p.name}`,
            el('span', { class: 'muni' }, ` ${p.munis.join('・')}`),
          ),
        ),
      )
    : el('div', { class: 'sub' }, 'ゾーン内の POTA: なし(分かっている範囲)')
  setInfo(
    el('div', { class: 'title' }, `${s.code} ${nameOf(s)}`),
    el('div', { class: 'sub' }, facts + (geo ? '' : ' · ゾーンの地図はありません(山頂の位置のみ)')),
    parks,
    el(
      'div',
      { class: 'links' },
      link('SOTAdata', sotaUrl(s.code)),
      ' · ',
      link('地理院地図', gsiUrl(s.latitude, s.longitude, 16)),
    ),
  )
}

function renderPoint(v: PointView) {
  clearMap()
  const c: [number, number] = [v.latitude, v.longitude]
  chooseBase(...c)
  L.circleMarker(c, { radius: 7, color: '#fff', weight: 2, fillColor: COLOR.center, fillOpacity: 1 })
    // Leaflet は文字列を innerHTML で入れるので、要素で渡す(label はモデルが決める)
    .bindTooltip(el('span', {}, v.label || `${v.latitude.toFixed(5)}, ${v.longitude.toFixed(5)}`), { permanent: !!v.label, direction: 'top', offset: [0, -6] })
    .addTo(overlay)
  L.circle(c, { radius: v.radiusM, color: COLOR.center, weight: 1, dashArray: '4 4', fill: false }).addTo(overlay)
  addRefMarkers(v.nearby, true)
  addLegend([
    [COLOR.sota, 'SOTA', 'dot'],
    [COLOR.pota, 'POTA', 'dot'],
  ])
  map.setView(c, v.zoom)
  setInfo(
    el('div', { class: 'title' }, v.label || `${v.latitude.toFixed(5)}, ${v.longitude.toFixed(5)}`),
    el('div', { class: 'sub' }, `GL ${v.maidenhead} · 半径 ${km(v.radiusM)} に ${v.nearby.length} 件`),
    el('div', { class: 'links' }, link('地理院地図', gsiUrl(v.latitude, v.longitude)), ' · ', link('Google Maps', `https://www.google.com/maps?q=${v.latitude},${v.longitude}`)),
  )
}

function render(result: ToolResult) {
  const text = result.content?.find((c) => c.type === 'text')?.text ?? ''
  if (result.isError) {
    setInfo(el('div', { class: 'title' }, 'SOTA/POTA'), el('div', { class: 'error' }, text || 'エラー / Error'))
    return
  }
  const v = result.structuredContent as View | undefined
  try {
    switch (v?.view) {
      case 'search':
        renderSearch(v)
        break
      case 'summit':
        renderSummit(v, asSummitMap(result._meta?.['sotaapp2/summitMap']))
        break
      case 'point':
        renderPoint(v)
        break
      default:
        setInfo(el('div', { class: 'title' }, 'SOTA/POTA'), el('div', { class: 'sub' }, text))
    }
  } catch (e) {
    console.error(e)
    setInfo(el('div', { class: 'title' }, 'SOTA/POTA'), el('div', { class: 'error' }, '地図を描けませんでした / Failed to draw the map'))
  }
  // iframe の大きさが決まってから描き直す
  requestAnimationFrame(() => map.invalidateSize())
}

async function openSummit(code: string) {
  setInfo(el('div', { class: 'title' }, code), el('div', { class: 'sub' }, '読み込んでいます… / Loading…'))
  try {
    const result = (await app.callServerTool({ name: 'show_summit_map', arguments: { summit_code: code } })) as ToolResult
    render(result)
  } catch (e) {
    console.error(e)
    setInfo(el('div', { class: 'title' }, code), el('div', { class: 'error' }, '読み込めませんでした / Failed to load'))
  }
}

function applyTheme(theme: string | undefined) {
  document.documentElement.dataset.theme = theme === 'dark' ? 'dark' : 'light'
}

// ---- ホストとつなぐ ----

const app = new App({ name: 'sotaapp2-map', version: '0.1.0' })
app.ontoolinput = () => {
  setInfo(el('div', { class: 'title' }, 'SOTA/POTA'), el('div', { class: 'sub' }, '読み込んでいます… / Loading…'))
}
app.ontoolresult = (result) => render(result as ToolResult)
app.onhostcontextchanged = (ctx) => applyTheme(ctx.theme)

app
  .connect()
  .then(() => applyTheme(app.getHostContext()?.theme))
  .catch((e: unknown) => console.error('MCP Apps の接続に失敗', e))
