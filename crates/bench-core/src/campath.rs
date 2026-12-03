// SPDX-License-Identifier: GPL-3.0-or-later
//! The camera path player's plan: poses as rendered-camera frames, derived poses, keyframe
//! interpolation and the opt-in scouting survey. Platform-independent; the Windows side
//! (`bench_win::camera::play_path`) writes the planned frames into the game.
//!
//! A frame is the title's 64-byte rendered camera: four rows of four f32, right / forward / up /
//! position. The rows' w floats and the position's w (where the title keeps its sector words) are
//! never computed here: every frame made from a pose keeps those 16 bytes of its base pose, so a
//! write of the first 60 bytes can never tear the sector words.
//!
//! Poses come from the local camera map (captured bytes, one game build) or are derived in the path
//! from another pose by a generic shape (offset, yaw/pitch, heading or a look-at point), so the
//! repository holds shapes and the map holds the build-specific bytes.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::defs::TimelineEntry;

pub type Frame = [u8; 64];
type V3 = [f64; 3];

const RIGHT: usize = 0;
const FORWARD: usize = 4;
const UP: usize = 8;
const POS: usize = 12;
/// The floats a planned frame sets (rows' xyz and the position); the rest keep the base's bytes.
pub const WRITTEN_FLOATS: [usize; 12] = [0, 1, 2, 4, 5, 6, 8, 9, 10, 12, 13, 14];
/// Bytes the player rewrites every tick: everything before the position's w (sector words).
pub const TICK_BYTES: usize = 60;

fn getf(fr: &Frame, i: usize) -> f64 {
    f32::from_le_bytes([fr[i * 4], fr[i * 4 + 1], fr[i * 4 + 2], fr[i * 4 + 3]]) as f64
}

fn setf(fr: &mut Frame, i: usize, v: f64) {
    fr[i * 4..i * 4 + 4].copy_from_slice(&(v as f32).to_le_bytes());
}

fn v3(fr: &Frame, at: usize) -> V3 {
    [getf(fr, at), getf(fr, at + 1), getf(fr, at + 2)]
}

fn put3(fr: &mut Frame, at: usize, v: V3) {
    for (i, x) in v.iter().enumerate() {
        setf(fr, at + i, *x);
    }
}

fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn scale(a: V3, s: f64) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm(a: V3) -> V3 {
    let l = dot(a, a).sqrt();
    if l < 1e-12 {
        a
    } else {
        scale(a, 1.0 / l)
    }
}

/// Rodrigues: `v` turned `deg` degrees about the unit `axis` (counter-clockwise looking down it).
fn rot(v: V3, axis: V3, deg: f64) -> V3 {
    let (s, c) = deg.to_radians().sin_cos();
    add(add(scale(v, c), scale(cross(axis, v), s)), scale(axis, dot(axis, v) * (1.0 - c)))
}

/// A camera pose in world terms: position and the right / forward / up axes (a right-handed basis,
/// up = right x forward), plus the base frame whose untouched bytes it carries.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub pos: V3,
    pub right: V3,
    pub forward: V3,
    pub up: V3,
    pub base: Frame,
}

impl Pose {
    pub fn from_frame(fr: &Frame) -> Pose {
        Pose { pos: v3(fr, POS), right: v3(fr, RIGHT), forward: v3(fr, FORWARD), up: v3(fr, UP), base: *fr }
    }

    pub fn to_frame(&self) -> Frame {
        let mut fr = self.base;
        put3(&mut fr, RIGHT, self.right);
        put3(&mut fr, FORWARD, self.forward);
        put3(&mut fr, UP, self.up);
        put3(&mut fr, POS, self.pos);
        fr
    }

    /// Axes looking along `forward` with world Z up and no roll (the title's own convention:
    /// right = forward x Z, up = right x forward).
    fn looking(&self, forward: V3) -> Pose {
        let f = norm(forward);
        let r = norm(cross(f, [0.0, 0.0, 1.0]));
        Pose { right: r, forward: f, up: cross(r, f), ..*self }
    }

    fn quat(&self) -> Quat {
        Quat::from_axes(self.right, self.forward, self.up)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Quat([f64; 4]); // w, x, y, z

impl Quat {
    /// The rotation whose matrix columns are r, f, u.
    fn from_axes(r: V3, f: V3, u: V3) -> Quat {
        let (m00, m01, m02, m10, m11, m12, m20, m21, m22) = (r[0], f[0], u[0], r[1], f[1], u[1], r[2], f[2], u[2]);
        let tr = m00 + m11 + m22;
        let q = if tr > 0.0 {
            let s = (tr + 1.0).sqrt() * 2.0;
            [0.25 * s, (m21 - m12) / s, (m02 - m20) / s, (m10 - m01) / s]
        } else if m00 > m11 && m00 > m22 {
            let s = (1.0 + m00 - m11 - m22).sqrt() * 2.0;
            [(m21 - m12) / s, 0.25 * s, (m01 + m10) / s, (m02 + m20) / s]
        } else if m11 > m22 {
            let s = (1.0 + m11 - m00 - m22).sqrt() * 2.0;
            [(m02 - m20) / s, (m01 + m10) / s, 0.25 * s, (m12 + m21) / s]
        } else {
            let s = (1.0 + m22 - m00 - m11).sqrt() * 2.0;
            [(m10 - m01) / s, (m02 + m20) / s, (m12 + m21) / s, 0.25 * s]
        };
        Quat(q).normalized()
    }

    fn normalized(self) -> Quat {
        let l = self.0.iter().map(|x| x * x).sum::<f64>().sqrt();
        Quat(self.0.map(|x| x / l))
    }

    fn axes(&self) -> (V3, V3, V3) {
        let [w, x, y, z] = self.0;
        let r = [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + w * z), 2.0 * (x * z - w * y)];
        let f = [2.0 * (x * y - w * z), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + w * x)];
        let u = [2.0 * (x * z + w * y), 2.0 * (y * z - w * x), 1.0 - 2.0 * (x * x + y * y)];
        (r, f, u)
    }

    /// Spherical-linear, the short way round.
    fn slerp(a: Quat, b: Quat, t: f64) -> Quat {
        let mut b = b.0;
        let mut d: f64 = a.0.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
        if d < 0.0 {
            b = b.map(|x| -x);
            d = -d;
        }
        if d > 0.9995 {
            return Quat([0, 1, 2, 3].map(|i| a.0[i] + (b[i] - a.0[i]) * t)).normalized();
        }
        let th = d.acos();
        let (sa, sb) = (((1.0 - t) * th).sin() / th.sin(), (t * th).sin() / th.sin());
        Quat([0, 1, 2, 3].map(|i| a.0[i] * sa + b[i] * sb)).normalized()
    }
}

// ------------------------------------------------------------------ derived poses

fn vec3_of(v: &Value) -> Option<V3> {
    let a = v.as_array()?;
    (a.len() == 3).then(|| [a[0].as_f64().unwrap_or(0.0), a[1].as_f64().unwrap_or(0.0), a[2].as_f64().unwrap_or(0.0)])
}

/// Apply a path pose's `derive` (see the camera-path schema 1.2.0) to its base pose:
/// `offset_m` (world, or `offset_frame: "camera"` for right / forward / up of the base), then the
/// orientation: `look_at_offset_m` (a point relative to the base position), or `heading_deg`
/// (+ `pitch_deg`, absolute, from world +X counter-clockwise), or `yaw_deg` / `pitch_deg` turning
/// the base's own axes (yaw about world Z, then pitch about the turned right axis).
pub fn derive(base: &Frame, spec: &Value) -> Result<Frame, String> {
    let b = Pose::from_frame(base);
    let off = spec.get("offset_m").and_then(vec3_of).unwrap_or([0.0; 3]);
    let off = match spec.get("offset_frame").and_then(|v| v.as_str()).unwrap_or("world") {
        "world" => off,
        "camera" => add(add(scale(b.right, off[0]), scale(b.forward, off[1])), scale(b.up, off[2])),
        o => return Err(format!("derive: offset_frame {o:?} (world or camera)")),
    };
    let mut p = Pose { pos: add(b.pos, off), ..b };
    let pitch = spec.get("pitch_deg").and_then(|v| v.as_f64()).unwrap_or(0.0);
    if let Some(at) = spec.get("look_at_offset_m").and_then(vec3_of) {
        let target = add(b.pos, at);
        let d = sub(target, p.pos);
        if dot(d, d) < 1e-6 {
            return Err("derive: look_at_offset_m is where the camera is".into());
        }
        p = p.looking(d);
    } else if let Some(h) = spec.get("heading_deg").and_then(|v| v.as_f64()) {
        let (hr, pr) = (h.to_radians(), pitch.to_radians());
        p = p.looking([hr.cos() * pr.cos(), hr.sin() * pr.cos(), pr.sin()]);
    } else {
        let yaw = spec.get("yaw_deg").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let z = [0.0, 0.0, 1.0];
        let (r, f, u) = (rot(b.right, z, yaw), rot(b.forward, z, yaw), rot(b.up, z, yaw));
        let (f, u) = if pitch != 0.0 { (rot(f, r, pitch), rot(u, r, pitch)) } else { (f, u) };
        p = Pose { right: r, forward: f, up: u, ..p };
    }
    Ok(p.to_frame())
}

/// Every pose with bytes: the camera map's own (they win), then the path's derived poses and
/// `extra` (name, pose object with `derive`), resolved from their bases. Returns the frames and
/// the problems (unknown bases, cycles, bad specs); a pose with neither stays absent.
pub fn resolve_poses(path_poses: &Value, map: &BTreeMap<String, Vec<u8>>, extra: &[(String, Value)]) -> (BTreeMap<String, Frame>, Vec<String>) {
    let mut specs: BTreeMap<String, Value> = BTreeMap::new();
    if let Some(o) = path_poses.as_object() {
        for (k, v) in o {
            if let Some(d) = v.get("derive").filter(|d| !d.is_null()) {
                specs.insert(k.clone(), d.clone());
            }
        }
    }
    for (k, v) in extra {
        if let Some(d) = v.get("derive") {
            specs.insert(k.clone(), d.clone());
        }
    }
    let mut out: BTreeMap<String, Frame> = BTreeMap::new();
    let mut problems = vec![];
    for (k, b) in map {
        match <Frame>::try_from(b.as_slice()) {
            Ok(f) => {
                out.insert(k.clone(), f);
            }
            Err(_) => problems.push(format!("pose {k}: the camera map holds {} bytes, a frame is 64", b.len())),
        }
    }
    // derived poses whose base resolves, repeated until nothing changes (chains, no cycles)
    loop {
        let mut progressed = false;
        for (k, s) in &specs {
            if out.contains_key(k) {
                continue;
            }
            let Some(from) = s.get("from").and_then(|v| v.as_str()) else { continue };
            if let Some(base) = out.get(from).copied() {
                match derive(&base, s) {
                    Ok(f) => {
                        out.insert(k.clone(), f);
                        progressed = true;
                    }
                    Err(e) => problems.push(format!("pose {k}: {e}")),
                }
            }
        }
        if !progressed {
            break;
        }
    }
    for (k, s) in &specs {
        if !out.contains_key(k) && !problems.iter().any(|p| p.starts_with(&format!("pose {k}:"))) {
            problems.push(format!("pose {k}: its base {:?} has no bytes (not in the camera map, not derivable)", s.get("from").and_then(|v| v.as_str()).unwrap_or("")));
        }
    }
    (out, problems)
}

// ------------------------------------------------------------------ interpolation

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Interp {
    Linear,
    CatmullRom,
}

impl Interp {
    pub fn parse(s: &str) -> Interp {
        if s == "catmull_rom" {
            Interp::CatmullRom
        } else {
            Interp::Linear
        }
    }
}

/// A move: keyframes (seconds from the segment start, pose) all in one sector.
#[derive(Clone, Debug, PartialEq)]
pub struct Move {
    keys: Vec<(f64, Pose, Quat)>,
    interp: Interp,
}

impl Move {
    pub fn new(keys: &[(f64, Frame)], interp: Interp) -> Result<Move, String> {
        if keys.len() < 2 {
            return Err("a move needs two keyframes".into());
        }
        if keys.windows(2).any(|w| w[1].0 < w[0].0) {
            return Err("keyframes out of order".into());
        }
        let w0 = &keys[0].1[60..64];
        if keys.iter().any(|k| &k.1[60..64] != w0) {
            return Err("keyframes in different sectors (the position's w words differ): split the move".into());
        }
        Ok(Move { keys: keys.iter().map(|(t, f)| { let p = Pose::from_frame(f); (*t, p, p.quat()) }).collect(), interp })
    }

    pub fn duration(&self) -> f64 {
        self.keys.last().unwrap().0
    }

    /// The planned frame `t` seconds into the move (clamped to its keyframes).
    pub fn at(&self, t: f64) -> Frame {
        let k = &self.keys;
        let t = t.clamp(k[0].0, k[k.len() - 1].0);
        let i = (0..k.len() - 1).find(|&i| t <= k[i + 1].0).unwrap_or(k.len() - 2);
        let span = k[i + 1].0 - k[i].0;
        let u = if span > 0.0 { (t - k[i].0) / span } else { 1.0 };
        let (p1, p2) = (k[i].1.pos, k[i + 1].1.pos);
        let pos = match self.interp {
            Interp::Linear => add(p1, scale(sub(p2, p1), u)),
            Interp::CatmullRom => {
                let p0 = if i > 0 { k[i - 1].1.pos } else { p1 };
                let p3 = if i + 2 < k.len() { k[i + 2].1.pos } else { p2 };
                let (u2, u3) = (u * u, u * u * u);
                [0, 1, 2].map(|c| 0.5 * (2.0 * p1[c] + (-p0[c] + p2[c]) * u + (2.0 * p0[c] - 5.0 * p1[c] + 4.0 * p2[c] - p3[c]) * u2
                    + (-p0[c] + 3.0 * p1[c] - 3.0 * p2[c] + p3[c]) * u3))
            }
        };
        let (r, f, up) = Quat::slerp(k[i].2, k[i + 1].2, u).axes();
        Pose { pos, right: r, forward: f, up, base: k[0].1.base }.to_frame()
    }
}

// ------------------------------------------------------------------ the plan

#[derive(Clone, Debug, PartialEq)]
pub enum SegPlan {
    /// Hold these bytes (None: the pose has no bytes; the frame keeps what it holds).
    Hold(Option<Frame>),
    Move(Move),
    /// A move that cannot be played (missing keyframe bytes, different sectors): nothing is written.
    Unavailable(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlanSeg {
    pub id: String,
    pub start: f64,
    pub end: f64,
    pub pose: String,
    pub plan: SegPlan,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CameraPlan {
    pub segs: Vec<PlanSeg>,
}

impl CameraPlan {
    /// The plan of a timeline: `interp(segment id)` names a move's interpolation; `poses` from
    /// [`resolve_poses`].
    pub fn build(timeline: &[TimelineEntry], interp: impl Fn(&str) -> String, poses: &BTreeMap<String, Frame>) -> CameraPlan {
        let segs = timeline.iter().map(|e| {
            let plan = if e.kind == "move" {
                let keys: Vec<(f64, Option<Frame>, String)> = e.keyframes.as_ref().and_then(|k| k.as_array()).into_iter().flatten()
                    .map(|k| { let n = k["pose"].as_str().unwrap_or("").to_string(); (k["t_s"].as_f64().unwrap_or(0.0), poses.get(&n).copied(), n) }).collect();
                let missing: Vec<&str> = keys.iter().filter(|k| k.1.is_none()).map(|k| k.2.as_str()).collect();
                if !missing.is_empty() {
                    SegPlan::Unavailable(format!("no bytes for keyframe pose(s) {}", missing.join(", ")))
                } else {
                    let ks: Vec<(f64, Frame)> = keys.iter().map(|k| (k.0, k.1.unwrap())).collect();
                    match Move::new(&ks, Interp::parse(&interp(&e.id))) {
                        Ok(m) => SegPlan::Move(m),
                        Err(r) => SegPlan::Unavailable(r),
                    }
                }
            } else {
                SegPlan::Hold(poses.get(&e.pose).copied())
            };
            PlanSeg { id: e.id.clone(), start: e.start, end: e.end, pose: e.pose.clone(), plan }
        }).collect();
        CameraPlan { segs }
    }

    /// The segment containing `t` (seconds from t0) and its planned frame there.
    pub fn at(&self, t: f64) -> Option<(usize, Option<Frame>)> {
        let i = self.segs.iter().position(|s| s.start <= t && t < s.end)?;
        let s = &self.segs[i];
        Some((i, match &s.plan {
            SegPlan::Hold(f) => *f,
            SegPlan::Move(m) => Some(m.at(t - s.start)),
            SegPlan::Unavailable(_) => None,
        }))
    }

    pub fn end(&self) -> f64 {
        self.segs.iter().map(|s| s.end).fold(0.0, f64::max)
    }
}

/// Largest absolute float difference over the floats a plan sets (rows' xyz and position).
pub fn deviation(a: &[u8], b: &Frame) -> f64 {
    if a.len() < 64 {
        return f64::INFINITY;
    }
    let a: &Frame = a[..64].try_into().unwrap();
    WRITTEN_FLOATS.iter().map(|&i| (getf(a, i) - getf(b, i)).abs()).fold(0.0, f64::max)
}

/// World-ish summary of a frame for logs: position, forward (rounded).
pub fn describe(fr: &Frame) -> Value {
    let r = |v: V3, d: i32| v.map(|x| (x * 10f64.powi(d)).round() / 10f64.powi(d));
    json!({"position": r(v3(fr, POS), 4), "forward": r(v3(fr, FORWARD), 5), "up": r(v3(fr, UP), 5)})
}

// ------------------------------------------------------------------ scouting

/// The opt-in scouting survey (config `[scout]`): candidate poses around the spawn, held after the
/// fixed timeline so a launch's video can show which outdoor and moving views are usable.
#[derive(Clone, Debug, PartialEq)]
pub struct ScoutParams {
    pub base_pose: String,
    pub directions: u32,
    pub distances_m: Vec<f64>,
    pub height_m: f64,
    /// "back": look at the base position (the house); "out": look along the outward direction.
    pub looks: Vec<String>,
    pub out_pitch_deg: f64,
    pub hold_s: f64,
    pub moves: bool,
    pub move_s: f64,
}

impl Default for ScoutParams {
    fn default() -> Self {
        ScoutParams { base_pose: "kitchen".into(), directions: 8, distances_m: vec![15.0, 35.0], height_m: 3.0,
            looks: vec!["back".into(), "out".into()], out_pitch_deg: -5.0, hold_s: 4.5, moves: true, move_s: 8.0 }
    }
}

impl ScoutParams {
    /// From the config's `[scout]` table (JSON form); missing keys take the defaults.
    pub fn from_config(v: &Value) -> ScoutParams {
        let d = ScoutParams::default();
        let fl = |k: &str, def: f64| v.get(k).and_then(|x| x.as_f64()).unwrap_or(def);
        ScoutParams {
            base_pose: v.get("base_pose").and_then(|x| x.as_str()).unwrap_or(&d.base_pose).to_string(),
            directions: v.get("directions").and_then(|x| x.as_u64()).map(|x| x as u32).unwrap_or(d.directions).clamp(1, 36),
            distances_m: v.get("distances_m").and_then(|x| x.as_array()).map(|a| a.iter().filter_map(|x| x.as_f64()).collect()).unwrap_or(d.distances_m),
            height_m: fl("height_m", d.height_m),
            looks: v.get("looks").and_then(|x| x.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or(d.looks),
            out_pitch_deg: fl("out_pitch_deg", d.out_pitch_deg),
            hold_s: fl("hold_s", d.hold_s).max(1.0),
            moves: v.get("moves").and_then(|x| x.as_bool()).unwrap_or(d.moves),
            move_s: fl("move_s", d.move_s).max(2.0),
        }
    }
}

/// The survey: (timeline entries from `start`, pose objects with `derive` for [`resolve_poses`],
/// interpolation per move id). Static candidates first, nearest ring first; then moves.
pub fn scout_survey(p: &ScoutParams, start: f64) -> (Vec<TimelineEntry>, Vec<(String, Value)>, BTreeMap<String, String>) {
    let mut entries = vec![];
    let mut poses: Vec<(String, Value)> = vec![];
    let mut interp = BTreeMap::new();
    let mut t = start;
    let base = &p.base_pose;
    let ring = |d: f64, az: f64, h: f64| json!([round3(d * az.to_radians().cos()), round3(d * az.to_radians().sin()), h]);
    for &d in &p.distances_m {
        for k in 0..p.directions {
            let az = 360.0 * k as f64 / p.directions as f64;
            for look in &p.looks {
                let name = format!("scout-d{}-az{:03}-{look}", d.round() as i64, az.round() as i64);
                let derive = match look.as_str() {
                    "back" => json!({"from": base, "offset_m": ring(d, az, p.height_m), "look_at_offset_m": [0, 0, 0]}),
                    _ => json!({"from": base, "offset_m": ring(d, az, p.height_m), "heading_deg": az, "pitch_deg": p.out_pitch_deg}),
                };
                poses.push((name.clone(), json!({"derive": derive})));
                entries.push(TimelineEntry { id: name.clone(), kind: "hold".into(), measured: false, start: t, end: t + p.hold_s, pose: name,
                    keyframes: None, shot: None, role: "scout".into() });
                t += p.hold_s;
            }
        }
    }
    if p.moves {
        let m = p.move_s;
        // (name, interpolation, keyframe derives at 0, m/2, m)
        let near = p.distances_m.first().copied().unwrap_or(15.0).max(5.0);
        let orbit = |a0: f64| -> Vec<Value> {
            [a0, a0 + 45.0, a0 + 90.0].iter().map(|&az| json!({"from": base, "offset_m": ring(near, az, p.height_m), "look_at_offset_m": [0, 0, 0]})).collect()
        };
        let moves: Vec<(&str, &str, Vec<Value>)> = vec![
            ("scout-move-indoor-pan-wide", "linear", [-60.0, 0.0, 60.0].iter().map(|y| json!({"from": base, "yaw_deg": y})).collect()),
            ("scout-move-indoor-dolly", "catmull_rom", [0.0, 1.0, 2.0].iter().map(|f| json!({"from": base, "offset_m": [0, f, 0], "offset_frame": "camera"})).collect()),
            ("scout-move-outdoor-orbit-a", "catmull_rom", orbit(0.0)),
            ("scout-move-outdoor-orbit-b", "catmull_rom", orbit(180.0)),
        ];
        for (name, ip, derives) in moves {
            let mut keys = vec![];
            for (i, dv) in derives.into_iter().enumerate() {
                let kn = format!("{name}-k{i}");
                poses.push((kn.clone(), json!({"derive": dv})));
                keys.push(json!({"t_s": m * i as f64 / 2.0, "pose": kn}));
            }
            interp.insert(name.to_string(), ip.to_string());
            entries.push(TimelineEntry { id: name.into(), kind: "move".into(), measured: false, start: t, end: t + m,
                pose: format!("{name}-k0"), keyframes: Some(Value::Array(keys)), shot: None, role: "scout".into() });
            t += m;
        }
    }
    (entries, poses, interp)
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame: identity-ish axes turned by `yaw` about Z, at `pos`, sector words 0x1234/0x5678.
    fn frame(yaw: f64, pos: V3) -> Frame {
        let z = [0.0, 0.0, 1.0];
        let p = Pose { pos, right: rot([1.0, 0.0, 0.0], z, yaw), forward: rot([0.0, 1.0, 0.0], z, yaw), up: z, base: {
            let mut b = [0u8; 64];
            b[60..64].copy_from_slice(&[0x34, 0x12, 0x78, 0x56]);
            b
        } };
        p.to_frame()
    }

    fn close(a: V3, b: V3, tol: f64) -> bool {
        (0..3).all(|i| (a[i] - b[i]).abs() <= tol)
    }

    #[test]
    fn derive_yaw_offset_heading_look_at_keep_the_sector_words() {
        let base = frame(0.0, [10.0, 20.0, 5.0]);
        let y = derive(&base, &json!({"from": "b", "yaw_deg": 90})).unwrap();
        assert!(close(v3(&y, FORWARD), [-1.0, 0.0, 0.0], 1e-6), "{:?}", v3(&y, FORWARD));
        assert!(close(v3(&y, RIGHT), [0.0, 1.0, 0.0], 1e-6));
        assert_eq!(&y[60..64], &base[60..64]);
        let o = derive(&base, &json!({"from": "b", "offset_m": [3, 4, 3], "look_at_offset_m": [0, 0, 0]})).unwrap();
        assert!(close(v3(&o, POS), [13.0, 24.0, 8.0], 1e-5));
        let f = v3(&o, FORWARD);
        assert!(close(f, norm([-3.0, -4.0, -3.0]), 1e-6), "{f:?}");
        // a proper rotation: up = right x forward, all unit
        let (r, u) = (v3(&o, RIGHT), v3(&o, UP));
        assert!(close(cross(r, f), u, 1e-6) && (dot(u, u) - 1.0).abs() < 1e-6 && u[2] > 0.0);
        let h = derive(&base, &json!({"from": "b", "heading_deg": 180, "pitch_deg": 0})).unwrap();
        assert!(close(v3(&h, FORWARD), [-1.0, 0.0, 0.0], 1e-6));
        let c = derive(&base, &json!({"from": "b", "offset_m": [0, 2, 0], "offset_frame": "camera", "yaw_deg": 0})).unwrap();
        assert!(close(v3(&c, POS), [10.0, 22.0, 5.0], 1e-5));
        assert_eq!(&c[60..64], &base[60..64]);
    }

    #[test]
    fn derived_axes_match_the_title_convention() {
        // the kitchen pose's axes (published in paths/standard.json): right = forward x Z; its
        // captured up has a 0.16 degree roll that a derived (roll-free) pose drops
        let f = [0.81592, -0.55735, -0.15374];
        let p = Pose { pos: [0.0; 3], right: [0.0; 3], forward: [0.0; 3], up: [0.0; 3], base: [0; 64] }.looking(f);
        assert!(close(p.right, [-0.56441, -0.82549, 0.0], 2e-3), "{:?}", p.right);
        assert!(close(p.up, [0.12537, -0.08903, 0.98811], 5e-3), "{:?}", p.up);
    }

    #[test]
    fn moves_hit_their_keyframes_and_are_smooth() {
        let k = [(0.0, frame(-30.0, [0.0, 0.0, 0.0])), (10.0, frame(0.0, [5.0, 0.0, 0.0])), (20.0, frame(30.0, [10.0, 2.0, 0.0]))];
        for interp in [Interp::Linear, Interp::CatmullRom] {
            let m = Move::new(&k, interp).unwrap();
            for (t, f) in &k {
                assert!(deviation(&m.at(*t), f) < 1e-5, "{interp:?} at {t}");
            }
            // yaw goes monotonically from -30 to +30, steps bounded (no jumps)
            let mut last: Option<Frame> = None;
            let mut prev_yaw = -1e9;
            for i in 0..=2000 {
                let fr = m.at(i as f64 * 0.01);
                let fw = v3(&fr, FORWARD);
                let yaw = (-fw[0]).atan2(fw[1]).to_degrees();
                assert!(yaw >= prev_yaw - 1e-4, "{interp:?}: yaw went back at {i}");
                prev_yaw = yaw;
                if let Some(l) = last {
                    assert!(deviation(&fr, &l) < 0.02, "{interp:?}: a jump at {i}");
                }
                assert_eq!(&fr[60..64], &k[0].1[60..64]);
                last = Some(fr);
            }
        }
        let mut other = frame(0.0, [0.0; 3]);
        other[60] ^= 1;
        assert!(Move::new(&[(0.0, k[0].1), (1.0, other)], Interp::Linear).is_err(), "different sectors");
    }

    #[test]
    fn plan_and_resolution() {
        let mut map = BTreeMap::new();
        map.insert("kitchen".to_string(), frame(0.0, [1.0, 2.0, 3.0]).to_vec());
        let path_poses = json!({
            "kitchen": {"position_m": null},
            "pan-a": {"derive": {"from": "kitchen", "yaw_deg": -30}},
            "pan-b": {"derive": {"from": "pan-a", "yaw_deg": 60}},
            "street": {"position_m": null},
            "orphan": {"derive": {"from": "nowhere"}}
        });
        let (poses, problems) = resolve_poses(&path_poses, &map, &[]);
        assert!(poses.contains_key("pan-a") && poses.contains_key("pan-b") && !poses.contains_key("street"));
        assert_eq!(problems.len(), 1, "{problems:?}");
        let tl = vec![
            TimelineEntry { id: "h".into(), kind: "hold".into(), measured: false, start: 0.0, end: 5.0, pose: "kitchen".into(), keyframes: None, shot: None, role: "settle".into() },
            TimelineEntry { id: "m".into(), kind: "move".into(), measured: true, start: 5.0, end: 15.0, pose: "pan-a".into(),
                keyframes: Some(json!([{"t_s": 0, "pose": "pan-a"}, {"t_s": 10, "pose": "pan-b"}])), shot: None, role: "measure".into() },
            TimelineEntry { id: "u".into(), kind: "move".into(), measured: true, start: 15.0, end: 20.0, pose: "street".into(),
                keyframes: Some(json!([{"t_s": 0, "pose": "street"}, {"t_s": 5, "pose": "pan-a"}])), shot: None, role: "measure".into() },
        ];
        let plan = CameraPlan::build(&tl, |_| "linear".into(), &poses);
        assert_eq!(plan.at(1.0).unwrap().1, Some(poses["kitchen"]));
        assert!(deviation(&plan.at(10.0).unwrap().1.unwrap(), &frame(0.0, [1.0, 2.0, 3.0])) < 1e-5, "half way: yaw 0");
        assert!(matches!(plan.segs[2].plan, SegPlan::Unavailable(_)));
        assert_eq!(plan.at(16.0).unwrap().1, None);
        assert_eq!(plan.at(25.0), None);
    }

    #[test]
    fn scout_survey_fits_three_minutes_and_resolves() {
        let p = ScoutParams::default();
        let (entries, poses, interp) = scout_survey(&p, 235.0);
        let statics = entries.iter().filter(|e| e.kind == "hold").count();
        assert_eq!(statics, 32);
        assert_eq!(entries.iter().filter(|e| e.kind == "move").count(), 4);
        let total = entries.last().unwrap().end - 235.0;
        assert!(total <= 180.0, "{total}");
        let mut map = BTreeMap::new();
        map.insert("kitchen".to_string(), frame(300.0, [-16.6, -26.5, 7.6]).to_vec());
        let (frames, problems) = resolve_poses(&json!({}), &map, &poses);
        assert!(problems.is_empty(), "{problems:?}");
        let plan = CameraPlan::build(&entries, |id| interp.get(id).cloned().unwrap_or_default(), &frames);
        assert!(plan.segs.iter().all(|s| !matches!(s.plan, SegPlan::Unavailable(_))));
        // a look-back candidate 15 m east, 3 m up, looks west and down at the spawn
        let e = &frames["scout-d15-az000-back"];
        assert!(close(v3(e, POS), [-1.6, -26.5, 10.6], 1e-3), "{:?}", v3(e, POS));
        let f = v3(e, FORWARD);
        assert!(f[0] < -0.9 && f[2] < -0.15, "{f:?}");
        assert_eq!(ScoutParams::from_config(&json!({"hold_s": 6, "directions": 4})).hold_s, 6.0);
    }
}
