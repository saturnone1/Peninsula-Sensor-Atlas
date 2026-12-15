//! 작전통제소(ICC) 통합 연동 관제 콘솔 (3D 구형 지구본 · Palantir Gotham · FHD 1920×1080 · MIL-STD-2525C · Leptos CSR).
use leptos::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;
use wasm_bindgen::JsCast;

mod globe;
mod scenario;
mod symbols;
use globe::{
    classify_threat_geo, great_circle_dest, haversine_km, hit_test, render_globe, screen_to_latlon,
    GlobeCam, LinkHealth, RenderState, SymbolCache, ThreatZone,
};
use scenario::*;
use symbols::SYM_HA;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SidebarMode {
    Assets,
    Tracks,
    Links,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FeedTab {
    Events,
    Traffic,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TrafficFilter {
    All,
    Upper,
    Lower,
    C2,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LinkProtocol {
    Link16Jreap,
    Padil,
    FieldBus,
}

impl LinkProtocol {
    fn label(self) -> &'static str {
        match self {
            LinkProtocol::Link16Jreap => "Link-16 / JREAP",
            LinkProtocol::Padil => "PADIL",
            LinkProtocol::FieldBus => "포대 내부망",
        }
    }
    fn short(self) -> &'static str {
        match self {
            LinkProtocol::Link16Jreap => "Link-16",
            LinkProtocol::Padil => "PADIL",
            LinkProtocol::FieldBus => "BUS",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ForwardFilters {
    surveillance: bool,
    track_mgmt: bool,
    weapons_c2: bool,
    status_ppli: bool,
    loop_guard: bool,
}

impl Default for ForwardFilters {
    fn default() -> Self {
        Self {
            surveillance: true,
            track_mgmt: true,
            weapons_c2: true,
            status_ppli: true,
            loop_guard: true,
        }
    }
}

impl ForwardFilters {
    fn active_ratio(self) -> f64 {
        let mut c = 0;
        if self.surveillance { c += 3; }
        if self.track_mgmt { c += 2; }
        if self.weapons_c2 { c += 2; }
        if self.status_ppli { c += 1; }
        (c as f64) / 8.0
    }
}

#[derive(Clone, Copy, PartialEq)]
struct LinkRuntime {
    is_icc_direct: bool,
    is_upper: bool,
    peer_idx: usize,
    protocol: LinkProtocol,
    health: LinkHealth,
    is_relay: bool,
    rtt_ms: u32,
    loss_pct: f64,
    base_rate: u32,
    filters: ForwardFilters,
}

impl LinkRuntime {
    fn effective_rate(self) -> u32 {
        if self.health == LinkHealth::Down {
            return 0;
        }
        let scale = if self.health == LinkHealth::Degraded { 0.65 } else { 1.0 };
        ((self.base_rate as f64) * self.filters.active_ratio() * scale).round() as u32
    }
    fn health_label(self) -> &'static str {
        match self.health {
            LinkHealth::Up => "정상",
            LinkHealth::Degraded => "지연",
            LinkHealth::Down => "차단",
        }
    }
    fn health_class(self) -> &'static str {
        match self.health {
            LinkHealth::Up => "lh-up",
            LinkHealth::Degraded => "lh-deg",
            LinkHealth::Down => "lh-down",
        }
    }
}

#[derive(Clone, PartialEq)]
struct TrafficFrame {
    time: String,
    dir: &'static str,
    link_idx: usize,
    is_upper: bool,
    peer_code: String,
    msg_code: &'static str,
    summary: String,
    is_c2: bool,
}

fn build_link_states(sc: &Scenario, links: &[ResolvedLink]) -> Vec<LinkRuntime> {
    links
        .iter()
        .enumerate()
        .map(|(li, l)| {
            let ka = sc.nodes[l.a].kind;
            let kb = sc.nodes[l.b].kind;
            let is_icc_direct = ka == Kind::Icc || kb == Kind::Icc;
            let peer_idx = if ka == Kind::Icc { l.b } else { l.a };
            let peer_kind = sc.nodes[peer_idx].kind;
            let is_upper = is_icc_direct && matches!(peer_kind, Kind::Upper | Kind::Center | Kind::Sensor);
            let protocol = if is_upper || matches!(ka, Kind::Upper | Kind::Center | Kind::Sensor) || matches!(kb, Kind::Upper | Kind::Center | Kind::Sensor) {
                LinkProtocol::Link16Jreap
            } else if is_icc_direct {
                LinkProtocol::Padil
            } else {
                LinkProtocol::FieldBus
            };
            let is_watch = sc.nodes[l.a].status == Status::Watch || sc.nodes[l.b].status == Status::Watch;
            let health = if is_icc_direct && is_watch && protocol == LinkProtocol::Padil {
                LinkHealth::Degraded
            } else {
                LinkHealth::Up
            };
            let (base_rtt, base_rate) = match protocol {
                LinkProtocol::Link16Jreap => (8, 54),
                LinkProtocol::Padil => (11 + (li as u32 % 3) * 2, 34 + (li as u32 % 2) * 6),
                LinkProtocol::FieldBus => (6, 20),
            };
            LinkRuntime {
                is_icc_direct,
                is_upper,
                peer_idx,
                protocol,
                health,
                is_relay: false,
                rtt_ms: if health == LinkHealth::Degraded { base_rtt + 15 } else { base_rtt },
                loss_pct: if health == LinkHealth::Degraded { 1.4 } else { 0.0 },
                base_rate,
                filters: ForwardFilters::default(),
            }
        })
        .collect()
}

fn indirect_source_label(i: usize, sc: &Scenario, links: &[ResolvedLink]) -> Option<(String, Option<usize>)> {
    let n = sc.nodes.get(i)?;
    if n.kind == Kind::Icc {
        return None;
    }
    // ICC 직결 링크가 있는지 확인
    if let Some((li, _)) = links.iter().enumerate().find(|(_, l)| {
        (l.a == i && sc.nodes[l.b].kind == Kind::Icc) || (l.b == i && sc.nodes[l.a].kind == Kind::Icc)
    }) {
        return Some(("직결 회선".to_string(), Some(li)));
    }
    // 상위 간접 노드 (KA, R1~R3) -> OC 경유
    if matches!(n.kind, Kind::Upper | Kind::Center | Kind::Sensor) {
        return Some(("OC 경유 수신".to_string(), None));
    }
    // 하위 포대 자산 (M1~M3, V1~V3) -> 소속 ECS 보고
    if let Some(l) = links.iter().find(|l| l.a == i || l.b == i) {
        let parent = if l.a == i { l.b } else { l.a };
        if let Some(pn) = sc.nodes.get(parent) {
            return Some((format!("{} 보고 수신", pn.code), None));
        }
    }
    Some(("경유 수신".to_string(), None))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AssetFilter {
    All,
    Command,
    Ecs,
    Edge,
}

impl AssetFilter {
    fn matches(self, kind: Kind) -> bool {
        match self {
            AssetFilter::All => true,
            AssetFilter::Command => matches!(kind, Kind::Upper | Kind::Center | Kind::Icc),
            AssetFilter::Ecs => matches!(kind, Kind::Ecs),
            AssetFilter::Edge => matches!(kind, Kind::Sensor | Kind::Radar | Kind::Launcher),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TrackFilter {
    All,
    Engage,
    Track,
    Detect,
}

impl TrackFilter {
    fn matches(self, z: ThreatZone) -> bool {
        match self {
            TrackFilter::All => true,
            TrackFilter::Engage => z == ThreatZone::Engage,
            TrackFilter::Track => z == ThreatZone::Track,
            TrackFilter::Detect => z == ThreatZone::Detect,
        }
    }
}

fn zone_rank(z: ThreatZone) -> u8 {
    match z {
        ThreatZone::Engage => 0,
        ThreatZone::Track => 1,
        ThreatZone::Detect => 2,
        ThreatZone::Outside => 3,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ControlMode {
    Centralized,
    Decentralized,
}

impl ControlMode {
    fn label(self) -> &'static str {
        match self {
            ControlMode::Centralized => "중앙통제",
            ControlMode::Decentralized => "분산통제",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WeaponsOrder {
    Tight,
    Free,
    Hold,
}

impl WeaponsOrder {
    fn label(self) -> &'static str {
        match self {
            WeaponsOrder::Tight => "통제교전",
            WeaponsOrder::Free => "자유교전",
            WeaponsOrder::Hold => "사격금지",
        }
    }
    fn class(self) -> &'static str {
        match self {
            WeaponsOrder::Tight => "wo-tight",
            WeaponsOrder::Free => "wo-free",
            WeaponsOrder::Hold => "wo-hold",
        }
    }
}

fn link_labels(i: usize, links: &[ResolvedLink]) -> String {
    let mut seen: Vec<&str> = Vec::new();
    for l in links.iter().filter(|l| l.a == i || l.b == i) {
        if !seen.contains(&l.label.as_str()) {
            seen.push(l.label.as_str());
        }
    }
    if seen.is_empty() { "없음".to_string() } else { seen.join(" · ") }
}

fn link_count(i: usize, links: &[ResolvedLink]) -> usize {
    links.iter().filter(|l| l.a == i || l.b == i).count()
}

fn neighbors(i: usize, links: &[ResolvedLink]) -> Vec<usize> {
    let mut out = Vec::new();
    for l in links.iter() {
        let other = if l.a == i {
            Some(l.b)
        } else if l.b == i {
            Some(l.a)
        } else {
            None
        };
        if let Some(idx) = other {
            if !out.contains(&idx) {
                out.push(idx);
            }
        }
    }
    out
}

#[derive(Clone, PartialEq)]
struct LogEntry {
    node_idx: usize,
    time: String,
    text: String,
    level: &'static str,
}

fn fmt_clock(tick: u32) -> String {
    let s = 8 * 3600 + tick * 3;
    format!("{:02}:{:02}:{:02}Z", (s / 3600) % 24, (s / 60) % 60, s % 60)
}

fn next_rand(mut x: u32) -> u32 {
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    x
}

#[component]
fn App() -> impl IntoView {
    let initial_sc = Scenario::from_json(DEFAULT_SCENARIO_JSON).expect("기본 시나리오 JSON 오류");
    let init_sel = initial_sc.default_selected_index();
    let init_statuses: Vec<Status> = initial_sc.nodes.iter().map(|n| n.status).collect();
    let init_track_pos: Vec<(f64, f64)> = initial_sc.tracks.iter().map(|t| t.start.to_latlon()).collect();
    let init_links = initial_sc.resolved_links();
    let init_link_states = build_link_states(&initial_sc, &init_links);
    let init_ic_idx = init_sel.unwrap_or(0);
    let init_oc_li = init_link_states.iter().position(|x| x.is_icc_direct && x.is_upper).unwrap_or(0);
    let init_lower_lis: Vec<usize> = init_link_states
        .iter()
        .enumerate()
        .filter(|(_, x)| x.is_icc_direct && !x.is_upper)
        .map(|(idx, _)| idx)
        .collect();
    let init_e1_li = init_lower_lis.first().copied().unwrap_or(0);
    let init_e2_li = init_lower_lis.get(1).copied().unwrap_or(init_e1_li);
    let init_e3_li = init_lower_lis.get(2).copied().unwrap_or(init_e1_li);

    let scenario = RwSignal::new(initial_sc);
    let sel = RwSignal::new(init_sel);
    let sel_track = RwSignal::new(None::<usize>);
    let sel_link = RwSignal::new(None::<usize>);
    let statuses = RwSignal::new(init_statuses);
    let link_states = RwSignal::new(init_link_states);
    let tracks_pos = RwSignal::new(init_track_pos);
    let tick = RwSignal::new(0u32);
    let seed = RwSignal::new(0x9e3779b9u32);
    let log = RwSignal::new(vec![
        LogEntry {
            node_idx: init_ic_idx,
            time: "08:00:00Z".to_string(),
            text: "ICC 초기화 · 상위 1개(OC) · 하위 3개(E1~E3) 직결 회선 확립".to_string(),
            level: "st-active",
        },
        LogEntry {
            node_idx: 4,
            time: "08:00:00Z".to_string(),
            text: "OC 연동 정상 · 상위 융합 항적 수신 개시".to_string(),
            level: "st-normal",
        },
        LogEntry {
            node_idx: 6,
            time: "08:00:00Z".to_string(),
            text: "E1~E3 포대 상태 보고 수신 완료".to_string(),
            level: "st-normal",
        },
    ]);
    let traffic = RwSignal::new(vec![
        TrafficFrame {
            time: "08:00:00Z".to_string(),
            dir: "RX",
            link_idx: init_oc_li,
            is_upper: true,
            peer_code: "OC".to_string(),
            msg_code: "J3.2",
            summary: "상위 융합 항적 수신 (50건)".to_string(),
            is_c2: false,
        },
        TrafficFrame {
            time: "08:00:00Z".to_string(),
            dir: "TX",
            link_idx: init_e1_li,
            is_upper: false,
            peer_code: "E1".to_string(),
            msg_code: "J7.0",
            summary: "표적 큐잉 · 항적 동기화".to_string(),
            is_c2: false,
        },
        TrafficFrame {
            time: "08:00:00Z".to_string(),
            dir: "RX",
            link_idx: init_e2_li,
            is_upper: false,
            peer_code: "E2".to_string(),
            msg_code: "J13.2",
            summary: "포대 MFR·발사대(8) 상태 보고 (지연 주의)".to_string(),
            is_c2: false,
        },
        TrafficFrame {
            time: "08:00:00Z".to_string(),
            dir: "RX",
            link_idx: init_e3_li,
            is_upper: false,
            peer_code: "E3".to_string(),
            msg_code: "J3.6",
            summary: "포대 레이더 추적 항적 보고".to_string(),
            is_c2: false,
        },
        TrafficFrame {
            time: "08:00:00Z".to_string(),
            dir: "RX",
            link_idx: init_e1_li,
            is_upper: false,
            peer_code: "E1".to_string(),
            msg_code: "J13.2",
            summary: "포대 MFR·발사대(8) 상태 보고".to_string(),
            is_c2: false,
        },
        TrafficFrame {
            time: "08:00:00Z".to_string(),
            dir: "TX",
            link_idx: init_oc_li,
            is_upper: true,
            peer_code: "OC".to_string(),
            msg_code: "J13.2",
            summary: "대대 가용상태 요약 보고".to_string(),
            is_c2: false,
        },
    ]);

    let search = RwSignal::new(String::new());
    let sidebar_mode = RwSignal::new(SidebarMode::Assets);
    let asset_filter = RwSignal::new(AssetFilter::All);
    let track_filter = RwSignal::new(TrackFilter::All);
    let feed_tab = RwSignal::new(FeedTab::Events);
    let traffic_filter = RwSignal::new(TrafficFilter::All);
    let traffic_scope_all = RwSignal::new(false);
    let cursor_geo = RwSignal::new(None::<(f64, f64)>);
    let show_links = RwSignal::new(true);
    let show_rings = RwSignal::new(true);
    let show_tracks = RwSignal::new(true);
    let show_terrain = RwSignal::new(true);

    let scn_modal = RwSignal::new(false);
    let scn_draft = RwSignal::new(DEFAULT_SCENARIO_JSON.to_string());
    let scn_error = RwSignal::new(None::<String>);

    let cam = RwSignal::new(GlobeCam::default());
    let ctrl_mode = RwSignal::new(ControlMode::Centralized);
    let weapons_order = RwSignal::new(WeaponsOrder::Tight);
    let assignments = RwSignal::new(Vec::<(usize, usize)>::new());

    let dragging = RwSignal::new(None::<(f64, f64, f64, f64, bool, bool)>);
    let just_dragged = RwSignal::new(false);
    let hover_info = RwSignal::new(None::<(f64, f64, String, String)>);
    let hovered_node = RwSignal::new(None::<usize>);
    let hovered_track = RwSignal::new(None::<usize>);
    let last_hover_xy = Rc::new(Cell::new((-100.0f64, -100.0f64)));
    let paused = RwSignal::new(false);

    let push_cmd_log = move |text: String, level: &'static str| {
        let t = fmt_clock(tick.get_untracked());
        let ic = scenario.with_untracked(|sc| sc.default_selected_index().unwrap_or(0));
        log.update(|l| {
            l.insert(0, LogEntry { node_idx: ic, time: t, text, level });
            l.truncate(24);
        });
    };

    let set_ctrl_mode_logged = move |m: ControlMode| {
        if ctrl_mode.get_untracked() != m {
            ctrl_mode.set(m);
            push_cmd_log(format!("ICC 통제 모드 전환: {}", m.label()), "st-active");
        }
    };

    let set_weapons_logged = move |w: WeaponsOrder| {
        if weapons_order.get_untracked() != w {
            weapons_order.set(w);
            let lvl = if w == WeaponsOrder::Free { "st-watch" } else { "st-active" };
            push_cmd_log(format!("ICC 무장 통제 발령: {}", w.label()), lvl);
        }
    };

    let resolved_links = Memo::new(move |_| scenario.with(|sc| sc.resolved_links()));

    let focus_selected = move || {
        if let Some(ti) = sel_track.get_untracked() {
            if let Some((lat, lon)) = tracks_pos.with_untracked(|p| p.get(ti).copied()) {
                cam.update(|c| {
                    c.lon0 = lon;
                    c.lat0 = lat;
                    c.zoom = c.zoom.max(10.0);
                });
            }
        } else if let Some(li) = sel_link.get_untracked() {
            let links = resolved_links.get_untracked();
            if let Some(l) = links.get(li) {
                scenario.with_untracked(|sc| {
                    if let (Some(a), Some(b)) = (sc.nodes.get(l.a), sc.nodes.get(l.b)) {
                        let (la1, lo1) = a.pos.to_latlon();
                        let (la2, lo2) = b.pos.to_latlon();
                        cam.update(|c| {
                            c.lon0 = (lo1 + lo2) * 0.5;
                            c.lat0 = (la1 + la2) * 0.5;
                            c.zoom = c.zoom.max(9.0);
                        });
                    }
                });
            }
        } else if let Some(ni) = sel.get_untracked() {
            scenario.with_untracked(|sc| {
                if let Some(n) = sc.nodes.get(ni) {
                    let (lat, lon) = n.pos.to_latlon();
                    cam.update(|c| {
                        c.lon0 = lon;
                        c.lat0 = lat;
                        c.zoom = c.zoom.max(10.0);
                    });
                }
            });
        }
    };

    let size = RwSignal::new((1880.0, 1038.0));
    let left_open = RwSignal::new(true);
    let right_open = RwSignal::new(true);

    let track_zones = Memo::new(move |_| {
        let pos = tracks_pos.get();
        scenario.with(|sc| {
            pos.iter()
                .map(|&(lat, lon)| classify_threat_geo(lat, lon, sc))
                .collect::<Vec<_>>()
        })
    });

    let apply_scenario_raw = move |raw: &str| match Scenario::from_json(raw) {
        Ok(sc) => {
            let next_sel = sc.default_selected_index();
            let next_statuses: Vec<Status> = sc.nodes.iter().map(|n| n.status).collect();
            let next_tracks: Vec<(f64, f64)> = sc.tracks.iter().map(|t| t.start.to_latlon()).collect();
            let next_links = sc.resolved_links();
            let next_lstates = build_link_states(&sc, &next_links);
            let id = sc.scenario_id.clone();
            let count = sc.nodes.len();
            let t_count = sc.tracks.len();
            scenario.set(sc);
            statuses.set(next_statuses);
            link_states.set(next_lstates);
            tracks_pos.set(next_tracks);
            sel.set(next_sel);
            sel_track.set(None);
            sel_link.set(None);
            assignments.set(Vec::new());
            scn_error.set(None);
            scn_modal.set(false);
            let t = fmt_clock(tick.get_untracked());
            log.update(|l| {
                l.insert(
                    0,
                    LogEntry {
                        node_idx: next_sel.unwrap_or(0),
                        time: t,
                        text: format!("시나리오 수신 적용: {id} ({count}개 노드, 적기 {t_count}대)"),
                        level: "st-active",
                    },
                );
                l.truncate(24);
            });
        }
        Err(e) => scn_error.set(Some(e)),
    };

    let link_route_codes = move |li: usize| -> (String, String, usize) {
        let links = resolved_links.get_untracked();
        if let Some(l) = links.get(li) {
            scenario.with_untracked(|sc| {
                (
                    sc.nodes.get(l.a).map(|n| n.code.clone()).unwrap_or_default(),
                    sc.nodes.get(l.b).map(|n| n.code.clone()).unwrap_or_default(),
                    l.a,
                )
            })
        } else {
            (String::new(), String::new(), 0)
        }
    };

    let set_link_power = move |li: usize, up: bool| {
        let (ca, cb, na) = link_route_codes(li);
        link_states.update(|ls| {
            if let Some(st) = ls.get_mut(li) {
                st.health = if up { LinkHealth::Up } else { LinkHealth::Down };
                st.loss_pct = if up { 0.0 } else { 100.0 };
                if up && st.rtt_ms > 24 {
                    st.rtt_ms = 11;
                }
            }
        });
        let t = fmt_clock(tick.get_untracked());
        let txt = if up {
            format!("{ca}↔{cb} 링크 연결 복구 (UP)")
        } else {
            format!("{ca}↔{cb} 링크 수동 차단 (DOWN)")
        };
        log.update(|l| {
            l.insert(0, LogEntry { node_idx: na, time: t, text: txt, level: if up { "st-active" } else { "st-watch" } });
            l.truncate(24);
        });
    };

    let set_link_relay = move |li: usize, relay: bool| {
        let (ca, cb, na) = link_route_codes(li);
        link_states.update(|ls| {
            if let Some(st) = ls.get_mut(li) {
                st.is_relay = relay;
                if st.health == LinkHealth::Degraded && relay {
                    st.health = LinkHealth::Up;
                    st.loss_pct = 0.0;
                    st.rtt_ms = 13;
                } else if st.health == LinkHealth::Up {
                    st.rtt_ms = if relay { st.rtt_ms.saturating_add(3) } else { st.rtt_ms.saturating_sub(3).max(5) };
                }
            }
        });
        let t = fmt_clock(tick.get_untracked());
        let mode = if relay { "예비 중계(Relay)" } else { "주 회선(Primary)" };
        log.update(|l| {
            l.insert(0, LogEntry { node_idx: na, time: t, text: format!("{ca}↔{cb} 경로 전환: {mode}"), level: "st-active" });
            l.truncate(24);
        });
    };

    let test_single_link = move |li: usize| {
        let (ca, cb, na) = link_route_codes(li);
        let t = fmt_clock(tick.get_untracked());
        let info = link_states.with_untracked(|ls| ls.get(li).copied());
        if let Some(st) = info {
            let ok = st.health != LinkHealth::Down;
            let msg = if ok {
                format!("{ca}↔{cb} J0.0 Link Test 응답 정상 (RTT {}ms · 손실 {:.1}%)", st.rtt_ms, st.loss_pct)
            } else {
                format!("{ca}↔{cb} J0.0 Link Test 실패 (회선 차단 상태)")
            };
            log.update(|l| {
                l.insert(0, LogEntry { node_idx: na, time: t.clone(), text: msg, level: if ok { "st-normal" } else { "st-watch" } });
                l.truncate(24);
            });
            traffic.update(|tr| {
                tr.insert(
                    0,
                    TrafficFrame {
                        time: t,
                        dir: "TX",
                        link_idx: li,
                        is_upper: st.is_upper,
                        peer_code: scenario.with_untracked(|sc| sc.nodes.get(st.peer_idx).map(|n| n.code.clone()).unwrap_or_default()),
                        msg_code: "J0.0",
                        summary: if ok { format!("Link Test 정상 ({}ms)", st.rtt_ms) } else { "Link Test 응답 없음".to_string() },
                        is_c2: false,
                    },
                );
                tr.truncate(36);
            });
        }
    };

    let toggle_link_filter = move |li: usize, which: &'static str| {
        let (ca, cb, na) = link_route_codes(li);
        let mut enabled = false;
        let mut label = "";
        link_states.update(|ls| {
            if let Some(st) = ls.get_mut(li) {
                match which {
                    "surv" => { st.filters.surveillance = !st.filters.surveillance; enabled = st.filters.surveillance; label = "J3.2/3.6 감시·항적"; }
                    "tmgt" => { st.filters.track_mgmt = !st.filters.track_mgmt; enabled = st.filters.track_mgmt; label = "J7.0 항적 관리"; }
                    "wc2" => { st.filters.weapons_c2 = !st.filters.weapons_c2; enabled = st.filters.weapons_c2; label = "J12.0 교전·무장 협조"; }
                    "stat" => { st.filters.status_ppli = !st.filters.status_ppli; enabled = st.filters.status_ppli; label = "J2.2/13.2 PPLI·상태"; }
                    "loop" => { st.filters.loop_guard = !st.filters.loop_guard; enabled = st.filters.loop_guard; label = "루프 방지 (Loop Guard)"; }
                    _ => {}
                }
            }
        });
        let t = fmt_clock(tick.get_untracked());
        let state_str = if enabled { "허용" } else { "차단" };
        log.update(|l| {
            l.insert(0, LogEntry { node_idx: na, time: t, text: format!("{ca}↔{cb} 포워딩 필터: {label} {state_str}"), level: "st-active" });
            l.truncate(24);
        });
    };

    let assign_track_to_ecs = move |ti: usize, ecs_idx: usize| {
        assignments.update(|a| {
            a.retain(|&(t, _)| t != ti);
            a.push((ti, ecs_idx));
        });
        let t = fmt_clock(tick.get_untracked());
        let trk_id = scenario.with_untracked(|sc| sc.tracks.get(ti).map(|x| x.id.clone()).unwrap_or_default());
        let ecs_code = scenario.with_untracked(|sc| sc.nodes.get(ecs_idx).map(|x| x.code.clone()).unwrap_or_default());
        log.update(|l| {
            l.insert(0, LogEntry { node_idx: ecs_idx, time: t, text: format!("ICC → {ecs_code} 교전지시: {trk_id}"), level: "st-active" });
            l.truncate(20);
        });
    };

    let clear_track_assignment = move |ti: usize| {
        assignments.update(|a| a.retain(|&(t, _)| t != ti));
        let t = fmt_clock(tick.get_untracked());
        let trk_id = scenario.with_untracked(|sc| sc.tracks.get(ti).map(|x| x.id.clone()).unwrap_or_default());
        log.update(|l| {
            l.insert(0, LogEntry { node_idx: 5, time: t, text: format!("ICC 교전취소: {trk_id}"), level: "st-watch" });
            l.truncate(20);
        });
    };

    let auto_assign_engage = move |_| {
        let zones = track_zones.get_untracked();
        let pos = tracks_pos.get_untracked();
        scenario.with_untracked(|sc| {
            let ecs_indices: Vec<usize> = sc.nodes.iter().enumerate().filter(|(_, n)| n.kind == Kind::Ecs).map(|(i, _)| i).collect();
            if ecs_indices.is_empty() { return; }
            let mut next = Vec::new();
            for (ti, &z) in zones.iter().enumerate() {
                if z == ThreatZone::Engage {
                    let (tlat, tlon) = pos.get(ti).copied().unwrap_or((36.0, 127.0));
                    let best_ecs = ecs_indices.iter().copied().min_by(|&a, &b| {
                        let (alat, alon) = sc.nodes[a].pos.to_latlon();
                        let (blat, blon) = sc.nodes[b].pos.to_latlon();
                        let da = globe::haversine_km(tlat, tlon, alat, alon);
                        let db = globe::haversine_km(tlat, tlon, blat, blon);
                        da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                    });
                    if let Some(ei) = best_ecs {
                        next.push((ti, ei));
                    }
                }
            }
            let cnt = next.len();
            assignments.set(next);
            let t = fmt_clock(tick.get_untracked());
            log.update(|l| {
                l.insert(0, LogEntry { node_idx: 5, time: t, text: format!("ICC 자동 표적배분: 교전권 {cnt}대 할당"), level: "st-active" });
                l.truncate(20);
            });
        });
    };

    let run_link_test = move |_| {
        let t = fmt_clock(tick.get_untracked());
        let avg: u32 = scenario.with_untracked(|sc| {
            let sum: u32 = sc.nodes.iter().map(|n| n.latency_ms as u32).sum();
            sum / (sc.nodes.len().max(1) as u32)
        });
        log.update(|l| {
            l.insert(0, LogEntry { node_idx: 5, time: t, text: format!("ICC 전체 Link Test 완료 (평균 {avg}ms)"), level: "st-normal" });
            l.truncate(20);
        });
    };

    // 캔버스 리사이즈 감시
    Effect::new(move |_| {
        let Some(doc) = web_sys::window().and_then(|w| w.document()) else { return };
        let Some(el) = doc.get_element_by_id("globe-canvas") else { return };
        let r = el.get_bounding_client_rect();
        if r.width() > 0.0 && r.height() > 0.0 {
            size.set((r.width(), r.height()));
        }
        let cb = wasm_bindgen::closure::Closure::<dyn FnMut(Vec<web_sys::ResizeObserverEntry>)>::new(
            move |entries: Vec<web_sys::ResizeObserverEntry>| {
                if let Some(e) = entries.first() {
                    let r = e.content_rect();
                    if r.width() > 0.0 && r.height() > 0.0 {
                        size.set((r.width(), r.height()));
                    }
                }
            },
        );
        if let Ok(obs) = web_sys::ResizeObserver::new(cb.as_ref().unchecked_ref()) {
            let _ = obs.observe(&el);
            std::mem::forget(obs);
        }
        cb.forget();
    });

    // 3D 지구본 반응형 렌더러 (requestAnimationFrame 병합으로 드래그/줌 60fps 유지)
    let sym_cache = Rc::new(RefCell::new(SymbolCache::new()));
    let raf_pending = Rc::new(Cell::new(false));
    let sym_cache_render = sym_cache.clone();
    let raf_flag = raf_pending.clone();
    Effect::new(move |_| {
        // 모든 반응형 의존성 추적
        let _ = (
            size.get(),
            cam.get(),
            sel.get(),
            sel_track.get(),
            sel_link.get(),
            hovered_node.get(),
            hovered_track.get(),
            show_links.get(),
            show_rings.get(),
            show_tracks.get(),
            show_terrain.get(),
        );
        statuses.with(|_| {});
        link_states.with(|_| {});
        tracks_pos.with(|_| {});
        track_zones.with(|_| {});
        assignments.with(|_| {});
        resolved_links.with(|_| {});
        scenario.with(|_| {});

        if raf_flag.get() {
            return;
        }
        raf_flag.set(true);
        let flag_inner = raf_flag.clone();
        let cache_inner = sym_cache_render.clone();
        request_animation_frame(move || {
            flag_inner.set(false);
            let Some(win) = web_sys::window() else { return };
            let Some(doc) = win.document() else { return };
            let Some(el) = doc.get_element_by_id("globe-canvas") else { return };
            let Ok(canvas) = el.dyn_into::<web_sys::HtmlCanvasElement>() else { return };
            let (w, h) = size.get_untracked();
            let dpr = win.device_pixel_ratio().clamp(1.0, 2.0);
            let pw = (w * dpr).round() as u32;
            let ph = (h * dpr).round() as u32;
            if canvas.width() != pw {
                canvas.set_width(pw);
            }
            if canvas.height() != ph {
                canvas.set_height(ph);
            }
            let Ok(Some(ctx_raw)) = canvas.get_context("2d") else { return };
            let Ok(ctx) = ctx_raw.dyn_into::<web_sys::CanvasRenderingContext2d>() else { return };
            let _ = ctx.set_transform(dpr, 0.0, 0.0, dpr, 0.0, 0.0);

            let current_cam = cam.get_untracked();
            let current_sel = sel.get_untracked();
            let current_sel_trk = sel_track.get_untracked();
            let current_sel_lnk = sel_link.get_untracked();
            let hov_n = hovered_node.get_untracked();
            let hov_t = hovered_track.get_untracked();
            let sl = show_links.get_untracked();
            let sr = show_rings.get_untracked();
            let st_trk = show_tracks.get_untracked();
            let st_ter = show_terrain.get_untracked();
            let st_vec = statuses.get_untracked();
            let lvis: Vec<(LinkHealth, bool)> = link_states.with_untracked(|ls| ls.iter().map(|x| (x.health, x.is_relay)).collect());
            let tp = tracks_pos.get_untracked();
            let tz = track_zones.get_untracked();
            let asg = assignments.get_untracked();
            let links = resolved_links.get_untracked();

            scenario.with_untracked(|sc| {
                let rs = RenderState {
                    sc,
                    links: &links,
                    link_vis: &lvis,
                    node_health: &[],
                    statuses: &st_vec,
                    track_pos: &tp,
                    track_zones: &tz,
                    assignments: &asg,
                    sel: current_sel,
                    sel_track: current_sel_trk,
                    sel_link: current_sel_lnk,
                    hovered_node: hov_n,
                    hovered_track: hov_t,
                    show_links: sl,
                    show_rings: sr,
                    show_tracks: st_trk,
                    show_terrain: st_ter,
                    cam: current_cam,
                    w,
                    h,
                };
                render_globe(&ctx, &rs, &mut cache_inner.borrow_mut());
            });
        });
    });

    // 실시간 항적 이동 (대권 항법) + 상태 갱신
    Effect::new(move |_| {
        set_interval(
            move || {
                if paused.get_untracked() {
                    return;
                }
                scenario.with_untracked(|sc| {
                    tracks_pos.update(|positions| {
                        for (idx, trk) in sc.tracks.iter().enumerate() {
                            if let Some((lat, lon)) = positions.get_mut(idx) {
                                let step_km = (trk.speed_kts as f64) * 0.0008;
                                let (nlat, nlon) = great_circle_dest(*lat, *lon, step_km, trk.heading_deg);
                                if nlat < 33.2 || nlat > 44.0 || nlon < 122.0 || nlon > 134.0 {
                                    let (slat, slon) = trk.start.to_latlon();
                                    *lat = slat;
                                    *lon = slon;
                                } else {
                                    *lat = nlat;
                                    *lon = nlon;
                                }
                            }
                        }
                    });
                });
            },
            Duration::from_millis(250),
        );
        set_interval(
            move || {
                if !paused.get_untracked() {
                    tick.update(|t| *t = t.wrapping_add(1));
                }
            },
            Duration::from_millis(1000),
        );
        set_interval(
            move || {
                if paused.get_untracked() {
                    return;
                }
                let r = seed
                    .try_update(|s| {
                        let n = next_rand(*s);
                        *s = n;
                        n
                    })
                    .unwrap_or(1);

                // ICC 직결 회선(상위 OC + 하위 ECS)만 송수신 트래픽 및 상태 감시
                let direct_indices: Vec<usize> = link_states.with_untracked(|ls| {
                    ls.iter()
                        .enumerate()
                        .filter(|(_, s)| s.is_icc_direct && s.health != LinkHealth::Down)
                        .map(|(idx, _)| idx)
                        .collect()
                });
                if !direct_indices.is_empty() {
                    let li = direct_indices[((r >> 4) as usize) % direct_indices.len()];
                    // 경미한 RTT 지터 반영 (±1ms) 및 상태 동기화
                    link_states.update(|ls| {
                        if let Some(s) = ls.get_mut(li) {
                            let delta: i32 = match (r >> 2) % 3 {
                                0 => -1,
                                1 => 1,
                                _ => 0,
                            };
                            let min_rtt = if s.health == LinkHealth::Degraded { 22 } else { 7 };
                            let max_rtt = if s.health == LinkHealth::Degraded { 32 } else { 18 };
                            s.rtt_ms = ((s.rtt_ms as i32) + delta).clamp(min_rtt, max_rtt) as u32;
                        }
                    });
                    if let Some(st) = link_states.with_untracked(|ls| ls.get(li).copied()) {
                        let peer_info = scenario.with_untracked(|sc| {
                            sc.nodes.get(st.peer_idx).map(|n| (n.code.clone(), n.sw_unit.clone()))
                        });
                        let (peer_code, peer_sw) = peer_info.unwrap_or_default();
                        // 드물게 직결 회선 품질 주의/복구 이벤트 기록 (간접 자산은 절대 직결 로그 생성 안 함)
                        if (r >> 16) % 7 == 0 {
                            let peer_idx = st.peer_idx;
                            let t = tick.get_untracked();
                            let note = if st.health == LinkHealth::Degraded {
                                format!("{peer_code} ({peer_sw}) · 회선 지연 감시 ({}ms)", st.rtt_ms)
                            } else {
                                format!("{peer_code} ({peer_sw}) · 직결 회선 정상 ({}ms)", st.rtt_ms)
                            };
                            let lvl = if st.health == LinkHealth::Degraded { "st-watch" } else { "st-normal" };
                            log.update(|l| {
                                l.insert(0, LogEntry { node_idx: peer_idx, time: fmt_clock(t), text: note, level: lvl });
                                l.truncate(24);
                            });
                        }
                        let pick = (r >> 12) % 4;
                        let frame_opt = match pick {
                            0 if st.filters.surveillance => Some((
                                "RX",
                                if st.is_upper { "J3.2" } else { "J3.6" },
                                if st.is_upper {
                                    "상위 융합 항적 수신".to_string()
                                } else {
                                    "포대 레이더 추적 항적 보고".to_string()
                                },
                                false,
                            )),
                            1 if st.filters.track_mgmt => Some((
                                "TX",
                                "J7.0",
                                if st.is_upper { "항적 식별·상관 동기화".to_string() } else { "표적 큐잉 · 항적 갱신".to_string() },
                                false,
                            )),
                            2 if st.filters.weapons_c2 => Some((
                                if st.is_upper { "RX" } else { "TX" },
                                "J12.0",
                                if st.is_upper {
                                    format!("작전통제 · {}", weapons_order.get_untracked().label())
                                } else {
                                    format!("교전통제 · {} / {}", ctrl_mode.get_untracked().label(), weapons_order.get_untracked().label())
                                },
                                true,
                            )),
                            _ if st.filters.status_ppli => Some((
                                if st.is_upper { "TX" } else { "RX" },
                                if st.is_upper { "J2.2" } else { "J13.2" },
                                if st.is_upper {
                                    "대대 가용상태 · PPLI 보고".to_string()
                                } else {
                                    "포대 MFR·발사대 상태 보고".to_string()
                                },
                                false,
                            )),
                            _ => None,
                        };
                        if let Some((dir, code, summary, is_c2)) = frame_opt {
                            let t_str = fmt_clock(tick.get_untracked());
                            traffic.update(|tr| {
                                tr.insert(0, TrafficFrame {
                                    time: t_str,
                                    dir,
                                    link_idx: li,
                                    is_upper: st.is_upper,
                                    peer_code,
                                    msg_code: code,
                                    summary,
                                    is_c2,
                                });
                                tr.truncate(36);
                            });
                        }
                    }
                }
            },
            Duration::from_millis(2400),
        );
    });

    let threat_counts = move || {
        track_zones.with(|z| {
            let eng = z.iter().filter(|&&x| x == ThreatZone::Engage).count();
            let trk = z.iter().filter(|&&x| x == ThreatZone::Track).count();
            let det = z.iter().filter(|&&x| x == ThreatZone::Detect).count();
            (eng, trk, det)
        })
    };

    let filtered_nodes = move || {
        let q = search.get().trim().to_lowercase();
        let f = asset_filter.get();
        scenario.with(|sc| {
            sc.nodes
                .iter()
                .enumerate()
                .filter(|(_, n)| {
                    if !f.matches(n.kind) {
                        return false;
                    }
                    if q.is_empty() {
                        return true;
                    }
                    n.code.to_lowercase().contains(&q)
                        || n.name.to_lowercase().contains(&q)
                        || n.sw_unit.to_lowercase().contains(&q)
                        || n.kind.symbol(&n.code).sidc.to_lowercase().contains(&q)
                })
                .map(|(i, _)| i)
                .collect::<Vec<_>>()
        })
    };

    let filtered_tracks = move || {
        let q = search.get().trim().to_lowercase();
        let tf = track_filter.get();
        let zones = track_zones.get();
        let mut out = scenario.with(|sc| {
            sc.tracks
                .iter()
                .enumerate()
                .filter(|(i, trk)| {
                    let z = zones.get(*i).copied().unwrap_or(ThreatZone::Outside);
                    if !tf.matches(z) {
                        return false;
                    }
                    if q.is_empty() {
                        return true;
                    }
                    trk.id.to_lowercase().contains(&q)
                        || trk.callsign.to_lowercase().contains(&q)
                        || trk.track_type.to_lowercase().contains(&q)
                })
                .map(|(i, _)| i)
                .collect::<Vec<_>>()
        });
        out.sort_by_key(|&i| (zone_rank(zones.get(i).copied().unwrap_or(ThreatZone::Outside)), i));
        out
    };

    let filtered_links = move || {
        let q = search.get().trim().to_lowercase();
        let lstates = link_states.get();
        scenario.with(|sc| {
            lstates
                .iter()
                .enumerate()
                .filter(|(_, st)| {
                    if !st.is_icc_direct {
                        return false;
                    }
                    if q.is_empty() {
                        return true;
                    }
                    let peer = sc.nodes.get(st.peer_idx);
                    st.protocol.label().to_lowercase().contains(&q)
                        || peer.map(|n| n.code.to_lowercase().contains(&q) || n.name.to_lowercase().contains(&q)).unwrap_or(false)
                })
                .map(|(li, _)| li)
                .collect::<Vec<_>>()
        })
    };

    let hit_at_event = move |ev: &web_sys::MouseEvent| -> Option<(f64, f64, Option<usize>, Option<usize>)> {
        let el = ev.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok())?;
        let rect = el.get_bounding_client_rect();
        let mx = ev.client_x() as f64 - rect.left();
        let my = ev.client_y() as f64 - rect.top();
        let (w, h) = size.get_untracked();
        let c = cam.get_untracked();
        let tp = tracks_pos.get_untracked();
        let st_trk = show_tracks.get_untracked();
        let (n_hit, t_hit, _) = scenario.with_untracked(|sc| {
            hit_test(mx, my, sc, &[], &tp, c, w, h, st_trk, false)
        });
        Some((mx, my, n_hit, t_hit))
    };

    let focus_icc = move || {
        let idx = scenario.with_untracked(|sc| sc.default_selected_index());
        sel_track.set(None);
        sel_link.set(None);
        sel.set(idx);
        focus_selected();
    };

    let open_tracks_with = move |tf: TrackFilter| {
        left_open.set(true);
        sidebar_mode.set(SidebarMode::Tracks);
        track_filter.set(tf);
    };

    let open_links_manager = move || {
        left_open.set(true);
        sidebar_mode.set(SidebarMode::Links);
    };

    let render_node_row = move |i: usize, sc: &Scenario| {
        let n = &sc.nodes[i];
        let sym = n.kind.symbol(&n.code);
        let is_sel = move || sel.get() == Some(i);
        let is_icc = n.kind == Kind::Icc;
        let ls_snap = resolved_links.get_untracked();
        let direct_li = link_states.with_untracked(|ls| {
            ls.iter().position(|x| x.is_icc_direct && x.peer_idx == i)
        });
        let carrier_li = if direct_li.is_some() {
            direct_li
        } else if matches!(n.kind, Kind::Upper | Kind::Center | Kind::Sensor) {
            link_states.with_untracked(|ls| ls.iter().position(|x| x.is_icc_direct && x.is_upper))
        } else if let Some(l) = ls_snap.iter().find(|l| l.a == i || l.b == i) {
            let parent = if l.a == i { l.b } else { l.a };
            link_states.with_untracked(|ls| ls.iter().position(|x| x.is_icc_direct && x.peer_idx == parent))
        } else {
            None
        };
        let indirect_tag: Option<String> = if is_icc || direct_li.is_some() {
            None
        } else if matches!(n.kind, Kind::Upper | Kind::Center | Kind::Sensor) {
            Some("OC 경유".to_string())
        } else if let Some(l) = ls_snap.iter().find(|l| l.a == i || l.b == i) {
            let parent = if l.a == i { l.b } else { l.a };
            sc.nodes.get(parent).map(|pn| format!("{} 보고", pn.code))
        } else {
            Some("경유".to_string())
        };
        let sub_text = if n.kind == Kind::Ecs {
            format!("{} · {} · LCH≤8", n.code, n.sw_unit)
        } else {
            format!("{} · {}", n.code, n.sw_unit)
        };
        view! {
            <button class="entity-row" class:active=is_sel class:icc-row=is_icc
                on:click=move |_| { sel_track.set(None); sel_link.set(None); sel.update(|s| *s = if *s == Some(i) { None } else { Some(i) }); }
                on:dblclick=move |_| { sel_track.set(None); sel_link.set(None); sel.set(Some(i)); focus_selected(); }>
                <span class="er-sym-wrap">
                    <img class="er-sym" src=sym.data_uri alt=""/>
                </span>
                <div class="er-main">
                    <span class="er-name">{n.name.clone()}</span>
                    <span class="er-sub">{sub_text}</span>
                </div>
                <span class="er-lat">{move || {
                    if is_icc {
                        "기준".to_string()
                    } else if let Some(dli) = direct_li {
                        link_states.with(|ls| match ls.get(dli) {
                            Some(s) if s.health == LinkHealth::Down => "차단".to_string(),
                            Some(s) => format!("{}ms", s.rtt_ms),
                            None => String::new(),
                        })
                    } else {
                        indirect_tag.clone().unwrap_or_default()
                    }
                }}</span>
                <span class=move || {
                    if is_icc {
                        "er-dot st-active".to_string()
                    } else if let Some(cli) = carrier_li {
                        let cls = link_states.with(|ls| match ls.get(cli).map(|s| s.health) {
                            Some(LinkHealth::Down) => "st-down",
                            Some(LinkHealth::Degraded) => "st-watch",
                            _ => "st-normal",
                        });
                        format!("er-dot {cls}")
                    } else {
                        format!("er-dot {}", statuses.with(|s| s.get(i).copied().unwrap_or(Status::Normal).class()))
                    }
                }></span>
            </button>
        }
    };

    // Keep the displayed feed stable while the reader is navigating rows.
    // Data continues to arrive. Releasing focus shows the latest snapshot.
    let feed_focused = RwSignal::new(false);
    let feed_pinned = RwSignal::new(false);
    let feed_held = Memo::new(move |_| feed_pinned.get() || feed_focused.get());
    let visible_log = Memo::new(move |prev: Option<&Vec<LogEntry>>| {
        if feed_held.get() {
            if let Some(rows) = prev { return rows.clone(); }
        }
        log.get()
    });
    let visible_traffic = Memo::new(move |prev: Option<&Vec<TrafficFrame>>| {
        if feed_held.get() {
            if let Some(rows) = prev { return rows.clone(); }
        }
        traffic.get()
    });
    let release_feed = move |_: web_sys::FocusEvent| request_animation_frame(move || {
        let inside = document().active_element()
            .and_then(|el| el.closest(".log-list, .traffic-list").ok().flatten()).is_some();
        feed_focused.set(inside);
    });
    let blur = window_event_listener(leptos::ev::blur, move |_| {
        dragging.set(None);
        hover_info.set(None);
    });
    on_cleanup(move || blur.remove());

    let search_scope = move || match sidebar_mode.get() {
        SidebarMode::Assets => "제대명, 코드, 소프트웨어 이름, 심볼 코드",
        SidebarMode::Tracks => "항적 ID, 호출부호, 기종",
        SidebarMode::Links => "이름, 코드, 프로토콜",
    };
    let empty_message = move || {
        let filtered = match sidebar_mode.get() {
            SidebarMode::Assets => asset_filter.get() != AssetFilter::All,
            SidebarMode::Tracks => track_filter.get() != TrackFilter::All,
            SidebarMode::Links => false,
        };
        match (filtered, search.with(|q| !q.trim().is_empty())) {
            (true, true) => "현재 필터에서 검색어와 일치하는 결과가 없습니다.",
            (true, false) => "현재 필터에 해당하는 항목이 없습니다.",
            (false, true) => "검색어와 일치하는 결과가 없습니다.",
            (false, false) => "표시할 항목이 없습니다.",
        }
    };
    // Announce only changes in the result count, never periodic list refreshes.
    let search_count = Memo::new(move |_| {
        let mode = sidebar_mode.get();
        let filtered = match mode {
            SidebarMode::Assets => asset_filter.get() != AssetFilter::All,
            SidebarMode::Tracks => track_filter.get() != TrackFilter::All,
            SidebarMode::Links => false,
        };
        if !filtered && search.with(|q| q.trim().is_empty()) { return None; }
        Some(match mode {
            SidebarMode::Assets => filtered_nodes().len(),
            SidebarMode::Tracks => filtered_tracks().len(),
            SidebarMode::Links => filtered_links().len(),
        })
    });
    let focus_search = move || {
        left_open.set(true);
        request_animation_frame(move || {
            if let Some(input) = document().get_element_by_id("entity-search")
                .and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok())
            {
                let _ = input.focus();
            }
        });
    };
    let help_open = RwSignal::new(false);
    let header_expanded = RwSignal::new(false);
    const SHORTCUT_PREF: &str = "atlas.single-key-shortcuts";
    let single_keys = RwSignal::new(
        window().local_storage().ok().flatten()
            .and_then(|store| store.get_item(SHORTCUT_PREF).ok().flatten())
            .as_deref() != Some("off"),
    );
    let save_failed = RwSignal::new(false);
    let save_notice = RwSignal::new("");
    let save_shortcuts = move |enabled: bool| {
        let retry = save_failed.get_untracked();
        let saved = window().local_storage().ok().flatten()
            .and_then(|store| store.set_item(SHORTCUT_PREF, if enabled { "on" } else { "off" }).ok())
            .is_some();
        save_failed.set(!saved);
        save_notice.set(match (saved, retry) {
            (false, false) => "현재 화면에만 적용했습니다. 브라우저에서 이 사이트의 데이터 저장을 허용한 뒤 다시 시도하세요.",
            (false, true) => "아직 저장할 수 없습니다. 설정은 이 화면을 새로고침할 때까지 유지됩니다.",
            (true, true) => "단축키 설정을 저장했습니다.",
            (true, false) => "",
        });
        saved
    };
    Effect::new(move |_| {
        for (id, visible) in [("editor", scn_modal.get()), ("shortcuts", help_open.get())] {
            if let Some(dialog) = document().get_element_by_id(id)
                .and_then(|el| el.dyn_into::<web_sys::HtmlDialogElement>().ok())
            {
                if visible && !dialog.open() {
                    let _ = dialog.show_modal();
                } else if !visible && dialog.open() {
                    dialog.close();
                }
            }
        }
    });
    // Keep Tab inside the dialog even in browsers that cycle through browser chrome.
    let cycle_dialog = move |ev: web_sys::KeyboardEvent| {
        if ev.key() != "Tab" { return; }
        let Some(dialog) = document().query_selector("dialog[open]").ok().flatten() else { return };
        let Some(first) = dialog.query_selector(".fp-head button").ok().flatten() else { return };
        let last = dialog.query_selector(".scn-actions button:last-child, #retry-shortcuts").ok().flatten()
            .or_else(|| dialog.query_selector("#single-keys").ok().flatten())
            .unwrap_or_else(|| first.clone());
        let (edge, target) = if ev.shift_key() { (first, last) } else { (last, first) };
        if document().active_element() == Some(edge) {
            ev.prevent_default();
            if let Ok(button) = target.dyn_into::<web_sys::HtmlElement>() {
                let _ = button.focus();
            }
        }
    };
    let keys = window_event_listener(leptos::ev::keydown, move |ev| {
        if ev.default_prevented() || ev.is_composing() || ev.alt_key()
            || scn_modal.get_untracked() || help_open.get_untracked() { return; }
        let Some(el) = ev.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) else { return };
        let key = ev.key();
        if ev.ctrl_key() || ev.meta_key() {
            if key.eq_ignore_ascii_case("k") && !ev.shift_key() {
                ev.prevent_default();
                focus_search();
            }
            return;
        }
        if el.id() == "entity-search" && key == "Escape" {
            search.set(String::new());
            return;
        }
        if matches!(el.tag_name().as_str(), "INPUT" | "TEXTAREA" | "SELECT")
            || el.has_attribute("contenteditable") { return; }
        if el.get_attribute("role").as_deref() == Some("tab") {
            let next = match key.as_str() {
                "ArrowRight" => el.next_element_sibling().or_else(|| el.parent_element()?.first_element_child()),
                "ArrowLeft" => el.previous_element_sibling().or_else(|| el.parent_element()?.last_element_child()),
                "Home" => el.parent_element().and_then(|p| p.first_element_child()),
                "End" => el.parent_element().and_then(|p| p.last_element_child()),
                _ => None,
            };
            if let Some(tab) = next.and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok()) {
                ev.prevent_default();
                tab.click();
                let _ = tab.focus();
                return;
            }
        }
        if !single_keys.get_untracked() && key.chars().count() == 1 {
            return;
        }
        match key.as_str() {
            "/" => { ev.prevent_default(); focus_search(); }
            "?" => { ev.prevent_default(); help_open.set(true); }
            "Escape" => { sel.set(None); sel_track.set(None); sel_link.set(None); }
            " " if matches!(el.tag_name().as_str(), "BODY" | "HTML") || el.class_name() == "bp-app" => {
                ev.prevent_default();
                if !ev.repeat() { paused.update(|p| *p = !*p); }
            }
            _ if el.tag_name() == "BODY" || el.has_attribute("tabindex") && el.class_name() == "bp-app" => match key.as_str() {
                    "1" => cam.set(GlobeCam { lon0: 127.6, lat0: 36.8, zoom: 6.2, tilt: 0.0, heading: 0.0 }),
                    "2" => cam.set(GlobeCam::default()),
                    "3" => cam.set(GlobeCam { lon0: 127.5, lat0: 36.2, zoom: 14.0, tilt: 48.0, heading: 0.0 }),
                    "4" => cam.set(GlobeCam { lon0: 127.6, lat0: 32.0, zoom: 1.0, tilt: 0.0, heading: 0.0 }),
                    "+" | "=" => cam.update(|c| c.zoom = (c.zoom * 1.25).min(30.0)),
                    "-" => cam.update(|c| c.zoom = (c.zoom / 1.25).max(0.85)),
                    _ => {}
                },
            _ => {}
        }
    });
    on_cleanup(move || keys.remove());

    view! {
        <div class="bp-app" tabindex="-1">
            <dialog id="shortcuts" class="scn-modal help" aria-labelledby="help-title"
                on:keydown=cycle_dialog on:cancel=move |_: web_sys::Event| help_open.set(false)>
                <div class="fp-head"><h2 id="help-title">"키보드 단축키"</h2>
                    <button class="bp-btn" on:click=move |_| help_open.set(false)>"닫기"</button>
                </div>
                <label class="key-preference">
                    <input id="single-keys" type="checkbox" prop:checked=move || single_keys.get()
                        aria-describedby="key-preference-hint"
                        on:change=move |ev| {
                            let enabled = event_target_checked(&ev);
                            single_keys.set(enabled);
                            save_shortcuts(enabled);
                        }/>
                    "한 글자 단축키 사용"
                </label>
                <p id="key-preference-hint">"꺼도 Ctrl/⌘ + K와 버튼 조작은 유지됩니다."</p>
                <p>"한글 조합 중이거나 대화상자가 열려 있으면 전역 단축키가 작동하지 않습니다."</p>
                <p role="status" class="save-notice">{move || save_notice.get()}</p>
                <Show when=move || save_failed.get()>
                    <button id="retry-shortcuts" class="bp-btn" on:click=move |_| {
                        if save_shortcuts(single_keys.get_untracked()) {
                            if let Some(input) = document().get_element_by_id("single-keys")
                                .and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok())
                            {
                                let _ = input.focus();
                            }
                        }
                    }>"저장 다시 시도"</button>
                </Show>
                <dl>
                    <dt>"Ctrl/⌘ + K"</dt><dd>"검색창으로 이동"</dd>
                    <dt>"← · →"</dt><dd>"탭에서 이전·다음 탭으로"</dd>
                    <dt>"Home · End"</dt><dd>"탭에서 첫 탭·마지막 탭으로"</dd>
                    <dt>"Space"</dt><dd>"선택한 버튼 누르기"</dd>
                    <dt>"Esc"</dt><dd>"창 닫기 · 검색창에서는 검색어 지우기"</dd>
                    <Show when=move || single_keys.get()>
                        <dt>"/ · ?"</dt><dd>"/는 검색, ?는 도움말 열기. 입력란에서는 문자로 입력"</dd>
                    </Show>
                </dl>
                <Show when=move || single_keys.get()>
                    <h3>"이 창을 닫고 화면 위쪽의 빈 곳을 클릭하세요"</h3>
                    <p>"버튼과 입력란에서는 아래 키가 원래대로 동작합니다."</p>
                    <dl>
                        <dt>"Space"</dt><dd>"일시정지 또는 재개"</dd>
                        <dt>"1 · 2 · 3 · 4"</dt><dd>"보기 전환"</dd>
                        <dt>"+ 또는 ="</dt><dd>"확대"</dd>
                        <dt>"−"</dt><dd>"축소"</dd>
                    </dl>
                </Show>
            </dialog>
            <header class="bp-topbar" class:expanded=move || header_expanded.get()>
                <div class="bp-top-left">
                    <div class="bp-brand" title="ICC 작전통제소 통합 연동 관제" aria-label="ICC 작전통제소">
                        <svg class="bp-emblem" viewBox="0 0 18 18" fill="none" stroke="currentColor" stroke-width="1.4" aria-hidden="true">
                            <circle cx="9" cy="9" r="6.5"/>
                            <path d="M9 2.5v13M2.5 9h13"/>
                            <circle cx="9" cy="9" r="2.2" fill="currentColor" stroke="none"/>
                        </svg>
                    </div>
                    <div class="bp-ws-tab">
                        <span class="bp-app-name">"ICC"</span>
                        <h1 class="bp-title">"작전통제소 통합 연동 관제"</h1>
                        <span class="bp-ws-code">{move || scenario.with(|sc| sc.scenario_id.clone())}</span>
                    </div>
                    <span class="bp-vdiv"></span>
                    <div class="bp-cmd-strip" aria-label="신속 통제 전환">
                        <button class="bp-cmd-chip" title="클릭하여 중앙/분산 통제 모드 전환"
                            on:click=move |_| {
                                let next = if ctrl_mode.get_untracked() == ControlMode::Centralized { ControlMode::Decentralized } else { ControlMode::Centralized };
                                set_ctrl_mode_logged(next);
                            }>
                            <span class="lbl">"통제"</span>
                            <b class="info">{move || ctrl_mode.get().label()}</b>
                        </button>
                        <button class="bp-cmd-chip" title="클릭하여 무장 통제 단계 전환"
                            on:click=move |_| {
                                let next = match weapons_order.get_untracked() {
                                    WeaponsOrder::Tight => WeaponsOrder::Free,
                                    WeaponsOrder::Free => WeaponsOrder::Hold,
                                    WeaponsOrder::Hold => WeaponsOrder::Tight,
                                };
                                set_weapons_logged(next);
                            }>
                            <span class="lbl">"무장"</span>
                            <b class=move || weapons_order.get().class()>{move || weapons_order.get().label()}</b>
                        </button>
                    </div>
                    <span class="bp-vdiv"></span>
                    <button class="bp-btn mobile-help" aria-haspopup="dialog" aria-controls="shortcuts"
                        on:click=move |_| help_open.set(true)>"단축키"</button>
                    <button class="bp-btn header-toggle" aria-expanded=move || header_expanded.get().to_string()
                        aria-controls="header-summary header-tools"
                        on:click=move |_| header_expanded.update(|open| *open = !*open)>
                        {move || if header_expanded.get() { "접기" } else { "더보기" }}
                        <svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.5"><path d="M2 4l4 4 4-4"/></svg>
                    </button>
                    <div class="bp-threat-strip" id="header-summary" aria-label="위협 구역별 항적 수">
                        <button class="bp-th-btn danger"
                            class:active=move || sidebar_mode.get() == SidebarMode::Tracks && track_filter.get() == TrackFilter::Engage
                            title="교전권 항적 필터링" on:click=move |_| open_tracks_with(TrackFilter::Engage)>
                            <i class="sdot danger"></i>
                            <span>"교전"</span>
                            <b>{move || threat_counts().0}</b>
                        </button>
                        <button class="bp-th-btn warn"
                            class:active=move || sidebar_mode.get() == SidebarMode::Tracks && track_filter.get() == TrackFilter::Track
                            title="추적권 항적 필터링" on:click=move |_| open_tracks_with(TrackFilter::Track)>
                            <i class="sdot warn"></i>
                            <span>"추적"</span>
                            <b>{move || threat_counts().1}</b>
                        </button>
                        <button class="bp-th-btn info"
                            class:active=move || sidebar_mode.get() == SidebarMode::Tracks && track_filter.get() == TrackFilter::Detect
                            title="탐지권 항적 필터링" on:click=move |_| open_tracks_with(TrackFilter::Detect)>
                            <i class="sdot info"></i>
                            <span>"탐지"</span>
                            <b>{move || threat_counts().2}</b>
                        </button>
                    </div>
                </div>
                <div class="bp-top-right" id="header-tools">
                    <button class="bp-btn" aria-label="키보드 단축키" aria-haspopup="dialog" aria-controls="shortcuts"
                        title=move || if single_keys.get() { "키보드 단축키 (?)" } else { "키보드 단축키" }
                        on:click=move |_| help_open.set(true)>"단축키"</button>
                    <button class="bp-link-stat"
                        class:active=move || sidebar_mode.get() == SidebarMode::Links
                        title="ICC 직결 연동 회선 관리 (상위 OC 1 · 하위 ECS 3)"
                        on:click=move |_| open_links_manager()>
                        <i class=move || link_states.with(|ls| {
                            if ls.iter().any(|x| x.is_icc_direct && x.health == LinkHealth::Down) {
                                "sdot danger"
                            } else if ls.iter().any(|x| x.is_icc_direct && x.health == LinkHealth::Degraded) {
                                "sdot warn"
                            } else {
                                "sdot ok"
                            }
                        })></i>
                        <span>"직결"</span>
                        <b>{move || link_states.with(|ls| {
                            let tot = ls.iter().filter(|x| x.is_icc_direct).count();
                            let up = ls.iter().filter(|x| x.is_icc_direct && x.health != LinkHealth::Down).count();
                            format!("{up}/{tot}")
                        })}</b>
                    </button>
                    <button class="bp-btn" title="시나리오 JSON 수신 및 편집"
                        aria-haspopup="dialog" aria-controls="editor"
                        on:click=move |_| {
                            scn_error.set(None);
                            scn_modal.update(|v| *v = !*v);
                        }>
                        <svg viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.3" aria-hidden="true">
                            <path d="M4.5 2.5C3.5 2.5 3.5 3.8 3.5 5S2.2 7 2.2 7s1.3.8 1.3 2 0 2.5 1 2.5M9.5 2.5c1 0 1 1.3 1 2.5s1.3 2 1.3 2-1.3.8-1.3 2 0 2.5-1 2.5"/>
                        </svg>
                        <span>"시나리오"</span>
                    </button>
                    <span class="bp-clock" aria-label="작전 시각">
                        <i class="live-dot" class:paused=move || paused.get()></i>
                        {move || format!("{}  {}", if paused.get() { "일시정지됨" } else { "SIM 3×" }, fmt_clock(tick.get()))}
                    </span>
                    <button class="bp-btn icon-text" title="갱신 일시정지/재개" aria-pressed=move || paused.get().to_string()
                        on:click=move |_| paused.update(|p| *p = !*p)>
                        {move || if paused.get() {
                            view! {
                                <svg viewBox="0 0 14 14" fill="currentColor" aria-hidden="true"><path d="M4 2.8l7.5 4.2L4 11.2V2.8z"/></svg>
                                <span>"재개"</span>
                            }.into_any()
                        } else {
                            view! {
                                <svg viewBox="0 0 14 14" fill="currentColor" aria-hidden="true"><rect x="3.5" y="2.8" width="2.4" height="8.4" rx="0.5"/><rect x="8.1" y="2.8" width="2.4" height="8.4" rx="0.5"/></svg>
                                <span>"일시정지"</span>
                            }.into_any()
                        }}
                    </button>
                </div>
            </header>

            <main class="bp-workspace">
                <nav class="bp-rail" aria-label="작업 공간 제어">
                    <button class="rail-btn" aria-expanded=move || left_open.get().to_string() class:on=move || left_open.get() title="목록 패널 열기/닫기" aria-label="목록 패널"
                        on:click=move |_| left_open.update(|v| *v = !*v)>
                        <span>"목록"</span>
                        <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35"><rect x="2" y="2.5" width="4.8" height="11" rx="0.8"/><path d="M9.5 4.2h4.5M9.5 8h4.5M9.5 11.8h4.5"/></svg>
                    </button>
                    <button class="rail-btn" aria-expanded=move || right_open.get().to_string() class:on=move || right_open.get() title="상세 패널 열기/닫기" aria-label="상세 패널"
                        on:click=move |_| right_open.update(|v| *v = !*v)>
                        <span>"상세"</span>
                        <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35"><rect x="9.2" y="2.5" width="4.8" height="11" rx="0.8"/><path d="M2 4.2h4.5M2 8h4.5M2 11.8h4.5"/></svg>
                    </button>
                    <span class="rail-div"></span>
                    <button class="rail-btn" title="자대 ICC 작전통제소로 초점 이동" aria-label="ICC 초점"
                        on:click=move |_| focus_icc()>
                        <span>"초점"</span>
                        <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35"><circle cx="8" cy="8" r="4.5"/><path d="M8 1.5v2.2M8 12.3v2.2M1.5 8h2.2M12.3 8h2.2"/></svg>
                    </button>
                    <button class="rail-btn" class:on=move || sidebar_mode.get() == SidebarMode::Tracks title="적성 항적 목록" aria-label="적성 항적 목록"
                        on:click=move |_| { left_open.set(true); sidebar_mode.set(SidebarMode::Tracks); }>
                        <span>"항적"</span>
                        <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35"><path d="M8 2l5.5 6L8 14 2.5 8Z"/><circle cx="8" cy="8" r="1.3" fill="currentColor"/></svg>
                    </button>
                    <button class="rail-btn" class:on=move || sidebar_mode.get() == SidebarMode::Links title="데이터링크 연동망 관리" aria-label="연동망 관리"
                        on:click=move |_| open_links_manager()>
                        <span>"연동"</span>
                        <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.35"><circle cx="3.5" cy="12" r="1.8"/><circle cx="12.5" cy="4" r="1.8"/><path d="M5 10.5C7 6.5 9 9.5 11 5.5"/></svg>
                    </button>
                </nav>

                <Show when=move || left_open.get()>
                    <aside class="bp-drawer bp-left" aria-label="연동 대상, 적기 항적 및 데이터링크">
                        <div class="mode-tabs" role="tablist" aria-label="목록 종류">
                            <button class="mtab" role="tab" id="tab-assets" aria-controls="list-panel"
                                aria-selected=move || (sidebar_mode.get() == SidebarMode::Assets).to_string()
                                tabindex=move || if sidebar_mode.get() == SidebarMode::Assets { "0" } else { "-1" }
                                class:active=move || sidebar_mode.get() == SidebarMode::Assets
                                on:click=move |_| sidebar_mode.set(SidebarMode::Assets)>
                                <span>"자산"</span>
                                <b>{move || scenario.with(|sc| sc.nodes.len())}</b>
                            </button>
                            <button class="mtab" role="tab" id="tab-tracks" aria-controls="list-panel"
                                aria-selected=move || (sidebar_mode.get() == SidebarMode::Tracks).to_string()
                                tabindex=move || if sidebar_mode.get() == SidebarMode::Tracks { "0" } else { "-1" }
                                class:active=move || sidebar_mode.get() == SidebarMode::Tracks
                                on:click=move |_| sidebar_mode.set(SidebarMode::Tracks)>
                                <span>"항적"</span>
                                <b class="danger">{move || scenario.with(|sc| sc.tracks.len())}</b>
                            </button>
                            <button class="mtab" role="tab" id="tab-links" aria-controls="list-panel"
                                aria-selected=move || (sidebar_mode.get() == SidebarMode::Links).to_string()
                                tabindex=move || if sidebar_mode.get() == SidebarMode::Links { "0" } else { "-1" }
                                class:active=move || sidebar_mode.get() == SidebarMode::Links
                                on:click=move |_| sidebar_mode.set(SidebarMode::Links)>
                                <span>"연동"</span>
                                <b class="info">{move || link_states.with(|ls| ls.iter().filter(|x| x.is_icc_direct).count())}</b>
                            </button>
                        </div>

                        <div class="tab-content" id="list-panel" role="tabpanel"
                            aria-labelledby=move || match sidebar_mode.get() {
                                SidebarMode::Assets => "tab-assets",
                                SidebarMode::Tracks => "tab-tracks",
                                SidebarMode::Links => "tab-links",
                            }>
                            <div class="search-box">
                                <svg class="search-ico" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" aria-hidden="true">
                                    <circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5L14 14"/>
                                </svg>
                                <input id="entity-search" type="text" aria-label="목록 검색" aria-describedby="search-scope"
                                    on:focus=move |_| {
                                        if window().inner_width().ok().and_then(|v| v.as_f64()).is_some_and(|w| w <= 1024.0) {
                                            if let Some(tabs) = document().query_selector(".mode-tabs").ok().flatten() {
                                                tabs.scroll_into_view();
                                            }
                                        }
                                    }
                                    placeholder=move || if single_keys.get() { "목록 검색 (/)" } else { "목록 검색" }
                                    prop:value=move || search.get()
                                    on:input=move |ev| search.set(event_target_value(&ev))/>
                                <Show when=move || !search.get().is_empty()>
                                    <button class="search-clear" title="검색어 지우기" aria-label="검색어 지우기" on:click=move |_| {search.set(String::new()); focus_search();}>"×"</button>
                                </Show>
                            </div>

                            <div id="search-scope" class="search-scope">
                                "검색 범위 · "{search_scope}
                                <Show when=move || search.with(|q| !q.trim().is_empty())>
                                    <span>"탭을 바꿔도 검색어는 유지됩니다."</span>
                                </Show>
                            </div>

                        {move || match sidebar_mode.get() {
                            SidebarMode::Tracks => view! {
                                <div class="sub-filters" role="group" aria-label="위협 구역 필터">
                                    <button class="sf-btn" class:active=move || track_filter.get() == TrackFilter::All aria-pressed=move || (track_filter.get() == TrackFilter::All).to_string() on:click=move |_| track_filter.set(TrackFilter::All)>"전체"</button>
                                    <button class="sf-btn danger" class:active=move || track_filter.get() == TrackFilter::Engage aria-pressed=move || (track_filter.get() == TrackFilter::Engage).to_string() on:click=move |_| track_filter.set(TrackFilter::Engage)>"교전권"</button>
                                    <button class="sf-btn warn" class:active=move || track_filter.get() == TrackFilter::Track aria-pressed=move || (track_filter.get() == TrackFilter::Track).to_string() on:click=move |_| track_filter.set(TrackFilter::Track)>"추적권"</button>
                                    <button class="sf-btn info" class:active=move || track_filter.get() == TrackFilter::Detect aria-pressed=move || (track_filter.get() == TrackFilter::Detect).to_string() on:click=move |_| track_filter.set(TrackFilter::Detect)>"탐지권"</button>
                                </div>
                            }.into_any(),
                            SidebarMode::Links => view! { <div></div> }.into_any(),
                            SidebarMode::Assets => view! {
                                <div class="sub-filters" role="group" aria-label="자산 구분 필터">
                                    <button class="sf-btn" class:active=move || asset_filter.get() == AssetFilter::All aria-pressed=move || (asset_filter.get() == AssetFilter::All).to_string() on:click=move |_| asset_filter.set(AssetFilter::All)>"전체"</button>
                                    <button class="sf-btn" class:active=move || asset_filter.get() == AssetFilter::Command aria-pressed=move || (asset_filter.get() == AssetFilter::Command).to_string() on:click=move |_| asset_filter.set(AssetFilter::Command)>"지휘·통제"</button>
                                    <button class="sf-btn" class:active=move || asset_filter.get() == AssetFilter::Ecs aria-pressed=move || (asset_filter.get() == AssetFilter::Ecs).to_string() on:click=move |_| asset_filter.set(AssetFilter::Ecs)>"ECS"</button>
                                    <button class="sf-btn" class:active=move || asset_filter.get() == AssetFilter::Edge aria-pressed=move || (asset_filter.get() == AssetFilter::Edge).to_string() on:click=move |_| asset_filter.set(AssetFilter::Edge)>"센서·포대"</button>
                                </div>
                            }.into_any(),
                        }}

                        <span class="search-announcement" role="status" aria-atomic="true">
                            {move || search_count.get().map(|count| if count == 0 { format!("검색 결과 0건 · {}", empty_message()) } else { format!("검색 결과 {count}건") })}
                        </span>
                        <div class="entity-list">
                            {move || match sidebar_mode.get() {
                                SidebarMode::Links => {
                                    let indices = filtered_links();
                                    if indices.is_empty() {
                                        return view! { <div class="list-empty"><Show when=move || search_count.get().is_none()>{empty_message}</Show>
                                            <button class="bp-btn" on:click=move |_| {search.set(String::new()); focus_search();}>"검색 초기화"</button>
                                        </div> }.into_any();
                                    }
                                    let lstates = link_states.get();
                                    let upper_idx: Vec<usize> = indices.iter().copied().filter(|&li| lstates.get(li).map(|s| s.is_upper).unwrap_or(false)).collect();
                                    let lower_idx: Vec<usize> = indices.iter().copied().filter(|&li| lstates.get(li).map(|s| !s.is_upper).unwrap_or(false)).collect();
                                    let render_link = move |li: usize, sc: &Scenario| {
                                        let st = lstates[li];
                                        let peer = &sc.nodes[st.peer_idx];
                                        let p_code = peer.code.clone();
                                        let p_name = peer.name.clone();
                                        let is_sel = move || sel_link.get() == Some(li);
                                        view! {
                                            <button class="entity-row link-row" class:active=is_sel
                                                on:click=move |_| { sel.set(None); sel_track.set(None); traffic_scope_all.set(false); sel_link.set(Some(li)); }
                                                on:dblclick=move |_| { sel.set(None); sel_track.set(None); traffic_scope_all.set(false); sel_link.set(Some(li)); focus_selected(); }>
                                                <div class="er-main">
                                                    <span class="er-name">{format!("{p_code} · {p_name}")}</span>
                                                    <span class="er-sub">{move || link_states.with(|ls| {
                                                        if let Some(s) = ls.get(li) {
                                                            let path = if s.is_relay { " · 중계" } else { "" };
                                                            format!("{} · {}ms · {}/s{}", s.protocol.short(), s.rtt_ms, s.effective_rate(), path)
                                                        } else {
                                                            String::new()
                                                        }
                                                    })}</span>
                                                </div>
                                                <span class=move || format!("link-st {}", link_states.with(|ls| ls.get(li).map(|x| x.health_class()).unwrap_or("lh-up")))>
                                                    <i class="lst-dot"></i>
                                                    {move || link_states.with(|ls| ls.get(li).map(|x| x.health_label()).unwrap_or("정상"))}
                                                </span>
                                            </button>
                                        }
                                    };
                                    scenario.with(|sc| {
                                        let via_oc: Vec<(usize, String)> = sc.nodes.iter().enumerate()
                                            .filter(|(_, n)| matches!(n.kind, Kind::Upper | Kind::Sensor))
                                            .map(|(idx, n)| (idx, n.code.clone()))
                                            .collect();
                                        let via_ecs: Vec<(usize, String)> = sc.nodes.iter().enumerate()
                                            .filter(|(_, n)| matches!(n.kind, Kind::Radar | Kind::Launcher))
                                            .map(|(idx, n)| (idx, n.code.clone()))
                                            .collect();
                                        view! {
                                            <div>
                                                <div class="lg-head"><span>"상위 직결 회선"</span><b>{upper_idx.len()}</b></div>
                                                {upper_idx.into_iter().map(|li| render_link(li, sc)).collect_view()}
                                                <div class="lg-head"><span>"하위 직결 회선 (ECS)"</span><b>{lower_idx.len()}</b></div>
                                                {lower_idx.into_iter().map(|li| render_link(li, sc)).collect_view()}
                                                <div class="lg-head"><span>"경유 수신 자산 (읽기 전용)"</span><b>{via_oc.len() + via_ecs.len()}</b></div>
                                                <div class="relay-info-box">
                                                    <div class="ri-row">
                                                        <span class="ri-lbl">"OC 경유"</span>
                                                        <div class="ri-chips">
                                                            {via_oc.into_iter().map(|(ni, code)| view! {
                                                                <button class="ri-chip" on:click=move |_| { sel_link.set(None); sel_track.set(None); sel.set(Some(ni)); }>{code}</button>
                                                            }).collect_view()}
                                                        </div>
                                                    </div>
                                                    <div class="ri-row">
                                                        <span class="ri-lbl">"ECS 보고"</span>
                                                        <div class="ri-chips">
                                                            {via_ecs.into_iter().map(|(ni, code)| view! {
                                                                <button class="ri-chip" on:click=move |_| { sel_link.set(None); sel_track.set(None); sel.set(Some(ni)); }>{code}</button>
                                                            }).collect_view()}
                                                        </div>
                                                    </div>
                                                </div>
                                            </div>
                                        }
                                    }).into_any()
                                }
                                SidebarMode::Tracks => {
                                    let indices = filtered_tracks();
                                    if indices.is_empty() {
                                        view! { <div class="list-empty"><Show when=move || search_count.get().is_none()>{empty_message}</Show>
                                            <Show when=move || track_filter.get() != TrackFilter::All && !search.with(|s| s.trim().is_empty())>
                                                <button class="bp-btn" on:click=move |_| { track_filter.set(TrackFilter::All); focus_search(); }>"필터만 해제"</button>
                                            </Show>
                                            <button class="bp-btn" on:click=move |_| {
                                                search.set(String::new());
                                                track_filter.set(TrackFilter::All);
                                                focus_search();
                                            }>"검색 및 필터 초기화"</button>
                                        </div> }.into_any()
                                    } else {
                                        scenario.with(|sc| {
                                            indices.into_iter().map(|ti| {
                                                let trk = &sc.tracks[ti];
                                                let is_sel = move || sel_track.get() == Some(ti);
                                                view! {
                                                    <button class="entity-row" class:active=is_sel
                                                        on:click=move |_| { sel.set(None); sel_link.set(None); sel_track.set(Some(ti)); }
                                                        on:dblclick=move |_| { sel.set(None); sel_link.set(None); sel_track.set(Some(ti)); focus_selected(); }>
                                                        <span class="er-sym-wrap">
                                                            <img class="er-sym" src=SYM_HA.data_uri alt=""/>
                                                        </span>
                                                        <div class="er-main">
                                                            <span class="er-name">{format!("{} · {}", trk.id, trk.track_type)}</span>
                                                            <span class="er-sub">{format!("{}ft · {}kts · {:.0}°", trk.altitude_ft, trk.speed_kts, trk.heading_deg)}</span>
                                                        </div>
                                                        <span class=move || format!("er-badge {}", track_zones.with(|z| z.get(ti).copied().unwrap_or(ThreatZone::Outside).class()))>
                                                            {move || track_zones.with(|z| z.get(ti).copied().unwrap_or(ThreatZone::Outside).label())}
                                                        </span>
                                                    </button>
                                                }
                                            }).collect_view()
                                        }).into_any()
                                    }
                                }
                                SidebarMode::Assets => {
                                    let indices = filtered_nodes();
                                    let grouped = asset_filter.get() == AssetFilter::All && search.get().trim().is_empty();
                                    if indices.is_empty() {
                                        view! { <div class="list-empty"><Show when=move || search_count.get().is_none()>{empty_message}</Show>
                                            <Show when=move || asset_filter.get() != AssetFilter::All && !search.with(|s| s.trim().is_empty())>
                                                <button class="bp-btn" on:click=move |_| { asset_filter.set(AssetFilter::All); focus_search(); }>"필터만 해제"</button>
                                            </Show>
                                            <button class="bp-btn" on:click=move |_| {
                                                search.set(String::new());
                                                asset_filter.set(AssetFilter::All);
                                                focus_search();
                                            }>"검색 및 필터 초기화"</button>
                                        </div> }.into_any()
                                    } else if grouped {
                                        scenario.with(|sc| {
                                            let cmd_idx: Vec<usize> = indices.iter().copied().filter(|&i| matches!(sc.nodes[i].kind, Kind::Upper | Kind::Center | Kind::Icc)).collect();
                                            let ecs_idx: Vec<usize> = indices.iter().copied().filter(|&i| sc.nodes[i].kind == Kind::Ecs).collect();
                                            let edge_idx: Vec<usize> = indices.iter().copied().filter(|&i| matches!(sc.nodes[i].kind, Kind::Sensor | Kind::Radar | Kind::Launcher)).collect();
                                            view! {
                                                <div>
                                                    <div class="lg-head"><span>"지휘 · 통제 제대"</span><b>{cmd_idx.len()}</b></div>
                                                    {cmd_idx.into_iter().map(|i| render_node_row(i, sc)).collect_view()}
                                                    <div class="lg-head"><span>"교전통제소 (ECS)"</span><b>{ecs_idx.len()}</b></div>
                                                    {ecs_idx.into_iter().map(|i| render_node_row(i, sc)).collect_view()}
                                                    <div class="lg-head"><span>"감시 · 레이더 · 발사대"</span><b>{edge_idx.len()}</b></div>
                                                    {edge_idx.into_iter().map(|i| render_node_row(i, sc)).collect_view()}
                                                </div>
                                            }
                                        }).into_any()
                                    } else {
                                        scenario.with(|sc| {
                                            indices.into_iter().map(|i| render_node_row(i, sc)).collect_view()
                                        }).into_any()
                                    }
                                }
                            }}
                        </div>
                        </div>
                    </aside>
                </Show>

                <div class="map-stage" role="region" aria-label="3D 구형 지구본 작전 지도">
                    <canvas id="globe-canvas"
                         class:panning=move || dragging.get().is_some()
                         class:pointer=move || (hovered_node.get().is_some() || hovered_track.get().is_some()) && dragging.get().is_none()
                         on:contextmenu=move |ev| ev.prevent_default()
                         on:wheel=move |ev| {
                             if ev.ctrl_key() || window().inner_width().ok().and_then(|v| v.as_f64()).unwrap_or_default() <= 1024.0 { return; }
                             ev.prevent_default();
                             let factor = if ev.delta_y() < 0.0 { 1.15 } else { 1.0 / 1.15 };
                             cam.update(|c| c.zoom = (c.zoom * factor).clamp(0.85, 30.0));
                         }
                         on:pointerdown=move |ev| {
                             if ev.pointer_type() == "touch" { return; }
                             ev.prevent_default();
                             just_dragged.set(false);
                             hover_info.set(None);
                             if let Some(el) = ev.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) {
                                 let _ = el.set_pointer_capture(ev.pointer_id());
                             }
                             let c = cam.get_untracked();
                             let is_orbit = ev.button() == 2 || ev.button() == 1 || ev.shift_key() || ev.ctrl_key();
                             if is_orbit {
                                 dragging.set(Some((ev.client_x() as f64, ev.client_y() as f64, c.heading, c.tilt, true, false)));
                             } else {
                                 dragging.set(Some((ev.client_x() as f64, ev.client_y() as f64, c.lon0, c.lat0, false, false)));
                             }
                         }
                         on:pointermove=move |ev| {
                             if ev.pointer_type() == "touch" { return; }
                             if let Some((sx, sy, a0, b0, is_orbit, moved)) = dragging.get_untracked() {
                                 if ev.buttons() == 0 {
                                     dragging.set(None);
                                     return;
                                 }
                                 let dx = ev.client_x() as f64 - sx;
                                 let dy = ev.client_y() as f64 - sy;
                                 if moved || dx.hypot(dy) > 4.0 {
                                     if is_orbit || ev.shift_key() {
                                         cam.update(|c| {
                                             let mut h = (a0 + dx * 0.36) % 360.0;
                                             if h > 180.0 { h -= 360.0; }
                                             if h < -180.0 { h += 360.0; }
                                             c.heading = h;
                                             c.tilt = (b0 - dy * 0.30).clamp(0.0, 62.0);
                                         });
                                     } else {
                                         let cur = cam.get_untracked();
                                         let (w, h) = size.get_untracked();
                                         let r = (w.min(h) * 0.44) * cur.zoom.max(0.85);
                                         let deg_per_px = (180.0 / std::f64::consts::PI) / r.max(1.0);
                                         let lon_scale = 1.0 / cur.lat0.to_radians().cos().max(0.28);
                                         let lat_scale = 1.0 / cur.tilt.to_radians().cos().max(0.36);
                                         let hr = cur.heading.to_radians();
                                         let rdx = dx * hr.cos() + dy * hr.sin();
                                         let rdy = -dx * hr.sin() + dy * hr.cos();
                                         cam.update(|c| {
                                             c.lon0 = (a0 - rdx * deg_per_px * lon_scale).rem_euclid(360.0);
                                             c.lat0 = (b0 + rdy * deg_per_px * lat_scale).clamp(-80.0, 80.0);
                                         });
                                     }
                                     dragging.set(Some((sx, sy, a0, b0, is_orbit, true)));
                                 }
                             } else {
                                 let (lx, ly) = last_hover_xy.get();
                                 let cx_ev = ev.client_x() as f64;
                                 let cy_ev = ev.client_y() as f64;
                                 if (cx_ev - lx).abs() + (cy_ev - ly).abs() < 2.5 {
                                     return;
                                 }
                                 last_hover_xy.set((cx_ev, cy_ev));
                                 if let Some((mx, my, n_hit, t_hit)) = hit_at_event(ev.as_ref()) {
                                     let (w, h) = size.get_untracked();
                                     cursor_geo.set(screen_to_latlon(mx, my, cam.get_untracked(), w, h));
                                     if hovered_node.get_untracked() != n_hit {
                                         hovered_node.set(n_hit);
                                     }
                                     if hovered_track.get_untracked() != t_hit {
                                         hovered_track.set(t_hit);
                                     }
                                     if let Some(ti) = t_hit {
                                         let info = scenario.with_untracked(|sc| {
                                             sc.tracks.get(ti).map(|t| (
                                                 format!("{} · {}", t.id, t.track_type),
                                                 format!("{}ft · {}kts · {:.0}°", t.altitude_ft, t.speed_kts, t.heading_deg),
                                             ))
                                         });
                                         hover_info.set(info.map(|(a, b)| (mx, my, a, b)));
                                     } else if let Some(ni) = n_hit {
                                         let info = scenario.with_untracked(|sc| {
                                             sc.nodes.get(ni).map(|n| (
                                                 format!("{} ({})", n.name, n.code),
                                                 format!("{} · {}", n.sw_unit, n.cap_value),
                                             ))
                                         });
                                         hover_info.set(info.map(|(a, b)| (mx, my, a, b)));
                                     } else if hover_info.with_untracked(|h| h.is_some()) {
                                         hover_info.set(None);
                                     }
                                 }
                             }
                         }
                         on:pointerup=move |ev| {
                             if let Some(el) = ev.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) {
                                 let _ = el.release_pointer_capture(ev.pointer_id());
                             }
                             let was_drag = dragging.get_untracked().map(|d| d.5).unwrap_or(false);
                             dragging.set(None);
                             just_dragged.set(was_drag);
                         }
                         on:pointerleave=move |_| {
                             hover_info.set(None);
                             hovered_node.set(None);
                             hovered_track.set(None);
                             cursor_geo.set(None);
                         }
                         on:dblclick=move |ev| {
                             let Some((_, _, n_hit, t_hit)) = hit_at_event(&ev) else { return };
                             if let Some(ti) = t_hit {
                                 sel.set(None);
                                 sel_link.set(None);
                                 sel_track.set(Some(ti));
                                 focus_selected();
                             } else if let Some(ni) = n_hit {
                                 sel_track.set(None);
                                 sel_link.set(None);
                                 sel.set(Some(ni));
                                 focus_selected();
                             } else {
                                 cam.update(|c| c.zoom = (c.zoom * 1.45).min(30.0));
                             }
                         }
                         on:click=move |ev| {
                             if just_dragged.get_untracked() {
                                 just_dragged.set(false);
                                 return;
                             }
                             let Some((_, _, n_hit, t_hit)) = hit_at_event(&ev) else { return };
                             sel_link.set(None);
                             sel.set(n_hit);
                             sel_track.set(t_hit);
                         }
                         on:lostpointercapture=move |_: web_sys::PointerEvent| dragging.set(None)
                         on:pointercancel=move |ev| {
                             if let Some(el) = ev.target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) {
                                 let _ = el.release_pointer_capture(ev.pointer_id());
                             }
                             dragging.set(None);
                         }></canvas>

                    <Show when=move || hover_info.get().is_some()>
                        {move || hover_info.get().map(|(mx, my, title, sub)| view! {
                            <div class="map-tooltip" style=format!("left:clamp(4px, {:.0}px, 100% - 244px);top:clamp(4px, {:.0}px, 100% - 92px)", mx + 14.0, my + 14.0)>
                                <b>{title}</b>
                                <span>{sub}</span>
                            </div>
                        })}
                    </Show>

                    // 좌측 상단 인라인 지도 툴바 (Gotham Image #3 스타일: 카메라 시점 + 레이어 토글)
                    <div class="map-toolbar-tl" role="toolbar" aria-label="지도 시점 및 레이어 제어">
                        <div class="bp-btn-group hud-group">
                            <button class="tb-btn"
                                class:on=move || { let c = cam.get(); c.tilt < 1.0 && (c.zoom - 6.2).abs() < 0.8 && (c.lat0 - 36.8).abs() < 2.0 }
                                title="한반도 상공 2D 정위치"
                                on:click=move |_| cam.set(GlobeCam { lon0: 127.6, lat0: 36.8, zoom: 6.2, tilt: 0.0, heading: 0.0 })>
                                <svg viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.3" aria-hidden="true"><rect x="2" y="2" width="10" height="10" rx="1"/><path d="M2 7h10M7 2v10"/></svg>
                                <span>"2D 정면"</span>
                            </button>
                            <button class="tb-btn"
                                class:on=move || { let c = cam.get(); (c.zoom - 6.2).abs() < 0.8 && (c.tilt - 42.0).abs() < 4.0 }
                                title="한반도 3D 초점"
                                on:click=move |_| cam.set(GlobeCam::default())>
                                <svg viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.3" aria-hidden="true"><path d="M7 1.8L12 4.5v5L7 12.2 2 9.5v-5L7 1.8z"/><path d="M2 4.5L7 7.2l5-2.7M7 7.2v5"/></svg>
                                <span>"한반도"</span>
                            </button>
                            <button class="tb-btn"
                                class:on=move || { let c = cam.get(); c.zoom >= 13.0 && (c.tilt - 48.0).abs() < 4.0 }
                                title="남한 작전역 확대"
                                on:click=move |_| cam.set(GlobeCam { lon0: 127.5, lat0: 36.2, zoom: 14.0, tilt: 48.0, heading: 0.0 })>
                                <svg viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.3" aria-hidden="true"><circle cx="7" cy="7" r="4.5"/><path d="M7 1v2M7 11v2M1 7h2M11 7h2"/></svg>
                                <span>"작전역"</span>
                            </button>
                            <button class="tb-btn"
                                class:on=move || { let c = cam.get(); c.zoom < 1.3 && c.tilt < 2.0 }
                                title="지구 전체 보기"
                                on:click=move |_| cam.set(GlobeCam { lon0: 127.6, lat0: 32.0, zoom: 1.0, tilt: 0.0, heading: 0.0 })>
                                <svg viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.3" aria-hidden="true"><circle cx="7" cy="7" r="5.2"/><ellipse cx="7" cy="7" rx="2.4" ry="5.2"/><path d="M2 7h10"/></svg>
                                <span>"지구"</span>
                            </button>
                        </div>
                        <div class="bp-btn-group">
                            <button class="tb-btn" class:on=move || show_links.get() title="연동선 표시" on:click=move |_| show_links.update(|v| *v = !*v)>
                                <svg viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.3" aria-hidden="true"><circle cx="3" cy="10.5" r="1.5"/><circle cx="11" cy="3.5" r="1.5"/><path d="M4.2 9.4C6 6 8 8 9.8 4.6"/></svg>
                                <span>"연동선"</span>
                            </button>
                            <button class="tb-btn" class:on=move || show_rings.get() title="3D 레이더 빔 표시" on:click=move |_| show_rings.update(|v| *v = !*v)>
                                <svg viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.3" aria-hidden="true"><path d="M7 11.5L2.2 4.8A6.5 6.5 0 0 1 11.8 4.8Z"/><path d="M4.5 8a3.8 3.8 0 0 1 5 0"/></svg>
                                <span>"레이더"</span>
                            </button>
                            <button class="tb-btn" class:on=move || show_tracks.get() title="적기 항적 표시" on:click=move |_| show_tracks.update(|v| *v = !*v)>
                                <svg viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.3" aria-hidden="true"><path d="M7 1.8l4.8 5.2L7 12.2 2.2 7Z"/></svg>
                                <span>"적기"</span>
                            </button>
                            <button class="tb-btn" class:on=move || show_terrain.get() title="육지 채움 표시" on:click=move |_| show_terrain.update(|v| *v = !*v)>
                                <svg viewBox="0 0 14 14" fill="none" stroke="currentColor" stroke-width="1.3" aria-hidden="true"><path d="M1.5 11.5L5.2 5l2.5 3.8 1.8-2.2 3 4.9Z"/></svg>
                                <span>"지형"</span>
                            </button>
                        </div>
                    </div>

                    // 우측 상단 3D 짐벌·나침반·줌 컨트롤 (Gotham Image #2 스타일)
                    <div class="map-hud-tr">
                        <button class="compass-widget" title="북쪽 정위치로 복원 (우클릭 드래그로 3D 회전·기울기 조절)" aria-label="방위 초기화"
                            on:click=move |_| cam.update(|c| { c.heading = 0.0; })>
                            <svg class="compass-ring" viewBox="0 0 44 44" aria-hidden="true">
                                <circle cx="22" cy="22" r="20" fill="none" stroke="#2c2c32" stroke-width="1"/>
                                <path d="M22 3v3M22 38v3M3 22h3M38 22h3" stroke="#71717a" stroke-width="1"/>
                                <g transform=move || format!("rotate({:.1} 22 22)", -cam.get().heading)>
                                    <polygon points="22,3.5 19.8,9.2 24.2,9.2" fill="#e05a5e"/>
                                </g>
                            </svg>
                            <span class="compass-n">{move || format!("{:.0}°", cam.get().tilt)}</span>
                            <span class="compass-deg">{move || format!("{:.0}°", cam.get().heading)}</span>
                        </button>
                        <div class="hud-dock" title="우클릭(또는 Shift+드래그)으로도 자유롭게 회전·기울기 조작 가능">
                            <label class="hud-srow">
                                <span>"경사"</span>
                                <input type="range" min="0" max="62" step="1"
                                    prop:value=move || cam.get().tilt.round().to_string()
                                    on:input=move |ev| {
                                        if let Ok(v) = event_target_value(&ev).parse::<f64>() {
                                            cam.update(|c| c.tilt = v.clamp(0.0, 62.0));
                                        }
                                    }/>
                                <b>{move || format!("{:.0}°", cam.get().tilt)}</b>
                            </label>
                            <label class="hud-srow">
                                <span>"방위"</span>
                                <input type="range" min="-180" max="180" step="1"
                                    prop:value=move || cam.get().heading.round().to_string()
                                    on:input=move |ev| {
                                        if let Ok(v) = event_target_value(&ev).parse::<f64>() {
                                            cam.update(|c| c.heading = v.clamp(-180.0, 180.0));
                                        }
                                    }/>
                                <b>{move || format!("{:.0}°", cam.get().heading)}</b>
                            </label>
                            <div class="hud-zoom-row">
                                <span class="hud-zlabel">"배율"</span>
                                <div class="hud-zctrl">
                                    <button class="hud-btn" title="축소" on:click=move |_| cam.update(|c| c.zoom = (c.zoom / 1.25).max(0.85))>"−"</button>
                                    <span class="zoom-readout">{move || format!("{:.1}x", cam.get().zoom)}</span>
                                    <button class="hud-btn" title="확대" on:click=move |_| cam.update(|c| c.zoom = (c.zoom * 1.25).min(30.0))>"+"</button>
                                </div>
                            </div>
                        </div>
                    </div>

                    <dialog id="editor" class="scn-modal" aria-label="시나리오 JSON 편집" aria-modal="true"
                        on:keydown=cycle_dialog on:cancel=move |_: web_sys::Event| scn_modal.set(false)>
                                <div class="fp-head">
                                    <span class="fp-title">"시나리오 JSON 수신 (예비 연동부)"</span>
                                    <button class="fp-act-btn" on:click=move |_| scn_modal.set(false)>"닫기"</button>
                                </div>
                                <div class="scn-body">
                                    <p class="scn-desc">"외부 연동부에서 수신할 시나리오 JSON 스키마입니다. JSON을 수정해 적용하면 3D 지구본 위 객체 위치·초기 상태·레이더 섹터·적기 항적이 즉시 반영됩니다."</p>
                                    <textarea class="scn-editor" aria-label="JSON 내용" spellcheck="false" rows="18"
                                        prop:value=move || scn_draft.get()
                                        on:input=move |ev| scn_draft.set(event_target_value(&ev))></textarea>
                                    {move || scn_error.get().map(|err| view! { <p class="scn-err" role="alert">{err}</p> })}
                                    <div class="scn-actions">
                                        <button class="bp-btn" on:click=move |_| {
                                            if !window().confirm_with_message("편집 내용과 현재 변경 사항을 버리고 기본값으로 복원할까요?").unwrap_or(false) { return; }
                                            scn_draft.set(DEFAULT_SCENARIO_JSON.to_string());
                                            apply_scenario_raw(DEFAULT_SCENARIO_JSON);
                                        }>"기본 시나리오 복원"</button>
                                        <button class="bp-btn primary" on:click=move |_| {
                                            let raw = scn_draft.get_untracked();
                                            apply_scenario_raw(&raw);
                                        }>"시나리오 JSON 적용"</button>
                                    </div>
                                </div>
                    </dialog>
                </div>

                <Show when=move || right_open.get()>
                    <aside class="bp-drawer bp-right" aria-label="선택 객체 상세">
                        <div class="fp-head">
                            <span class="fp-title">"객체 · 연동 상세"</span>
                            <div class="fp-actions">
                                <Show when=move || sel.get().is_some() || sel_track.get().is_some() || sel_link.get().is_some()>
                                    <button class="fp-act-btn" title="선택 위치로 지도 이동" on:click=move |_| focus_selected()>"초점"</button>
                                    <button class="fp-act-btn" title="선택 해제 (Esc)" on:click=move |_| { sel.set(None); sel_track.set(None); sel_link.set(None); }>"×"</button>
                                </Show>
                                <span class="fp-count">{move || {
                                    if let Some(ti) = sel_track.get() {
                                        scenario.with(|sc| sc.tracks.get(ti).map(|t| t.id.clone()).unwrap_or_else(|| "TRK".to_string()))
                                    } else if let Some(li) = sel_link.get() {
                                        let (ca, cb, _) = link_route_codes(li);
                                        format!("{ca}↔{cb}")
                                    } else {
                                        sel.get().and_then(|i| scenario.with(|sc| sc.nodes.get(i).map(|n| n.sw_unit.clone()))).unwrap_or_else(|| "IDLE".to_string())
                                    }
                                }}</span>
                            </div>
                        </div>
                        <div id="detail" class="inspector-body">
                            {move || if let Some(li) = sel_link.get() {
                                link_states.with(|ls| ls.get(li).copied()).map(|st| {
                                    let (p_code, p_name, p_sw) = scenario.with(|sc| {
                                        let p = &sc.nodes[st.peer_idx];
                                        (p.code.clone(), p.name.clone(), p.sw_unit.clone())
                                    });
                                    let tier = if st.is_upper { "상위 연동" } else { "하위 연동" };
                                    view! {
                                        <div>
                                            <div class="ins-head-flat">
                                                <div class="ins-title-wrap">
                                                    <h2>{format!("{p_code} · {p_name}")}</h2>
                                                    <div class="ins-meta-line">
                                                        <span>{format!("{tier} · {}", st.protocol.label())}</span>
                                                        <span class="meta-sep">"·"</span>
                                                        <span class=format!("link-st {}", st.health_class())>
                                                            <i class="lst-dot"></i>
                                                            {st.health_label()}
                                                        </span>
                                                    </div>
                                                </div>
                                            </div>
                                            <p class="sidc-line">{format!("ICC ↔ {p_sw}")}</p>
                                            <div class="kpi-strip">
                                                <div class="kpi-cell"><span>"응답 지연"</span><b>{format!("{} ms", st.rtt_ms)}</b></div>
                                                <div class="kpi-cell"><span>"송수신"</span><b>{format!("{} /s", st.effective_rate())}</b></div>
                                                <div class="kpi-cell"><span>"손실률"</span><b>{format!("{:.1}%", st.loss_pct)}</b></div>
                                            </div>

                                            <div class="ins-section">
                                                <div class="sec-head">
                                                    <span class="sec-title">"회선 제어"</span>
                                                    <button class="text-action" on:click=move |_| test_single_link(li)>"Link Test"</button>
                                                </div>
                                                <div class="ctrl-row">
                                                    <span>"상태"</span>
                                                    <div class="ctrl-seg">
                                                        <button class="ctrl-btn" class:active=move || st.health != LinkHealth::Down
                                                            on:click=move |_| set_link_power(li, true)>"연결"</button>
                                                        <button class="ctrl-btn danger" class:active=move || st.health == LinkHealth::Down
                                                            on:click=move |_| set_link_power(li, false)>"차단"</button>
                                                    </div>
                                                </div>
                                                <div class="ctrl-row">
                                                    <span>"경로"</span>
                                                    <div class="ctrl-seg">
                                                        <button class="ctrl-btn" class:active=move || !st.is_relay
                                                            on:click=move |_| set_link_relay(li, false)>"주 회선"</button>
                                                        <button class="ctrl-btn" class:active=move || st.is_relay
                                                            on:click=move |_| set_link_relay(li, true)>"예비 중계"</button>
                                                    </div>
                                                </div>
                                            </div>

                                            <div class="ins-section">
                                                <div class="sec-head">
                                                    <span class="sec-title">"송수신 필터"</span>
                                                </div>
                                                <div class="chk-grid">
                                                    <label class="chk-row">
                                                        <input type="checkbox" prop:checked=move || st.filters.surveillance on:change=move |_| toggle_link_filter(li, "surv")/>
                                                        <span>"항적 (J3.2/3.6)"</span>
                                                    </label>
                                                    <label class="chk-row">
                                                        <input type="checkbox" prop:checked=move || st.filters.track_mgmt on:change=move |_| toggle_link_filter(li, "tmgt")/>
                                                        <span>"항적 관리 (J7.0)"</span>
                                                    </label>
                                                    <label class="chk-row">
                                                        <input type="checkbox" prop:checked=move || st.filters.weapons_c2 on:change=move |_| toggle_link_filter(li, "wc2")/>
                                                        <span>"교전 지시 (J12.0)"</span>
                                                    </label>
                                                    <label class="chk-row">
                                                        <input type="checkbox" prop:checked=move || st.filters.status_ppli on:change=move |_| toggle_link_filter(li, "stat")/>
                                                        <span>"체계 상태 (J13.2)"</span>
                                                    </label>
                                                    <label class="chk-row full">
                                                        <input type="checkbox" prop:checked=move || st.filters.loop_guard on:change=move |_| toggle_link_filter(li, "loop")/>
                                                        <span>"루프 방지 (중복 항적 순환 차단)"</span>
                                                    </label>
                                                </div>
                                            </div>
                                        </div>
                                    }.into_any()
                                }).unwrap_or_else(|| view! { <div></div> }.into_any())
                            } else if let Some(ti) = sel_track.get() {
                                scenario.with(|sc| sc.tracks.get(ti).cloned()).map(|trk| {
                                    let (lat, lon) = tracks_pos.with(|p| p.get(ti).copied().unwrap_or((38.5, 127.0)));
                                    let zone = track_zones.with(|z| z.get(ti).copied().unwrap_or(ThreatZone::Outside));
                                    view! {
                                        <div>
                                            <div class="ins-hero">
                                                <span class="ins-sym-socket hostile">
                                                    <img class="ins-sym" src=SYM_HA.data_uri alt=""/>
                                                </span>
                                                <div class="ins-title-wrap">
                                                    <h2>{format!("{} ({})", trk.callsign, trk.track_type)}</h2>
                                                    <div class="ins-tags">
                                                        <span class="code-chip hostile">{trk.id.clone()}</span>
                                                        <span class=format!("tag {}", zone.class())>{format!("적성 항적 · {}", zone.label())}</span>
                                                    </div>
                                                </div>
                                            </div>
                                            <p class="sidc-line">{format!("MIL-STD-2525C · {}", SYM_HA.sidc)}</p>
                                            <div class="kpi-strip">
                                                <div class="kpi-cell"><span>"고도"</span><b>{format!("{} ft", trk.altitude_ft)}</b></div>
                                                <div class="kpi-cell"><span>"속도"</span><b>{format!("{} kts", trk.speed_kts)}</b></div>
                                                <div class="kpi-cell"><span>"침로"</span><b>{format!("{:.0}°", trk.heading_deg)}</b></div>
                                            </div>
                                            <dl class="io">
                                                <dt>"WGS84 좌표"</dt>
                                                <dd class="mono">{format!("{:.2}°N · {:.2}°E", lat, lon)}</dd>
                                                <dt>"위협 구역"</dt>
                                                <dd>{zone.label()}</dd>
                                                <dt>"할당 ECS"</dt>
                                                <dd>{move || {
                                                    let assigned = assignments.with(|a| a.iter().find(|&&(t, _)| t == ti).map(|&(_, e)| e));
                                                    match assigned {
                                                        None => "미할당".to_string(),
                                                        Some(ei) => scenario.with_untracked(|sc| sc.nodes.get(ei).map(|n| format!("{} ({})", n.name, n.code)).unwrap_or_default()),
                                                    }
                                                }}</dd>
                                            </dl>
                                            <div class="ins-section">
                                                <div class="sec-head">
                                                    <span class="sec-title">"교전 지시"</span>
                                                </div>
                                                <div class="ctrl-btns">
                                                    {scenario.with(|sc| {
                                                        sc.nodes.iter().enumerate().filter(|(_, n)| n.kind == Kind::Ecs).map(|(ei, en)| {
                                                            let ecode = en.code.clone();
                                                            let (elat, elon) = en.pos.to_latlon();
                                                            let dist_km = haversine_km(elat, elon, lat, lon).round() as u32;
                                                            let is_asg = move || assignments.with(|a| a.iter().any(|&(t, e)| t == ti && e == ei));
                                                            view! {
                                                                <button class="ctrl-btn" class:active=is_asg
                                                                    on:click=move |_| assign_track_to_ecs(ti, ei)>
                                                                    {format!("{ecode} · {dist_km}km")}
                                                                </button>
                                                            }
                                                        }).collect_view()
                                                    })}
                                                    <button class="ctrl-btn danger" on:click=move |_| clear_track_assignment(ti)>"교전 취소"</button>
                                                </div>
                                            </div>
                                        </div>
                                    }.into_any()
                                }).unwrap_or_else(|| view! { <div></div> }.into_any())
                            } else {
                                match sel.get().and_then(|i| scenario.with(|sc| sc.nodes.get(i).cloned().map(|n| (i, n)))) {
                                    None => view! {
                                        <div class="ins-empty">
                                            <p class="ins-empty-title">"선택된 객체 또는 항적이 없습니다"</p>
                                            <p class="ins-empty-desc">"지구본 심볼이나 좌측 목록을 선택해 연동 경로와 교전 통제 기능을 확인하세요. 더블클릭 시 즉시 초점이 이동합니다."</p>
                                            <div class="ctrl-btns">
                                                <button class="ctrl-btn primary" on:click=move |_| focus_icc()>"ICC 작전통제소 선택"</button>
                                                <button class="ctrl-btn" on:click=move |_| {
                                                    open_tracks_with(TrackFilter::All);
                                                    let first = filtered_tracks().first().copied().unwrap_or(0);
                                                    sel.set(None);
                                                    sel_track.set(Some(first));
                                                }>"최우선 항적 보기"</button>
                                            </div>
                                        </div>
                                    }.into_any(),
                                    Some((i, n)) => {
                                        let sym = n.kind.symbol(&n.code);
                                        let ls = resolved_links.get();
                                        let ch_cnt = link_count(i, &ls);
                                        let nb = neighbors(i, &ls);
                                        let lbls = link_labels(i, &ls);
                                        let (lat, lon) = n.pos.to_latlon();
                                        let src_info = scenario.with(|sc| indirect_source_label(i, sc, &ls));
                                        let direct_st = link_states.with(|lst| {
                                            lst.iter().enumerate().find(|(_, x)| x.is_icc_direct && x.peer_idx == i).map(|(li, s)| (li, *s))
                                        });
                                        let carrier_li = if let Some((dli, _)) = direct_st {
                                            Some(dli)
                                        } else if matches!(n.kind, Kind::Upper | Kind::Center | Kind::Sensor) {
                                            link_states.with(|lst| lst.iter().position(|x| x.is_icc_direct && x.is_upper))
                                        } else if let Some(l) = ls.iter().find(|l| l.a == i || l.b == i) {
                                            let parent = if l.a == i { l.b } else { l.a };
                                            link_states.with(|lst| lst.iter().position(|x| x.is_icc_direct && x.peer_idx == parent))
                                        } else {
                                            None
                                        };
                                        let carrier_health = carrier_li.and_then(|cli| link_states.with(|lst| lst.get(cli).map(|s| s.health)));
                                        let status_text = if n.kind == Kind::Icc {
                                            "운용 중"
                                        } else {
                                            match carrier_health {
                                                Some(LinkHealth::Down) => "수신 단절",
                                                Some(LinkHealth::Degraded) => "지연 주의",
                                                _ => if direct_st.is_some() { "직결 정상" } else { "보고 정상" },
                                            }
                                        };
                                        let (kpi1_l, kpi1_v, kpi2_l, kpi2_v, kpi3_l, kpi3_v) = if n.kind == Kind::Icc {
                                            let total_rate: u32 = link_states.with(|lst| lst.iter().filter(|x| x.is_icc_direct).map(|x| x.effective_rate()).sum());
                                            ("직결 회선".to_string(), format!("{ch_cnt}개"), n.cap_label.clone(), n.cap_value.clone(), "총 송수신".to_string(), format!("{total_rate} /s"))
                                        } else if let Some((_, dst)) = direct_st {
                                            let rtt_txt = if dst.health == LinkHealth::Down { "차단".to_string() } else { format!("{} ms", dst.rtt_ms) };
                                            ("직결 응답".to_string(), rtt_txt, "송수신".to_string(), format!("{} /s", dst.effective_rate()), n.cap_label.clone(), n.cap_value.clone())
                                        } else {
                                            let via_short = src_info.as_ref().map(|(s, _)| s.replace(" 수신", "")).unwrap_or_else(|| "경유".to_string());
                                            ("수신 구분".to_string(), via_short, n.cap_label.clone(), n.cap_value.clone(), "보고 상태".to_string(), status_text.to_string())
                                        };
                                        let carrier_btn_lbl = if direct_st.is_some() {
                                            "회선 제어 →".to_string()
                                        } else if let Some(cli) = carrier_li {
                                            let pcode = link_states.with(|lst| {
                                                lst.get(cli).and_then(|s| scenario.with_untracked(|sc| sc.nodes.get(s.peer_idx).map(|pn| pn.code.clone()))).unwrap_or_default()
                                            });
                                            format!("{pcode} 회선 →")
                                        } else {
                                            String::new()
                                        };
                                        view! {
                                            <div>
                                                <div class="ins-hero">
                                                    <img class="ins-sym" src=sym.data_uri alt=""/>
                                                    <div class="ins-title-wrap">
                                                        <h2>{n.name.clone()}</h2>
                                                        <div class="ins-meta-line">
                                                            <span class="mono-code">{n.code.clone()}</span>
                                                            <span class="meta-sep">"·"</span>
                                                            <span>{format!("{} · {status_text}", n.kind.label())}</span>
                                                        </div>
                                                    </div>
                                                </div>
                                                <p class="sidc-line">{format!("{} · {:.2}°N {:.2}°E", n.sw_unit, lat, lon)}</p>
                                                <div class="kpi-strip">
                                                    <div class="kpi-cell"><span>{kpi1_l}</span><b>{kpi1_v}</b></div>
                                                    <div class="kpi-cell"><span>{kpi2_l}</span><b>{kpi2_v}</b></div>
                                                    <div class="kpi-cell"><span>{kpi3_l}</span><b>{kpi3_v}</b></div>
                                                </div>
                                                <dl class="io">
                                                    {src_info.map(|(src_lbl, _)| view! {
                                                        <dt>"수신 경로"</dt>
                                                        <dd class="src-dd">
                                                            <span>{src_lbl}</span>
                                                            {carrier_li.map(|cli| view! {
                                                                <button class="text-action" on:click=move |_| { sel.set(None); sel_track.set(None); traffic_scope_all.set(false); sel_link.set(Some(cli)); }>{carrier_btn_lbl.clone()}</button>
                                                            })}
                                                        </dd>
                                                    })}
                                                    {(n.kind == Kind::Icc).then(|| view! {
                                                        <dt>"직결 대상"</dt>
                                                        <dd>
                                                            <span class="link-chips">
                                                                {nb.into_iter().map(|t| {
                                                                    let t_code = scenario.with_untracked(|sc| sc.nodes[t].code.clone());
                                                                    let peer_li = link_states.with_untracked(|lst| lst.iter().position(|x| x.is_icc_direct && x.peer_idx == t));
                                                                    view! {
                                                                        <button class="link-chip" on:click=move |_| {
                                                                            if let Some(pli) = peer_li {
                                                                                sel.set(None); sel_track.set(None); traffic_scope_all.set(false); sel_link.set(Some(pli));
                                                                            } else {
                                                                                sel_track.set(None); sel_link.set(None); sel.set(Some(t));
                                                                            }
                                                                        }>
                                                                            <i class=move || {
                                                                                let cls = peer_li.and_then(|pli| link_states.with(|lst| lst.get(pli).map(|s| match s.health {
                                                                                    LinkHealth::Down => "st-down",
                                                                                    LinkHealth::Degraded => "st-watch",
                                                                                    LinkHealth::Up => "st-normal",
                                                                                }))).unwrap_or("st-normal");
                                                                                format!("lc-dot {cls}")
                                                                            }></i>
                                                                            {t_code}
                                                                        </button>
                                                                    }
                                                                }).collect_view()}
                                                            </span>
                                                        </dd>
                                                    })}
                                                    <dt>"수신 정보"</dt>
                                                    <dd>{lbls}</dd>
                                                    {n.radar.as_ref().map(|r| view! {
                                                        <dt>"레이더 BER"</dt>
                                                        <dd>{format!("{} ({:.0}km)", r.spec_label, r.effective_range_km())}</dd>
                                                    })}
                                                </dl>
                                                {(n.kind == Kind::Icc).then(|| view! {
                                                    <div class="ins-section">
                                                        <div class="sec-head">
                                                            <span class="sec-title">"작전 통제"</span>
                                                            <span class="ctrl-stat">{move || format!("할당 {}건", assignments.with(|a| a.len()))}</span>
                                                        </div>
                                                        <div class="ctrl-row">
                                                            <span>"통제 모드"</span>
                                                            <div class="ctrl-seg">
                                                                <button class="ctrl-btn" class:active=move || ctrl_mode.get() == ControlMode::Centralized
                                                                    on:click=move |_| set_ctrl_mode_logged(ControlMode::Centralized)>"중앙통제"</button>
                                                                <button class="ctrl-btn" class:active=move || ctrl_mode.get() == ControlMode::Decentralized
                                                                    on:click=move |_| set_ctrl_mode_logged(ControlMode::Decentralized)>"분산통제"</button>
                                                            </div>
                                                        </div>
                                                        <div class="ctrl-row">
                                                            <span>"무장 통제"</span>
                                                            <div class="ctrl-seg">
                                                                <button class="ctrl-btn" class:active=move || weapons_order.get() == WeaponsOrder::Tight
                                                                    on:click=move |_| set_weapons_logged(WeaponsOrder::Tight)>"통제교전"</button>
                                                                <button class="ctrl-btn" class:active=move || weapons_order.get() == WeaponsOrder::Free
                                                                    on:click=move |_| set_weapons_logged(WeaponsOrder::Free)>"자유교전"</button>
                                                                <button class="ctrl-btn" class:active=move || weapons_order.get() == WeaponsOrder::Hold
                                                                    on:click=move |_| set_weapons_logged(WeaponsOrder::Hold)>"사격금지"</button>
                                                            </div>
                                                        </div>
                                                        <div class="ctrl-btns">
                                                            <button class="ctrl-btn primary" on:click=auto_assign_engage>"교전권 자동 배분"</button>
                                                            <button class="ctrl-btn" on:click=run_link_test>"전체 Link Test"</button>
                                                        </div>
                                                    </div>
                                                })}
                                            </div>
                                        }.into_any()
                                    }
                                }
                            }}
                        </div>

                        <Show when=move || assignments.with(|a| !a.is_empty())>
                            <div class="fp-subhead">
                                <span>"활성 교전 할당"</span>
                                <span class="fp-count danger">{move || format!("{}건", assignments.with(|a| a.len()))}</span>
                            </div>
                            <ul class="asg-list">
                                {move || assignments.with(|a| a.iter().copied().map(|(ti, ei)| {
                                    let (tid, ecode) = scenario.with_untracked(|sc| (
                                        sc.tracks.get(ti).map(|t| t.id.clone()).unwrap_or_default(),
                                        sc.nodes.get(ei).map(|n| n.code.clone()).unwrap_or_default(),
                                    ));
                                    view! {
                                        <li class="asg-row">
                                            <button class="asg-jump" on:click=move |_| { sel.set(None); sel_track.set(Some(ti)); focus_selected(); }>
                                                <span class="asg-trk">{tid}</span>
                                                <span class="asg-arrow">"→"</span>
                                                <span class="asg-ecs">{ecode}</span>
                                            </button>
                                            <button class="asg-cancel" title="교전 할당 취소" aria-label="교전 할당 취소" on:click=move |_| clear_track_assignment(ti)>"×"</button>
                                        </li>
                                    }
                                }).collect_view())}
                            </ul>
                        </Show>

                        <div class="feed-bar">
                        <div class="feed-tabs" role="tablist" aria-label="기록 목록">
                            <button class="ftab-sub" role="tab" id="tab-events" aria-controls="feed-panel"
                                aria-selected=move || (feed_tab.get() == FeedTab::Events).to_string()
                                tabindex=move || if feed_tab.get() == FeedTab::Events { "0" } else { "-1" }
                                class:active=move || feed_tab.get() == FeedTab::Events
                                on:click=move |_| feed_tab.set(FeedTab::Events)>
                                <span>"운용 로그"</span>
                                <b>{move || visible_log.with(|l| l.len())}</b>
                            </button>
                            <button class="ftab-sub" role="tab" id="tab-traffic" aria-controls="feed-panel"
                                aria-selected=move || (feed_tab.get() == FeedTab::Traffic).to_string()
                                tabindex=move || if feed_tab.get() == FeedTab::Traffic { "0" } else { "-1" }
                                class:active=move || feed_tab.get() == FeedTab::Traffic
                                on:click=move |_| feed_tab.set(FeedTab::Traffic)>
                                <span>"전문 트래픽"</span>
                                <b class="info">{move || {
                                    let scoped_li = if traffic_scope_all.get() { None } else { sel_link.get() };
                                    visible_traffic.with(|t| match scoped_li {
                                        Some(li) => t.iter().filter(|f| f.link_idx == li).count(),
                                        None => t.len(),
                                    })
                                }}</b>
                            </button>
                        </div>

                        <button class="feed-pin" aria-pressed=move || feed_pinned.get().to_string()
                            title="기록 목록 갱신 고정 또는 해제"
                            on:click=move |_| feed_pinned.update(|v| *v = !*v)>
                            {move || if feed_pinned.get() { "고정 해제" } else if feed_focused.get() { "읽는 중" } else { "고정" }}
                        </button>
                        </div>

                        <div id="feed-panel" role="tabpanel" class="tab-content"
                            aria-labelledby=move || match feed_tab.get() {
                                FeedTab::Events => "tab-events",
                                FeedTab::Traffic => "tab-traffic",
                            }>
                        {move || if feed_tab.get() == FeedTab::Events {
                            view! {
                                <ul class="log-list" on:focusin=move |_| feed_focused.set(true) on:focusout=release_feed>
                                    <Show when=move || visible_log.with(|l| !l.is_empty())
                                        fallback=move || view! { <li class="log-empty">"연동 상태 변경 대기 중..."</li> }>
                                        {move || visible_log.with(|l| l.iter().map(|e| {
                                            let idx = e.node_idx;
                                            view! {
                                                <li><button type="button" class=format!("log-row {}", e.level) on:click=move |_| { sel_track.set(None); sel_link.set(None); sel.set(Some(idx)); }>
                                                    <span class="time">{e.time.clone()}</span>
                                                    <span>{e.text.clone()}</span>
                                                </button></li>
                                            }
                                        }).collect_view())}
                                    </Show>
                                </ul>
                            }.into_any()
                        } else {
                            view! {
                                <div class="traffic-pane">
                                    {move || match (sel_link.get(), traffic_scope_all.get()) {
                                        (Some(li), false) => {
                                            let peer_code = link_states.with(|lst| {
                                                lst.get(li).and_then(|s| scenario.with_untracked(|sc| sc.nodes.get(s.peer_idx).map(|n| n.code.clone()))).unwrap_or_default()
                                            });
                                            view! {
                                                <div class="tf-scope-bar">
                                                    <span>{format!("{peer_code} 회선 전문만 표시")}</span>
                                                    <button class="text-action" on:click=move |_| traffic_scope_all.set(true)>"전체 보기"</button>
                                                </div>
                                            }.into_any()
                                        }
                                        _ => view! {
                                            <div class="tf-bar" role="group" aria-label="전문 트래픽 필터">
                                                <button class="tf-btn" class:active=move || traffic_filter.get() == TrafficFilter::All aria-pressed=move || (traffic_filter.get() == TrafficFilter::All).to_string() on:click=move |_| traffic_filter.set(TrafficFilter::All)>"전체"</button>
                                                <button class="tf-btn" class:active=move || traffic_filter.get() == TrafficFilter::Upper aria-pressed=move || (traffic_filter.get() == TrafficFilter::Upper).to_string() on:click=move |_| traffic_filter.set(TrafficFilter::Upper)>"상위"</button>
                                                <button class="tf-btn" class:active=move || traffic_filter.get() == TrafficFilter::Lower aria-pressed=move || (traffic_filter.get() == TrafficFilter::Lower).to_string() on:click=move |_| traffic_filter.set(TrafficFilter::Lower)>"하위"</button>
                                                <button class="tf-btn" class:active=move || traffic_filter.get() == TrafficFilter::C2 aria-pressed=move || (traffic_filter.get() == TrafficFilter::C2).to_string() on:click=move |_| traffic_filter.set(TrafficFilter::C2)>"교전"</button>
                                            </div>
                                        }.into_any(),
                                    }}
                                    <ul class="traffic-list" on:focusin=move |_| feed_focused.set(true) on:focusout=release_feed>
                                        {move || {
                                            let tf = traffic_filter.get();
                                            let scoped_li = if traffic_scope_all.get() { None } else { sel_link.get() };
                                            visible_traffic.with(|list| {
                                                list.iter()
                                                    .filter(|f| {
                                                        if let Some(li) = scoped_li {
                                                            return f.link_idx == li;
                                                        }
                                                        match tf {
                                                            TrafficFilter::All => true,
                                                            TrafficFilter::Upper => f.is_upper,
                                                            TrafficFilter::Lower => !f.is_upper,
                                                            TrafficFilter::C2 => f.is_c2,
                                                        }
                                                    })
                                                    .map(|f| {
                                                        let li = f.link_idx;
                                                        view! {
                                                            <li><button type="button" class="trf-row" class:c2=f.is_c2
                                                                on:click=move |_| { sel.set(None); sel_track.set(None); traffic_scope_all.set(false); sel_link.set(Some(li)); }>
                                                                <span class="trf-time">{f.time.clone()}</span>
                                                                <span class=format!("trf-dir {}", if f.dir == "TX" { "tx" } else { "rx" })>{f.dir}</span>
                                                                <span class="trf-route">{f.peer_code.clone()}</span>
                                                                <span class="trf-code">{f.msg_code}</span>
                                                                <span class="trf-msg" title=f.summary.clone()>{f.summary.clone()}</span>
                                                            </button></li>
                                                        }
                                                    })
                                                    .collect_view()
                                            })
                                        }}
                                    </ul>
                                </div>
                            }.into_any()
                        }}
                        </div>
                    </aside>
                </Show>
            </main>

            <footer class="bp-statusbar" aria-label="지도 상태 및 좌표">
                <div class="sb-left">
                    <span class="sb-coord">{move || match cursor_geo.get() {
                        Some((lat, lon)) => {
                            let ns = if lat >= 0.0 { "N" } else { "S" };
                            let ew = if lon >= 0.0 { "E" } else { "W" };
                            format!("WGS84  {:.2}°{}  {:.2}°{}", lat.abs(), ns, lon.abs(), ew)
                        }
                        None => {
                            let c = cam.get();
                            format!("CENTER {:.2}°N  {:.2}°E", c.lat0, c.lon0)
                        }
                    }}</span>
                    <span class="leg-sep">"|"</span>
                    <span class="sb-sync">{move || {
                        link_states.with(|ls| {
                            let tot = ls.iter().filter(|x| x.is_icc_direct).count();
                            let up = ls.iter().filter(|x| x.is_icc_direct && x.health != LinkHealth::Down).count();
                            let rate: u32 = ls.iter().filter(|x| x.is_icc_direct).map(|x| x.effective_rate()).sum();
                            format!("직결 {up}/{tot} · {rate}/s")
                        })
                    }}</span>
                </div>
                <div class="sb-center">
                    <span><i class="dot st-active"></i>"운용"</span>
                    <span><i class="dot st-normal"></i>"정상"</span>
                    <span><i class="dot st-watch"></i>"주의"</span>
                    <span class="leg-sep">"|"</span>
                    <span><i class="dot tz-detect"></i>"탐지"</span>
                    <span><i class="dot tz-track"></i>"추적"</span>
                    <span><i class="dot tz-engage"></i>"교전"</span>
                </div>
                <div class="sb-right">
                    <span class="sb-cam">{move || {
                        let c = cam.get();
                        format!("TILT {:.0}° · HDG {:.0}° · {:.1}x", c.tilt, c.heading, c.zoom)
                    }}</span>
                    <span class="leg-sep">"|"</span>
                    <span class="sb-hint">"좌클릭 이동 · 우클릭 3D 회전 · 더블클릭 초점"</span>
                </div>
            </footer>
        </div>
    }
}

fn main() {
    leptos::mount::mount_to_body(App);
}
