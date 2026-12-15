//! 3D 구형 지구본(Spherical Earth Globe) 투영 및 Canvas2D 고해상도 렌더러.
use std::collections::HashMap;
use std::sync::OnceLock;
use web_sys::{CanvasRenderingContext2d, HtmlImageElement};

use crate::scenario::{Kind, ResolvedLink, Scenario, Status};
use crate::symbols::SYM_HA;

const WORLD_JSON: &str = include_str!("world_countries.json");
const EARTH_KM: f64 = 6371.0;

pub struct WorldRing {
    pub unit_pts: Vec<(f64, f64, f64)>,
    pub min_lon: f64,
    pub max_lon: f64,
    pub min_lat: f64,
    pub max_lat: f64,
}

static WORLD_RINGS: OnceLock<Vec<WorldRing>> = OnceLock::new();

pub fn world_rings() -> &'static [WorldRing] {
    WORLD_RINGS.get_or_init(|| {
        let raw: Vec<Vec<f64>> = serde_json::from_str(WORLD_JSON).unwrap_or_default();
        raw.into_iter()
            .filter_map(|flat| {
                if flat.len() < 6 {
                    return None;
                }
                let mut unit_pts = Vec::with_capacity(flat.len() / 2);
                let mut min_lon = f64::INFINITY;
                let mut max_lon = f64::NEG_INFINITY;
                let mut min_lat = f64::INFINITY;
                let mut max_lat = f64::NEG_INFINITY;
                for c in flat.chunks_exact(2) {
                    let (lon, lat) = (c[0], c[1]);
                    min_lon = min_lon.min(lon);
                    max_lon = max_lon.max(lon);
                    min_lat = min_lat.min(lat);
                    max_lat = max_lat.max(lat);
                    let lo = lon.to_radians();
                    let la = lat.to_radians();
                    let cla = la.cos();
                    unit_pts.push((cla * lo.sin(), la.sin(), cla * lo.cos()));
                }
                Some(WorldRing { unit_pts, min_lon, max_lon, min_lat, max_lat })
            })
            .collect()
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ThreatZone {
    Engage,
    Track,
    Detect,
    Outside,
}

impl ThreatZone {
    pub fn label(self) -> &'static str {
        match self {
            ThreatZone::Engage => "교전권",
            ThreatZone::Track => "추적권",
            ThreatZone::Detect => "탐지권",
            ThreatZone::Outside => "외곽",
        }
    }
    pub fn class(self) -> &'static str {
        match self {
            ThreatZone::Engage => "tz-engage",
            ThreatZone::Track => "tz-track",
            ThreatZone::Detect => "tz-detect",
            ThreatZone::Outside => "tz-out",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct GlobeCam {
    pub lon0: f64,
    pub lat0: f64,
    pub zoom: f64,
    pub tilt: f64,
    pub heading: f64,
}

impl Default for GlobeCam {
    fn default() -> Self {
        Self {
            lon0: 127.6,
            lat0: 36.2,
            zoom: 6.2,
            tilt: 42.0,
            heading: 0.0,
        }
    }
}

#[derive(Clone, Copy)]
struct CamBasis {
    m00: f64, m01: f64, m02: f64,
    m10: f64, m11: f64, m12: f64,
    m20: f64, m21: f64, m22: f64,
}

impl CamBasis {
    fn new(cam: GlobeCam) -> Self {
        let lo0 = cam.lon0.to_radians();
        let la0 = cam.lat0.to_radians();
        let hd = cam.heading.to_radians();
        let tl = cam.tilt.to_radians();
        let (slo0, clo0) = lo0.sin_cos();
        let (sla0, cla0) = la0.sin_cos();
        let (sh, ch) = hd.sin_cos();
        let (st, ct) = tl.sin_cos();

        let xform = |vx: f64, vy: f64, vz: f64| -> (f64, f64, f64) {
            let ux = vx * clo0 - vz * slo0;
            let uz_eq = vx * slo0 + vz * clo0;
            let uz = sla0 * vy + cla0 * uz_eq;
            let uy = -cla0 * vy + sla0 * uz_eq;
            let rx = ux * ch - uy * sh;
            let ry = ux * sh + uy * ch;
            let pz = ry * st + uz * ct;
            let py = ry * ct - uz * st;
            (rx, py, pz)
        };

        let c0 = xform(1.0, 0.0, 0.0);
        let c1 = xform(0.0, 1.0, 0.0);
        let c2 = xform(0.0, 0.0, 1.0);
        Self {
            m00: c0.0, m01: c1.0, m02: c2.0,
            m10: c0.1, m11: c1.1, m12: c2.1,
            m20: c0.2, m21: c1.2, m22: c2.2,
        }
    }

    #[inline(always)]
    fn project_unit(&self, vx: f64, vy: f64, vz: f64) -> (f64, f64, f64) {
        (
            self.m00 * vx + self.m01 * vy + self.m02 * vz,
            self.m10 * vx + self.m11 * vy + self.m12 * vz,
            self.m20 * vx + self.m21 * vy + self.m22 * vz,
        )
    }

    /// 직교 행렬 전치(transpose)로 화면 단위구 좌표를 지구 단위구 (vx, vy, vz)로 역투영.
    #[inline(always)]
    fn unproject_unit(&self, rx: f64, py: f64, pz: f64) -> (f64, f64, f64) {
        (
            self.m00 * rx + self.m10 * py + self.m20 * pz,
            self.m01 * rx + self.m11 * py + self.m21 * pz,
            self.m02 * rx + self.m12 * py + self.m22 * pz,
        )
    }
}

/// 화면 (mx, my) 픽셀에 대응하는 지구 표면 WGS84 (lat, lon) 좌표 계산.
pub fn screen_to_latlon(mx: f64, my: f64, cam: GlobeCam, w: f64, h: f64) -> Option<(f64, f64)> {
    let (cx, cy, r) = globe_geom(w, h, cam);
    if r <= 0.0 {
        return None;
    }
    let sphere_cy = cy + r * cam.tilt.to_radians().sin();
    let rx = (mx - cx) / r;
    let py = (my - sphere_cy) / r;
    let r2 = rx * rx + py * py;
    if r2 > 1.0 {
        return None;
    }
    let pz = (1.0 - r2).sqrt();
    let basis = CamBasis::new(cam);
    let (vx, vy, vz) = basis.unproject_unit(rx, py, pz);
    let lat = vy.clamp(-1.0, 1.0).asin().to_degrees();
    let lon = vx.atan2(vz).to_degrees();
    Some((lat, lon))
}

/// 3D 단위구 투영 + 방위 회전(heading) + 카메라 경사(tilt) + 반경 고도(alt_scale).
pub fn project(
    lon: f64,
    lat: f64,
    alt_scale: f64,
    cam: GlobeCam,
    cx: f64,
    cy: f64,
    r: f64,
) -> Option<(f64, f64, f64)> {
    let dl = (lon - cam.lon0).to_radians();
    let la = lat.to_radians();
    let la0 = cam.lat0.to_radians();
    let cos_la = la.cos();
    let sin_la = la.sin();
    let cos_la0 = la0.cos();
    let sin_la0 = la0.sin();
    let cos_dl = dl.cos();

    let uz = sin_la0 * sin_la + cos_la0 * cos_la * cos_dl;
    let ux = cos_la * dl.sin();
    let uy = -(cos_la0 * sin_la - sin_la0 * cos_la * cos_dl);

    let hd_r = cam.heading.to_radians();
    let ch = hd_r.cos();
    let sh = hd_r.sin();
    let rx = ux * ch - uy * sh;
    let ry = ux * sh + uy * ch;

    let tilt_r = cam.tilt.to_radians();
    let ct = tilt_r.cos();
    let st = tilt_r.sin();
    let pz = ry * st + uz * ct;
    if pz < -0.02 {
        return None;
    }
    let scale = r * (1.0 + alt_scale);
    let px = rx * scale;
    let py = (ry * ct - uz * st) * scale + r * st;
    Some((cx + px, cy + py, pz))
}

/// 구면 위 (lat, lon)에서 방위각과 거리(km)만큼 이동한 대권 좌표 반환.
pub fn great_circle_dest(lat: f64, lon: f64, dist_km: f64, bearing_deg: f64) -> (f64, f64) {
    let d = dist_km / EARTH_KM;
    let br = bearing_deg.to_radians();
    let la1 = lat.to_radians();
    let lo1 = lon.to_radians();

    let la2 = (la1.sin() * d.cos() + la1.cos() * d.sin() * br.cos()).asin();
    let lo2 = lo1 + (br.sin() * d.sin() * la1.cos()).atan2(d.cos() - la1.sin() * la2.sin());
    (la2.to_degrees(), lo2.to_degrees())
}

pub fn haversine_km(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let dlat = (lat2 - lat1).to_radians();
    let dlon = (lon2 - lon1).to_radians();
    let a = (dlat * 0.5).sin().powi(2)
        + lat1.to_radians().cos() * lat2.to_radians().cos() * (dlon * 0.5).sin().powi(2);
    2.0 * EARTH_KM * a.sqrt().min(1.0).asin()
}

pub fn bearing_deg(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let la1 = lat1.to_radians();
    let la2 = lat2.to_radians();
    let dlon = (lon2 - lon1).to_radians();
    let y = dlon.sin() * la2.cos();
    let x = la1.cos() * la2.sin() - la1.sin() * la2.cos() * dlon.cos();
    (y.atan2(x).to_degrees() + 360.0) % 360.0
}

pub fn classify_threat_geo(lat: f64, lon: f64, sc: &Scenario) -> ThreatZone {
    let mut best = ThreatZone::Outside;
    for n in &sc.nodes {
        let Some(sec) = &n.radar else { continue };
        let (rlat, rlon) = n.pos.to_latlon();
        let dist = haversine_km(rlat, rlon, lat, lon);
        let max_km = sec.effective_range_km();
        if dist > max_km {
            continue;
        }
        let ang = bearing_deg(rlat, rlon, lat, lon);
        let b = sec.bearing_deg.rem_euclid(360.0);
        let mut diff = (ang - b).abs();
        if diff > 180.0 {
            diff = 360.0 - diff;
        }
        if diff > sec.sweep_deg * 0.5 {
            continue;
        }
        let z = if dist <= max_km * 0.42 {
            ThreatZone::Engage
        } else if dist <= max_km * 0.70 {
            ThreatZone::Track
        } else {
            ThreatZone::Detect
        };
        best = match (best, z) {
            (ThreatZone::Engage, _) | (_, ThreatZone::Engage) => ThreatZone::Engage,
            (ThreatZone::Track, _) | (_, ThreatZone::Track) => ThreatZone::Track,
            (ThreatZone::Detect, _) | (_, ThreatZone::Detect) => ThreatZone::Detect,
            _ => ThreatZone::Outside,
        };
    }
    best
}

pub struct SymbolCache {
    map: HashMap<&'static str, HtmlImageElement>,
}

impl SymbolCache {
    pub fn new() -> Self {
        Self {
            map: HashMap::new(),
        }
    }

    pub fn get(&mut self, uri: &'static str) -> Option<&HtmlImageElement> {
        if !self.map.contains_key(uri) {
            if let Ok(img) = HtmlImageElement::new() {
                img.set_src(uri);
                self.map.insert(uri, img);
            }
        }
        self.map.get(uri)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LinkHealth {
    Up,
    Degraded,
    Down,
}

pub struct RenderState<'a> {
    pub sc: &'a Scenario,
    pub links: &'a [ResolvedLink],
    pub link_vis: &'a [(LinkHealth, bool)],
    pub node_health: &'a [Option<LinkHealth>],
    pub statuses: &'a [Status],
    pub track_pos: &'a [(f64, f64)], // (lat, lon)
    pub track_zones: &'a [ThreatZone],
    pub assignments: &'a [(usize, usize)],
    pub sel: Option<usize>,
    pub sel_track: Option<usize>,
    pub sel_link: Option<usize>,
    pub hovered_node: Option<usize>,
    pub hovered_track: Option<usize>,
    pub show_links: bool,
    pub show_rings: bool,
    pub show_tracks: bool,
    pub show_terrain: bool,
    pub cam: GlobeCam,
    pub w: f64,
    pub h: f64,
}

fn globe_geom(w: f64, h: f64, cam: GlobeCam) -> (f64, f64, f64) {
    let base_r = w.min(h) * 0.44;
    let r = base_r * cam.zoom;
    (w * 0.5, h * 0.5, r)
}

fn alt_scale_for_ft(alt_ft: u32, zoom: f64) -> f64 {
    let norm = (alt_ft as f64) / 40000.0;
    // 줌인/줌아웃 전 구간에서 3D 고도 스템 비율 유지
    (0.014 + norm * 0.042) / (zoom * 0.45).max(1.0)
}

fn node_alt(altitude_ft: Option<u32>, zoom: f64) -> f64 {
    altitude_ft
        .map(|ft| alt_scale_for_ft(ft, zoom))
        .unwrap_or(0.004 / (zoom * 0.45).max(1.0))
}

fn draw_beam_fan(
    ctx: &CanvasRenderingContext2d,
    ox: f64,
    oy: f64,
    lat: f64,
    lon: f64,
    bearing: f64,
    sweep: f64,
    rk: f64,
    alt: f64,
    steps: usize,
    cam: GlobeCam,
    cx: f64,
    cy: f64,
    r: f64,
) {
    ctx.begin_path();
    ctx.move_to(ox, oy);
    for s in 0..=steps {
        let ang = bearing - sweep * 0.5 + sweep * (s as f64 / steps as f64);
        let (dlat, dlon) = great_circle_dest(lat, lon, rk, ang);
        if let Some((px, py, _)) = project(dlon, dlat, alt, cam, cx, cy, r) {
            ctx.line_to(px, py);
        }
    }
    ctx.close_path();
}

fn point_seg_dist(px: f64, py: f64, x1: f64, y1: f64, x2: f64, y2: f64) -> f64 {
    let dx = x2 - x1;
    let dy = y2 - y1;
    let len2 = dx * dx + dy * dy;
    if len2 < 1e-6 {
        return (px - x1).hypot(py - y1);
    }
    let t = (((px - x1) * dx + (py - y1) * dy) / len2).clamp(0.0, 1.0);
    (px - (x1 + dx * t)).hypot(py - (y1 + dy * t))
}

pub fn hit_test(
    mx: f64,
    my: f64,
    sc: &Scenario,
    links: &[ResolvedLink],
    track_pos: &[(f64, f64)],
    cam: GlobeCam,
    w: f64,
    h: f64,
    show_tracks: bool,
    show_links: bool,
) -> (Option<usize>, Option<usize>, Option<usize>) {
    let (cx, cy, r) = globe_geom(w, h, cam);

    // 1. 노드 우선 히트 테스트
    let mut best_node = None;
    let mut best_d = 18.0;
    for (i, n) in sc.nodes.iter().enumerate() {
        let (lat, lon) = n.pos.to_latlon();
        let alt = node_alt(n.altitude_ft, cam.zoom);
        if let Some((sx, sy, z)) = project(lon, lat, alt, cam, cx, cy, r) {
            if z < 0.0 {
                continue;
            }
            let d = (mx - sx).hypot(my - sy);
            if d < best_d {
                best_d = d;
                best_node = Some(i);
            }
        }
    }
    if best_node.is_some() {
        return (best_node, None, None);
    }

    // 2. 적기 항적 히트 테스트
    if show_tracks {
        let mut best_trk = None;
        let mut best_td = 14.0;
        for (ti, trk) in sc.tracks.iter().enumerate() {
            let Some(&(lat, lon)) = track_pos.get(ti) else { continue };
            let alt = alt_scale_for_ft(trk.altitude_ft, cam.zoom);
            if let Some((sx, sy, z)) = project(lon, lat, alt, cam, cx, cy, r) {
                if z < 0.0 {
                    continue;
                }
                let d = (mx - sx).hypot(my - sy);
                if d < best_td {
                    best_td = d;
                    best_trk = Some(ti);
                }
            }
        }
        if best_trk.is_some() {
            return (None, best_trk, None);
        }
    }

    // 3. ICC 직결 회선 아크 히트 테스트 (F17: 지도에서 직결 회선 직접 클릭 선택)
    if show_links {
        let mut best_link = None;
        let mut best_ld = 10.0;
        for (li, l) in links.iter().enumerate() {
            let is_icc_direct = sc.nodes.get(l.a).map(|n| n.kind == Kind::Icc).unwrap_or(false)
                || sc.nodes.get(l.b).map(|n| n.kind == Kind::Icc).unwrap_or(false);
            if !is_icc_direct {
                continue;
            }
            let (lat1, lon1) = sc.nodes[l.a].pos.to_latlon();
            let (lat2, lon2) = sc.nodes[l.b].pos.to_latlon();
            let alt1 = node_alt(sc.nodes[l.a].altitude_ft, cam.zoom);
            let alt2 = node_alt(sc.nodes[l.b].altitude_ft, cam.zoom);
            let dist_rad = haversine_km(lat1, lon1, lat2, lon2) / EARTH_KM;
            let arch_h = (dist_rad * 0.14).clamp(0.0004, 0.008) / (cam.zoom * 0.25).max(1.0);
            let mut prev: Option<(f64, f64)> = None;
            for s in 0..=12 {
                let t = s as f64 / 12.0;
                let ilat = lat1 + (lat2 - lat1) * t;
                let ilon = lon1 + (lon2 - lon1) * t;
                let arch = alt1 + (alt2 - alt1) * t + (std::f64::consts::PI * t).sin() * arch_h;
                if let Some((px, py, z)) = project(ilon, ilat, arch, cam, cx, cy, r) {
                    if z > 0.0 {
                        if let Some((x0, y0)) = prev {
                            let d = point_seg_dist(mx, my, x0, y0, px, py);
                            if d < best_ld {
                                best_ld = d;
                                best_link = Some(li);
                            }
                        }
                        prev = Some((px, py));
                        continue;
                    }
                }
                prev = None;
            }
        }
        if best_link.is_some() {
            return (None, None, best_link);
        }
    }

    (None, None, None)
}

pub fn render_globe(ctx: &CanvasRenderingContext2d, st: &RenderState, syms: &mut SymbolCache) {
    let w = st.w;
    let h = st.h;
    let (cx, cy, r) = globe_geom(w, h, st.cam);
    let sphere_cy = cy + r * st.cam.tilt.to_radians().sin();

    // 1. 우주 배경 (Palantir Gotham Matte Black)
    ctx.set_fill_style_str("#080809");
    ctx.fill_rect(0.0, 0.0, w, h);

    // 2. 지구 대기권 림 글로우 (무채색 실버)
    if let Ok(atmo) = ctx.create_radial_gradient(cx, sphere_cy, r * 0.96, cx, sphere_cy, r * 1.09) {
        let _ = atmo.add_color_stop(0.0, "rgba(255, 255, 255, 0.0)");
        let _ = atmo.add_color_stop(0.45, "rgba(220, 220, 228, 0.08)");
        let _ = atmo.add_color_stop(0.70, "rgba(180, 180, 188, 0.04)");
        let _ = atmo.add_color_stop(1.0, "rgba(8, 8, 9, 0.0)");
        ctx.set_fill_style_canvas_gradient(&atmo);
        ctx.begin_path();
        let _ = ctx.arc(cx, sphere_cy, r * 1.11, 0.0, std::f64::consts::TAU);
        ctx.fill();
    }

    // 3. 구형 지구 본체 음영 (무채색 흑연-차콜)
    ctx.save();
    ctx.begin_path();
    let _ = ctx.arc(cx, sphere_cy, r, 0.0, std::f64::consts::TAU);
    ctx.clip();

    if let Ok(ocean) = ctx.create_radial_gradient(cx - r * 0.28, sphere_cy - r * 0.28, r * 0.08, cx, sphere_cy, r) {
        let _ = ocean.add_color_stop(0.0, "#121215");
        let _ = ocean.add_color_stop(0.65, "#0a0a0c");
        let _ = ocean.add_color_stop(1.0, "#050506");
        ctx.set_fill_style_canvas_gradient(&ocean);
    } else {
        ctx.set_fill_style_str("#0a0a0c");
    }
    ctx.fill_rect(0.0, 0.0, w, h);

    // 4. 3D 구면 위도/경도 격자
    ctx.set_stroke_style_str("rgba(255, 255, 255, 0.045)");
    ctx.set_line_width(0.6);
    let step = if st.cam.zoom > 2.2 { 5 } else { 15 };
    for lat in (-75..=75).step_by(step) {
        ctx.begin_path();
        let mut pen = false;
        for lon in (-180..=180).step_by(3) {
            if let Some((sx, sy, z)) = project(lon as f64, lat as f64, 0.0, st.cam, cx, cy, r) {
                if z > 0.0 {
                    if !pen {
                        ctx.move_to(sx, sy);
                        pen = true;
                    } else {
                        ctx.line_to(sx, sy);
                    }
                    continue;
                }
            }
            pen = false;
        }
        ctx.stroke();
    }
    for lon in (-180..180).step_by(step) {
        ctx.begin_path();
        let mut pen = false;
        for lat in (-85..=85).step_by(3) {
            if let Some((sx, sy, z)) = project(lon as f64, lat as f64, 0.0, st.cam, cx, cy, r) {
                if z > 0.0 {
                    if !pen {
                        ctx.move_to(sx, sy);
                        pen = true;
                    } else {
                        ctx.line_to(sx, sy);
                    }
                    continue;
                }
            }
            pen = false;
        }
        ctx.stroke();
    }

    // 5. 전 세계 50m 지형: 단위구 행렬 변환 + 재사용 버퍼 + 최단 원호 지평선 클리핑 + 서브픽셀 데시메이션
    ctx.set_fill_style_str("#1a1a1e");
    ctx.set_stroke_style_str(if st.show_terrain { "rgba(212, 212, 216, 0.34)" } else { "rgba(161, 161, 170, 0.24)" });
    ctx.set_line_width(if st.show_terrain { 0.85 } else { 0.65 });
    let basis = CamBasis::new(st.cam);
    let cull = st.cam.zoom >= 1.8;
    let span_lat = (95.0 / st.cam.zoom).clamp(14.0, 90.0);
    let span_lon = (span_lat / st.cam.lat0.to_radians().cos().max(0.25)).min(180.0);
    let c_lon = if st.cam.lon0 > 180.0 { st.cam.lon0 - 360.0 } else { st.cam.lon0 };
    let clip_horizon = |a: (f64, f64, f64), b: (f64, f64, f64)| -> (f64, f64) {
        let t = a.2 / (a.2 - b.2);
        let ix = a.0 + (b.0 - a.0) * t;
        let iy = a.1 + (b.1 - a.1) * t;
        let len = ix.hypot(iy).max(1e-9);
        (ix / len, iy / len)
    };
    let mut vecs: Vec<(f64, f64, f64)> = Vec::with_capacity(512);
    for ring in world_rings() {
        if cull {
            if ring.max_lat < st.cam.lat0 - span_lat || ring.min_lat > st.cam.lat0 + span_lat {
                continue;
            }
            let d_lon_min = (ring.min_lon - c_lon).rem_euclid(360.0);
            let d_lon_max = (ring.max_lon - c_lon).rem_euclid(360.0);
            let wraps = ring.max_lon - ring.min_lon > 180.0;
            if !wraps
                && (ring.max_lon < c_lon - span_lon || ring.min_lon > c_lon + span_lon)
                && d_lon_min > span_lon
                && (360.0 - d_lon_max) > span_lon
            {
                continue;
            }
        }
        vecs.clear();
        let mut any_front = false;
        let mut all_front = true;
        for &(vx, vy, vz) in &ring.unit_pts {
            let p = basis.project_unit(vx, vy, vz);
            if p.2 >= 0.0 {
                any_front = true;
            } else {
                all_front = false;
            }
            vecs.push(p);
        }
        if !any_front {
            continue;
        }
        if all_front {
            ctx.begin_path();
            let mut last_sx = f64::NAN;
            let mut last_sy = f64::NAN;
            let mut pts_drawn = 0usize;
            for (k, &(rx, py, _)) in vecs.iter().enumerate() {
                let sx = cx + rx * r;
                let sy = sphere_cy + py * r;
                if k == 0 {
                    ctx.move_to(sx, sy);
                    last_sx = sx;
                    last_sy = sy;
                    pts_drawn = 1;
                } else if (sx - last_sx).abs() + (sy - last_sy).abs() >= 1.2 {
                    ctx.line_to(sx, sy);
                    last_sx = sx;
                    last_sy = sy;
                    pts_drawn += 1;
                }
            }
            if pts_drawn >= 3 {
                ctx.close_path();
                if st.show_terrain {
                    ctx.fill();
                }
                ctx.stroke();
            }
        } else {
            let start_idx = vecs.iter().position(|v| v.2 >= 0.0).unwrap_or(0);
            let n = vecs.len();
            if st.show_terrain {
                ctx.begin_path();
                let mut started = false;
                let mut last_exit: Option<(f64, f64)> = None;
                for k in 0..n {
                    let a = vecs[(start_idx + k) % n];
                    let b = vecs[(start_idx + k + 1) % n];
                    match (a.2 >= 0.0, b.2 >= 0.0) {
                        (true, true) => {
                            let sx = cx + b.0 * r;
                            let sy = sphere_cy + b.1 * r;
                            if !started {
                                ctx.move_to(sx, sy);
                                started = true;
                            } else {
                                ctx.line_to(sx, sy);
                            }
                        }
                        (true, false) => {
                            let (ix, iy) = clip_horizon(a, b);
                            let sx = cx + ix * r;
                            let sy = sphere_cy + iy * r;
                            if !started {
                                ctx.move_to(sx, sy);
                                started = true;
                            } else {
                                ctx.line_to(sx, sy);
                            }
                            last_exit = Some((ix, iy));
                        }
                        (false, true) => {
                            let (ix, iy) = clip_horizon(a, b);
                            if let Some((ex, ey)) = last_exit.take() {
                                let a0 = ey.atan2(ex);
                                let a1 = iy.atan2(ix);
                                let mut dtheta = a1 - a0;
                                while dtheta > std::f64::consts::PI {
                                    dtheta -= std::f64::consts::TAU;
                                }
                                while dtheta <= -std::f64::consts::PI {
                                    dtheta += std::f64::consts::TAU;
                                }
                                let steps = ((dtheta.abs() / 0.18).ceil() as usize).clamp(2, 20);
                                for s in 1..steps {
                                    let ang = a0 + dtheta * (s as f64 / steps as f64);
                                    ctx.line_to(cx + ang.cos() * r, sphere_cy + ang.sin() * r);
                                }
                            }
                            ctx.line_to(cx + ix * r, sphere_cy + iy * r);
                            ctx.line_to(cx + b.0 * r, sphere_cy + b.1 * r);
                        }
                        (false, false) => {}
                    }
                }
                if started {
                    ctx.close_path();
                    ctx.fill();
                }
            }
            // 해안선/국경선 스트로크: 지평선 클립 호는 그리지 않고 실제 지형 엣지만 그림
            ctx.begin_path();
            for k in 0..n {
                let a = vecs[k];
                let b = vecs[(k + 1) % n];
                let (p0, p1) = match (a.2 >= 0.0, b.2 >= 0.0) {
                    (true, true) => ((a.0, a.1), (b.0, b.1)),
                    (true, false) => ((a.0, a.1), clip_horizon(a, b)),
                    (false, true) => (clip_horizon(a, b), (b.0, b.1)),
                    (false, false) => continue,
                };
                let x0 = cx + p0.0 * r;
                let y0 = sphere_cy + p0.1 * r;
                let x1 = cx + p1.0 * r;
                let y1 = sphere_cy + p1.1 * r;
                if (x1 - x0).abs() + (y1 - y0).abs() >= 0.6 {
                    ctx.move_to(x0, y0);
                    ctx.line_to(x1, y1);
                }
            }
            ctx.stroke();
        }
    }

    // 6. 3D 입체 레이더 빔 콘 (앙각을 가지고 상공으로 방사: 탐지 > 추적 > 교전가능)
    if st.show_rings {
        for (i, n) in st.sc.nodes.iter().enumerate() {
            let Some(sec) = &n.radar else { continue };
            let (lat, lon) = n.pos.to_latlon();
            let max_km = sec.effective_range_km();
            let is_active = st.sel == Some(i);
            let is_near = st.sel.map(|s| st.links.iter().any(|l| (l.a == s && l.b == i) || (l.b == s && l.a == i))).unwrap_or(false);
            let ant_alt = 0.005 / (st.cam.zoom * 0.45).max(1.0);
            let beam_span = (0.022 + (max_km / 300.0) * 0.020) / (st.cam.zoom * 0.45).max(1.0);

            let zones = [
                (1.0, if is_active { "rgba(245,158,11,0.14)" } else { "rgba(245,158,11,0.06)" }, if is_active { "#fbbf24" } else if is_near { "rgba(251,191,36,0.85)" } else { "rgba(245,158,11,0.62)" }, if is_active { 1.3 } else { 0.85 }),
                (0.70, if is_active { "rgba(251,146,60,0.16)" } else { "rgba(251,146,60,0.07)" }, if is_active { "#fb923c" } else { "rgba(251,146,60,0.72)" }, if is_active { 1.1 } else { 0.75 }),
                (0.42, if is_active { "rgba(248,81,73,0.22)" } else { "rgba(248,81,73,0.10)" }, if is_active { "#f85149" } else { "rgba(248,81,73,0.85)" }, if is_active { 1.3 } else { 0.9 }),
            ];
            let steps = 20;

            // 6a. 지표 기준 외곽 투영선 (지면은 얇은 기준선만 표시)
            if let Some((ox, oy, _)) = project(lon, lat, 0.0, st.cam, cx, cy, r) {
                draw_beam_fan(ctx, ox, oy, lat, lon, sec.bearing_deg, sec.sweep_deg, max_km, 0.0, steps, st.cam, cx, cy, r);
                ctx.set_stroke_style_str("rgba(245, 158, 11, 0.22)");
                ctx.set_line_width(0.6);
                ctx.stroke();
            }

            // 6b. 상공 앙각 빔 하단면(최저 앙각) + 상단면(최고 앙각)
            if let Some((ax0, ay0, _)) = project(lon, lat, ant_alt, st.cam, cx, cy, r) {
                for (ratio, fill, stroke, lw) in zones {
                    let rk = max_km * ratio;
                    let alt_low = ant_alt + beam_span * 0.38 * ratio;
                    let alt_high = ant_alt + beam_span * 1.12 * ratio;

                    draw_beam_fan(ctx, ax0, ay0, lat, lon, sec.bearing_deg, sec.sweep_deg, rk, alt_low, steps, st.cam, cx, cy, r);
                    ctx.set_stroke_style_str(stroke);
                    ctx.set_line_width(lw * 0.75);
                    ctx.stroke();

                    draw_beam_fan(ctx, ax0, ay0, lat, lon, sec.bearing_deg, sec.sweep_deg, rk, alt_high, steps, st.cam, cx, cy, r);
                    ctx.set_fill_style_str(fill);
                    ctx.fill();
                    ctx.set_stroke_style_str(stroke);
                    ctx.set_line_width(lw);
                    ctx.stroke();
                }

                // 외곽 빔 수직 앙각 리브 (하단 앙각 <-> 상단 앙각)
                for edge_ang in [sec.bearing_deg - sec.sweep_deg * 0.5, sec.bearing_deg, sec.bearing_deg + sec.sweep_deg * 0.5] {
                    let (dlat, dlon) = great_circle_dest(lat, lon, max_km, edge_ang);
                    if let (Some((lx, ly, _)), Some((hx, hy, _))) = (
                        project(dlon, dlat, ant_alt + beam_span * 0.38, st.cam, cx, cy, r),
                        project(dlon, dlat, ant_alt + beam_span * 1.12, st.cam, cx, cy, r),
                    ) {
                        ctx.begin_path();
                        ctx.move_to(lx, ly);
                        ctx.line_to(hx, hy);
                        ctx.set_stroke_style_str(if is_active { "rgba(251, 191, 36, 0.70)" } else { "rgba(245, 158, 11, 0.42)" });
                        ctx.set_line_width(0.9);
                        ctx.stroke();
                    }
                }
            }
        }
    }

    ctx.restore(); // 구 클리핑 해제 -> 3D 고도 아크·항공기·마커는 지평선 위로도 입체 돌출

    // 지구 외곽 림 라인 (무채색 실버)
    ctx.begin_path();
    let _ = ctx.arc(cx, sphere_cy, r, 0.0, std::f64::consts::TAU);
    ctx.set_stroke_style_str("rgba(228, 228, 231, 0.22)");
    ctx.set_line_width(1.1);
    ctx.stroke();

    // 7. 3D 대권 궤도 연동선 (회선 상태·예비 중계·선택 채널 시각화 반영)
    if st.show_links {
        for (li, l) in st.links.iter().enumerate() {
            let (lat1, lon1) = st.sc.nodes[l.a].pos.to_latlon();
            let (lat2, lon2) = st.sc.nodes[l.b].pos.to_latlon();
            let alt1 = node_alt(st.sc.nodes[l.a].altitude_ft, st.cam.zoom);
            let alt2 = node_alt(st.sc.nodes[l.b].altitude_ft, st.cam.zoom);
            let dist_rad = haversine_km(lat1, lon1, lat2, lon2) / EARTH_KM;
            let arch_h = (dist_rad * 0.14).clamp(0.0004, 0.008) / (st.cam.zoom * 0.25).max(1.0);
            let is_icc_direct = st.sc.nodes[l.a].kind == Kind::Icc || st.sc.nodes[l.b].kind == Kind::Icc;
            let (health, is_relay) = st.link_vis.get(li).copied().unwrap_or((LinkHealth::Up, false));
            let is_sel_link = st.sel_link == Some(li);
            let is_act = is_sel_link || st.sel == Some(l.a) || st.sel == Some(l.b);
            let is_dim = (st.sel.is_some() || st.sel_link.is_some()) && !is_act;

            ctx.save();
            ctx.begin_path();
            let mut pen = false;
            let segs = 16;
            for s in 0..=segs {
                let t = s as f64 / segs as f64;
                let ilat = lat1 + (lat2 - lat1) * t;
                let ilon = lon1 + (lon2 - lon1) * t;
                let base_a = alt1 + (alt2 - alt1) * t;
                let arch = base_a + (std::f64::consts::PI * t).sin() * arch_h;
                if let Some((px, py, z)) = project(ilon, ilat, arch, st.cam, cx, cy, r) {
                    if z > 0.0 {
                        if !pen {
                            ctx.move_to(px, py);
                            pen = true;
                        } else {
                            ctx.line_to(px, py);
                        }
                    }
                }
            }
            if !is_icc_direct {
                ctx.set_stroke_style_str(if is_act { "rgba(161, 161, 170, 0.38)" } else { "rgba(161, 161, 170, 0.14)" });
                ctx.set_line_width(if is_act { 1.0 } else { 0.75 });
            } else {
                match health {
                    LinkHealth::Down => {
                        let dash = js_sys::Array::new();
                        dash.push(&4.0.into());
                        dash.push(&4.0.into());
                        let _ = ctx.set_line_dash(&dash);
                        ctx.set_stroke_style_str(if is_act { "#e05a5e" } else { "rgba(224, 90, 94, 0.72)" });
                        ctx.set_line_width(if is_sel_link { 2.4 } else { 1.5 });
                    }
                    LinkHealth::Degraded => {
                        let dash = js_sys::Array::new();
                        dash.push(&6.0.into());
                        dash.push(&3.0.into());
                        let _ = ctx.set_line_dash(&dash);
                        ctx.set_stroke_style_str(if is_act { "#e09132" } else { "rgba(224, 145, 50, 0.78)" });
                        ctx.set_line_width(if is_sel_link { 2.4 } else { 1.5 });
                    }
                    LinkHealth::Up => {
                        if is_relay {
                            let dash = js_sys::Array::new();
                            dash.push(&2.5.into());
                            dash.push(&2.5.into());
                            let _ = ctx.set_line_dash(&dash);
                            ctx.set_stroke_style_str(if is_sel_link { "#ffffff" } else { "rgba(228, 228, 231, 0.85)" });
                            ctx.set_line_width(if is_sel_link { 2.4 } else { 1.6 });
                        } else if is_sel_link {
                            ctx.set_stroke_style_str("#ffffff");
                            ctx.set_line_width(2.2);
                        } else if is_act {
                            ctx.set_stroke_style_str("#e4e4e7");
                            ctx.set_line_width(1.7);
                        } else if is_dim {
                            ctx.set_stroke_style_str("rgba(161, 161, 170, 0.14)");
                            ctx.set_line_width(0.9);
                        } else {
                            ctx.set_stroke_style_str("rgba(212, 212, 216, 0.50)");
                            ctx.set_line_width(1.2);
                        }
                    }
                }
            }
            ctx.stroke();
            ctx.restore();
        }
    }

    // 8. ICC -> ECS -> 적기 교전지시 선 + 표적 다이아몬드 조준선
    for &(ti, ei) in st.assignments {
        if let (Some(en), Some(&(tlat, tlon)), Some(trk)) = (st.sc.nodes.get(ei), st.track_pos.get(ti), st.sc.tracks.get(ti)) {
            let (elat, elon) = en.pos.to_latlon();
            let t_alt = alt_scale_for_ft(trk.altitude_ft, st.cam.zoom);
            if let (Some((x1, y1, _)), Some((x2, y2, _))) = (
                project(elon, elat, node_alt(en.altitude_ft, st.cam.zoom), st.cam, cx, cy, r),
                project(tlon, tlat, t_alt, st.cam, cx, cy, r),
            ) {
                ctx.save();
                let dash = js_sys::Array::new();
                dash.push(&5.0.into());
                dash.push(&3.5.into());
                let _ = ctx.set_line_dash(&dash);
                ctx.begin_path();
                ctx.move_to(x1, y1);
                ctx.line_to(x2, y2);
                ctx.set_stroke_style_str("#e76a6e");
                ctx.set_line_width(1.6);
                ctx.stroke();
                ctx.restore();

                // 표적 할당 조준 다이아몬드
                let d = 12.0;
                ctx.begin_path();
                ctx.move_to(x2, y2 - d);
                ctx.line_to(x2 + d, y2);
                ctx.line_to(x2, y2 + d);
                ctx.line_to(x2 - d, y2);
                ctx.close_path();
                ctx.set_stroke_style_str("#e76a6e");
                ctx.set_line_width(1.2);
                ctx.stroke();
            }
        }
    }

    // 9. 이동하는 적기 50대 (위협 우선순위 정렬: 교전권 항적이 최상단에 돌출)
    let sym_scale = ((st.cam.zoom - 0.8) / 5.0).clamp(0.45, 1.0);
    if st.show_tracks {
        let ha_img = syms.get(SYM_HA.data_uri).cloned();
        let mut order: Vec<usize> = (0..st.sc.tracks.len()).collect();
        order.sort_by_key(|&ti| {
            let is_sel = st.sel_track == Some(ti);
            let z = st.track_zones.get(ti).copied().unwrap_or(ThreatZone::Outside);
            let z_pri = match z {
                ThreatZone::Outside => 0u8,
                ThreatZone::Detect => 1,
                ThreatZone::Track => 2,
                ThreatZone::Engage => 3,
            };
            (if is_sel { 1u8 } else { 0u8 }, z_pri)
        });
        for ti in order {
            let trk = &st.sc.tracks[ti];
            let Some(&(lat, lon)) = st.track_pos.get(ti) else { continue };
            let alt = alt_scale_for_ft(trk.altitude_ft, st.cam.zoom);
            let Some((gx, gy, gz)) = project(lon, lat, 0.0, st.cam, cx, cy, r) else { continue };
            let Some((ax, ay, _)) = project(lon, lat, alt, st.cam, cx, cy, r) else { continue };
            if gz < 0.0 {
                continue;
            }
            let zone = st.track_zones.get(ti).copied().unwrap_or(ThreatZone::Outside);
            let is_sel = st.sel_track == Some(ti);
            let is_engage = zone == ThreatZone::Engage;

            // 지표 그림자 점
            ctx.begin_path();
            let _ = ctx.arc(gx, gy, 1.8 * sym_scale, 0.0, std::f64::consts::TAU);
            ctx.set_fill_style_str("rgba(248, 81, 73, 0.50)");
            ctx.fill();

            // 3D 고도 수직 스템 (지표 -> 고도)
            ctx.begin_path();
            ctx.move_to(gx, gy);
            ctx.line_to(ax, ay);
            ctx.set_stroke_style_str(if is_sel {
                "#ffffff"
            } else {
                match zone {
                    ThreatZone::Engage => "rgba(248, 81, 73, 0.95)",
                    ThreatZone::Track => "rgba(251, 146, 60, 0.78)",
                    ThreatZone::Detect => "rgba(245, 158, 11, 0.62)",
                    ThreatZone::Outside => "rgba(248, 81, 73, 0.34)",
                }
            });
            ctx.set_line_width(if is_sel || is_engage { 1.3 } else { 0.85 });
            ctx.stroke();

            // 교전권 항적 강조 외곽 링 (군집에서도 최우선 위협 식별)
            if is_engage && !is_sel {
                ctx.begin_path();
                let _ = ctx.arc(ax, ay, 10.5 * sym_scale, 0.0, std::f64::consts::TAU);
                ctx.set_stroke_style_str("rgba(224, 90, 94, 0.85)");
                ctx.set_line_width(1.2);
                ctx.stroke();
            }

            // 침로 속도 벡터
            let (nlat, nlon) = great_circle_dest(lat, lon, 26.0, trk.heading_deg);
            if let Some((vx, vy, _)) = project(nlon, nlat, alt, st.cam, cx, cy, r) {
                ctx.begin_path();
                ctx.move_to(ax, ay);
                ctx.line_to(vx, vy);
                ctx.set_stroke_style_str(if is_sel { "#ffffff" } else { "rgba(248, 81, 73, 0.78)" });
                ctx.set_line_width(1.1);
                ctx.stroke();
            }

            // MIL-STD-2525C 적기 심볼
            let is_hov = st.hovered_track == Some(ti);
            if is_hov && !is_sel {
                ctx.begin_path();
                let _ = ctx.arc(ax, ay, 11.5 * sym_scale, 0.0, std::f64::consts::TAU);
                ctx.set_stroke_style_str("rgba(255, 255, 255, 0.72)");
                ctx.set_line_width(1.2);
                ctx.stroke();
            }
            if let Some(img) = &ha_img {
                if img.complete() {
                    let sz = (if is_sel { 20.0 } else if is_engage { 16.0 } else { 13.5 }) * sym_scale;
                    let _ = ctx.draw_image_with_html_image_element_and_dw_and_dh(
                        img,
                        ax - sz * 0.5,
                        ay - sz * 0.5,
                        sz,
                        sz,
                    );
                }
            }
            if is_sel && st.cam.zoom >= 2.2 {
                let tag = format!("{} · {}k ft", trk.id, trk.altitude_ft / 1000);
                ctx.set_font("600 10px \"JetBrains Mono\", ui-monospace, Consolas, monospace");
                ctx.set_text_align("left");
                ctx.set_text_baseline("middle");
                ctx.set_line_width(3.0);
                ctx.set_stroke_style_str("#080809");
                let _ = ctx.stroke_text(&tag, ax + 13.0, ay);
                ctx.set_fill_style_str("#f5f5f7");
                let _ = ctx.fill_text(&tag, ax + 13.0, ay);
            }
        }
    }

    // 10. 아군 지휘·탐지·교전 노드 (실시간 회선 상태 동기화 + 라벨 충돌 회피)
    let mut placed_labels: Vec<(f64, f64)> = Vec::with_capacity(st.sc.nodes.len());
    for (i, n) in st.sc.nodes.iter().enumerate() {
        let (lat, lon) = n.pos.to_latlon();
        let alt = node_alt(n.altitude_ft, st.cam.zoom);
        let Some((gx, gy, gz)) = project(lon, lat, 0.0, st.cam, cx, cy, r) else { continue };
        let Some((ax, ay, _)) = project(lon, lat, alt, st.cam, cx, cy, r) else { continue };
        if gz < 0.0 {
            continue;
        }
        let is_icc = n.kind == Kind::Icc;
        let is_sel = st.sel == Some(i);
        let is_sel_link_end = st
            .sel_link
            .and_then(|li| st.links.get(li))
            .map(|l| l.a == i || l.b == i)
            .unwrap_or(false);
        let is_near = is_sel_link_end || st.sel.map(|s| st.links.iter().any(|l| (l.a == s && l.b == i) || (l.b == s && l.a == i))).unwrap_or(false);
        let is_dim = (st.sel.is_some() || st.sel_link.is_some()) && !is_sel && !is_near;
        let live_health = st.node_health.get(i).copied().flatten();
        let status = st.statuses.get(i).copied().unwrap_or(Status::Normal);

        // 지표 앵커 + 고도 스템
        ctx.begin_path();
        let _ = ctx.arc(gx, gy, 2.0 * sym_scale, 0.0, std::f64::consts::TAU);
        ctx.set_fill_style_str("rgba(161, 161, 170, 0.6)");
        ctx.fill();

        ctx.begin_path();
        ctx.move_to(gx, gy);
        ctx.line_to(ax, ay);
        ctx.set_stroke_style_str(if is_icc { "#ffffff" } else { "rgba(161, 161, 170, 0.45)" });
        ctx.set_line_width(if is_icc || n.altitude_ft.is_some() { 1.2 } else { 0.8 });
        ctx.stroke();

        // ICC 자대 상시 비콘 링 (크리스프 화이트 이중 링)
        if is_icc {
            ctx.begin_path();
            let _ = ctx.arc(ax, ay, 20.0 * sym_scale, 0.0, std::f64::consts::TAU);
            ctx.set_stroke_style_str("rgba(255, 255, 255, 0.48)");
            ctx.set_line_width(1.2);
            ctx.stroke();
        }

        // 호버 조준 링
        if st.hovered_node == Some(i) && !is_sel {
            ctx.begin_path();
            let _ = ctx.arc(ax, ay, 15.0 * sym_scale, 0.0, std::f64::consts::TAU);
            ctx.set_stroke_style_str("rgba(255, 255, 255, 0.72)");
            ctx.set_line_width(1.2);
            ctx.stroke();
        }

        // 상태/선택 외곽 원 (실시간 link_states와 완전 일치: 차단 적색, 지연 앰버, 선택 화이트)
        ctx.save();
        if is_dim {
            ctx.set_global_alpha(0.36);
        }
        ctx.begin_path();
        let _ = ctx.arc(ax, ay, (if is_sel { 13.5 } else { 10.5 }) * sym_scale, 0.0, std::f64::consts::TAU);
        ctx.set_fill_style_str("rgba(8, 8, 9, 0.78)");
        ctx.fill();
        ctx.set_stroke_style_str(if is_sel || is_sel_link_end {
            "#ffffff"
        } else if let Some(h) = live_health {
            match h {
                LinkHealth::Down => "#e05a5e",
                LinkHealth::Degraded => "#e09132",
                LinkHealth::Up => if is_near { "#d4d4d8" } else { "#63636e" },
            }
        } else if is_icc {
            "#e4e4e7"
        } else {
            match status {
                Status::Active => "#e4e4e7",
                Status::Normal => "#63636e",
                Status::Watch => "#e09132",
                Status::Standby => "#52525b",
            }
        });
        ctx.set_line_width(if is_sel || is_sel_link_end || live_health == Some(LinkHealth::Down) { 1.9 } else { 1.2 });
        ctx.stroke();

        // MIL-STD-2525C 심볼
        let sym = n.kind.symbol(&n.code);
        if let Some(img) = syms.get(sym.data_uri) {
            if img.complete() {
                let sz = 14.5 * sym_scale;
                let _ = ctx.draw_image_with_html_image_element_and_dw_and_dh(
                    img,
                    ax - sz * 0.5,
                    ay - sz * 0.5,
                    sz,
                    sz,
                );
            }
        }

        // 고대비 다크 헤일로 텍스트 라벨 + 근접 충돌 회피 (F17)
        let show_label = st.cam.zoom >= 2.0
            && (st.cam.zoom >= 8.5 || is_sel || is_sel_link_end || is_icc || !matches!(n.kind, Kind::Radar | Kind::Launcher));
        if show_label {
            let mut ly = ay + 15.5 * sym_scale;
            for _ in 0..3 {
                if placed_labels.iter().any(|&(px, py)| (px - ax).abs() < 22.0 && (py - ly).abs() < 11.0) {
                    ly += 11.0;
                } else {
                    break;
                }
            }
            placed_labels.push((ax, ly));
            ctx.set_font("700 10.5px \"JetBrains Mono\", ui-monospace, Consolas, monospace");
            ctx.set_text_align("center");
            ctx.set_text_baseline("middle");
            ctx.set_line_width(3.2);
            ctx.set_stroke_style_str("#080809");
            let _ = ctx.stroke_text(&n.code, ax, ly);
            ctx.set_fill_style_str(if live_health == Some(LinkHealth::Down) {
                "#e05a5e"
            } else if is_icc || is_sel || is_sel_link_end {
                "#ffffff"
            } else {
                "#d4d4d8"
            });
            let _ = ctx.fill_text(&n.code, ax, ly);
        }
        ctx.restore();
    }
}
