//! 시나리오 JSON 수신·파싱 및 초기 상태/배치 적용 모듈.
//! 추후 외부 연동부(WebSocket / HTTP / IPC)에서 시나리오 JSON을 수신하면
//! `Scenario::from_json`으로 파싱해 반응형 시그널에 그대로 적용한다.
use serde::{Deserialize, Serialize};

use crate::symbols::*;

pub const DEFAULT_SCENARIO_JSON: &str = include_str!("scenario_default.json");

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Sensor,
    Upper,
    Center,
    Icc,
    Ecs,
    Radar,
    Launcher,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Sensor => "상위 탐지",
            Kind::Upper => "최상위 통제",
            Kind::Center => "미사일방어 통제",
            Kind::Icc => "기준 제대",
            Kind::Ecs => "하위 통제",
            Kind::Radar => "다기능레이더",
            Kind::Launcher => "발사대",
        }
    }

    pub fn symbol(self, code: &str) -> &'static MilSym {
        match (self, code) {
            (Kind::Sensor, "R2") => &SYM_R2,
            (Kind::Sensor, "R3") => &SYM_R3,
            (Kind::Sensor, _) => &SYM_R1,
            (Kind::Upper, _) | (Kind::Center, _) => &SYM_OC,
            (Kind::Icc, _) => &SYM_IC,
            (Kind::Ecs, _) => &SYM_E,
            (Kind::Radar, _) => &SYM_M,
            (Kind::Launcher, _) => &SYM_V,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Active,
    Normal,
    Watch,
    Standby,
}

impl Status {
    pub fn class(self) -> &'static str {
        match self {
            Status::Active => "st-active",
            Status::Normal => "st-normal",
            Status::Watch => "st-watch",
            Status::Standby => "st-standby",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct NodePos {
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
    #[serde(default)]
    pub lat: Option<f64>,
    #[serde(default)]
    pub lon: Option<f64>,
}

impl NodePos {
    /// WGS84 (lat, lon) 반환. lat/lon이 없으면 기존 SVG (x, y)를 역투영한다.
    pub fn to_latlon(&self) -> (f64, f64) {
        if let (Some(lat), Some(lon)) = (self.lat, self.lon) {
            return (lat, lon);
        }
        if let (Some(x), Some(y)) = (self.x, self.y) {
            let lon = 124.0 + (x - 30.6) * (7.0 / 246.1);
            let lat = 33.0 + (484.2 - y) * (10.0 / 461.2);
            return (lat, lon);
        }
        (36.45, 127.45)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RadarSector {
    pub radius: f64,
    #[serde(default)]
    pub range_km: Option<f64>,
    pub bearing_deg: f64,
    pub sweep_deg: f64,
    pub spec_label: String,
}

impl RadarSector {
    pub fn effective_range_km(&self) -> f64 {
        self.range_km.unwrap_or_else(|| self.radius * 3.2)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ScenarioNode {
    pub code: String,
    pub name: String,
    pub sw_unit: String,
    pub kind: Kind,
    pub link_role: String,
    pub status: Status,
    pub pos: NodePos,
    #[serde(default)]
    pub altitude_ft: Option<u32>,
    #[serde(default)]
    pub radar: Option<RadarSector>,
    #[serde(default)]
    pub max_launchers: Option<u8>,
    pub cap_label: String,
    pub cap_value: String,
    pub latency_ms: u16,
    pub uptime: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ScenarioLink {
    pub a: String,
    pub b: String,
    pub label: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ScenarioTrack {
    pub id: String,
    pub callsign: String,
    pub track_type: String,
    pub start: NodePos,
    pub heading_deg: f64,
    pub speed: f64,
    pub altitude_ft: u32,
    pub speed_kts: u16,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Scenario {
    pub scenario_id: String,
    pub title: String,
    pub start_time_utc: String,
    pub nodes: Vec<ScenarioNode>,
    pub links: Vec<ScenarioLink>,
    #[serde(default)]
    pub tracks: Vec<ScenarioTrack>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedLink {
    pub a: usize,
    pub b: usize,
    pub label: String,
}

impl Scenario {
    pub fn from_json(raw: &str) -> Result<Self, String> {
        let sc: Scenario = serde_json::from_str(raw).map_err(|e| {
            format!(
                "시나리오 JSON 형식 오류 ({}행 {}열): {}. 필드명·쉼표·따옴표를 확인하세요.",
                e.line(),
                e.column(),
                e
            )
        })?;
        if sc.nodes.is_empty() {
            return Err("시나리오에 제대/자산 노드(nodes)가 1개 이상 필요합니다.".to_string());
        }
        let mut seen = std::collections::HashSet::new();
        for n in &sc.nodes {
            if n.code.trim().is_empty() {
                return Err(format!("노드 '{}'의 코드(code)가 비어 있습니다.", n.name));
            }
            if !seen.insert(n.code.as_str()) {
                return Err(format!("중복된 노드 코드 '{}'가 있습니다.", n.code));
            }
        }
        for l in &sc.links {
            if !seen.contains(l.a.as_str()) {
                return Err(format!("연동 정의 오류: 출발 코드 '{}'가 nodes 목록에 없습니다.", l.a));
            }
            if !seen.contains(l.b.as_str()) {
                return Err(format!("연동 정의 오류: 도착 코드 '{}'가 nodes 목록에 없습니다.", l.b));
            }
        }
        Ok(sc)
    }

    pub fn resolved_links(&self) -> Vec<ResolvedLink> {
        self.links
            .iter()
            .filter_map(|l| {
                let a = self.nodes.iter().position(|n| n.code == l.a)?;
                let b = self.nodes.iter().position(|n| n.code == l.b)?;
                Some(ResolvedLink {
                    a,
                    b,
                    label: l.label.clone(),
                })
            })
            .collect()
    }

    pub fn default_selected_index(&self) -> Option<usize> {
        self.nodes
            .iter()
            .position(|n| n.kind == Kind::Icc)
            .or(if self.nodes.is_empty() { None } else { Some(0) })
    }
}
