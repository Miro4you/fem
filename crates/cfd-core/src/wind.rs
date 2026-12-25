//! Umströmung: Windkanal um das Bauteil legen. Der Kasten ist das Hintergrundnetz selbst, seine Seiten sind die Ränder.

use serde::{Deserialize, Serialize};

use crate::case::{Boundary, BoundaryKind, FlowCase, Layers, Setup, Turbulence, AUTO_CELLS, MAX_CELLS};
use crate::fluid::Fluid;
use crate::surface::{cross, dot, sub, Surface};
use crate::{CfdError, Result};

type P = [f64; 3];

/// Richtung entlang einer Achse
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Direction {
    #[serde(rename = "x")]
    X,
    #[serde(rename = "-x")]
    MinusX,
    #[serde(rename = "y")]
    Y,
    #[serde(rename = "-y")]
    MinusY,
    #[serde(rename = "z")]
    Z,
    #[serde(rename = "-z")]
    MinusZ,
}

impl Direction {
    pub fn axis(self) -> usize {
        match self {
            Direction::X | Direction::MinusX => 0,
            Direction::Y | Direction::MinusY => 1,
            Direction::Z | Direction::MinusZ => 2,
        }
    }
    pub fn positive(self) -> bool {
        matches!(self, Direction::X | Direction::Y | Direction::Z)
    }
    pub fn vector(self) -> P {
        let mut v = [0.0; 3];
        v[self.axis()] = if self.positive() { 1.0 } else { -1.0 };
        v
    }
}

fn wind_x() -> Direction {
    Direction::X
}
fn up_z() -> Direction {
    Direction::Z
}
fn calm() -> f64 {
    0.01
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ground {
    /// frei in der Luft
    #[default]
    None,
    /// stehender Boden (Gebäude, Prüfstand)
    Fixed,
    /// Boden läuft mit dem Wind mit (fahrendes Fahrzeug)
    Moving,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wind {
    /// Windgeschwindigkeit [m/s]
    pub velocity: f64,
    /// dahin weht der Wind
    #[serde(default = "wind_x")]
    pub direction: Direction,
    #[serde(default = "up_z")]
    pub up: Direction,
    #[serde(default)]
    pub ground: Ground,
    /// Abstand des Teils vom Boden [mm]
    #[serde(default)]
    pub gap: f64,
    /// Turbulenzgrad des Windes (0,01 = 1 %)
    #[serde(default = "calm")]
    pub intensity: f64,
}

/// Fertig ausgelegter Windkanal
#[derive(Debug, Clone, Serialize)]
pub struct Tunnel {
    /// Kasten [mm]
    pub lo: P,
    pub hi: P,
    /// Zellen des Hintergrundnetzes
    pub cells: [usize; 3],
    /// Windrichtung und Hochachse
    pub direction: Direction,
    pub up: Direction,
    pub velocity: f64,
    pub ground: Ground,
    pub gap: f64,
    /// So oft sind die Zellen am Bauteil gegenüber dem Hintergrund halbiert
    pub level: u8,
    /// Bereiche feiner Zellen von innen nach außen, jeder eine Stufe gröber
    pub zones: Vec<[P; 2]>,
    /// Stirnfläche: Schatten des Teils in Windrichtung [mm²]
    pub frontal: f64,
    /// Bauteil hat gekrümmte Flächen (die Ablösestelle ist dann nicht durch Kanten festgelegt)
    pub curved: bool,
}

/// Verfeinerungsstufen vom Kasten bis zum Teil
const LEVELS: u8 = 3;
/// Platz um das Teil in Bezugslängen: davor, seitlich und oben, dahinter
const AHEAD: f64 = 5.0;
const ASIDE: f64 = 5.0;
const BEHIND: f64 = 15.0;
/// Bereiche feiner Zellen, ebenso
const ZONES: [[f64; 3]; 3] = [[0.25, 0.25, 1.5], [0.75, 0.75, 4.0], [2.0, 2.0, 8.0]];

impl Tunnel {
    pub fn volume(&self) -> f64 {
        (0..3).map(|k| self.hi[k] - self.lo[k]).product()
    }

    /// Querschnitt [mm²]
    pub fn section(&self) -> f64 {
        self.volume() / (self.hi[self.direction.axis()] - self.lo[self.direction.axis()])
    }

    /// Kanten der Hintergrundzellen [mm]
    pub fn cell(&self) -> P {
        [0, 1, 2].map(|k| (self.hi[k] - self.lo[k]) / self.cells[k] as f64)
    }

    /// Punkt sicher in der Luft: in der Eckzelle des Kastens
    pub fn point(&self) -> P {
        let h = self.cell();
        [0, 1, 2].map(|k| self.hi[k] - h[k] * [0.4871, 0.5137, 0.4733][k])
    }

    fn cells_estimate(&self, size: f64) -> f64 {
        let vol = |[lo, hi]: [P; 2]| -> f64 { (0..3).map(|k| hi[k] - lo[k]).product() };
        let (mut n, mut inner) = (0.0, 0.0);
        for (i, z) in self.zones.iter().enumerate() {
            let v = vol(*z);
            n += (v - inner) / (size * 2f64.powi(i as i32)).powi(3);
            inner = v;
        }
        n + (self.volume() - inner) / (size * 2f64.powi(LEVELS as i32)).powi(3)
    }
}

/// Schatten des Teils entlang einer Achse [mm²], ausgezählt auf einem Raster
fn frontal(s: &Surface, axis: usize) -> f64 {
    const N: usize = 800;
    let (lo, hi) = s.bbox();
    let (a, b) = ((axis + 1) % 3, (axis + 2) % 3);
    let (da, db) = ((hi[a] - lo[a]) / N as f64, (hi[b] - lo[b]) / N as f64);
    let mut hit = vec![false; N * N];
    for i in 0..s.tris.len() {
        let q = s.corners(i).map(|p| [(p[a] - lo[a]) / da, (p[b] - lo[b]) / db]);
        let det = (q[1][0] - q[0][0]) * (q[2][1] - q[0][1]) - (q[1][1] - q[0][1]) * (q[2][0] - q[0][0]);
        if det.abs() < 1e-12 {
            continue;
        }
        let span = |k: usize| {
            let (l, h) = q.iter().fold((f64::INFINITY, 0.0f64), |(l, h), p| (l.min(p[k]), h.max(p[k])));
            ((l - 0.5).ceil().max(0.0) as usize, ((h - 0.5).floor().max(-1.0) + 1.0).min(N as f64) as usize)
        };
        for y in span(1).0..span(1).1 {
            for x in span(0).0..span(0).1 {
                let p = [x as f64 + 0.5, y as f64 + 0.5];
                let side = |u: [f64; 2], v: [f64; 2]| ((v[0] - u[0]) * (p[1] - u[1]) - (v[1] - u[1]) * (p[0] - u[0])) * det.signum() >= -1e-9;
                if side(q[0], q[1]) && side(q[1], q[2]) && side(q[2], q[0]) {
                    hit[y * N + x] = true;
                }
            }
        }
    }
    hit.iter().filter(|h| **h).count() as f64 * da * db
}

/// Kasten und Zonen für die Zellgröße `size` am Teil
fn tunnel(s: &Surface, w: &Wind, size: f64, wall_level: u8, frontal: f64) -> Tunnel {
    let (lo, hi) = s.bbox();
    let ext = sub(hi, lo);
    let (ax, up) = (w.direction.axis(), w.up.axis());
    let cross_size = (0..3).filter(|k| *k != ax).map(|k| ext[k]).fold(0.0, f64::max);
    // lange Teile brauchen auch bei kleiner Stirnfläche Platz
    let d = cross_size.max(ext[ax] / 3.0);
    let grounded = w.ground != Ground::None;
    // Abstand zu einer Seite des Kastens; None = Boden
    let room = |k: usize, high: bool, m: [f64; 3]| -> Option<f64> {
        if k == ax {
            Some(if high == w.direction.positive() { m[2] * d } else { m[0] * d })
        } else if grounded && k == up && high != w.up.positive() {
            None
        } else {
            Some(m[1] * d)
        }
    };
    let coarse = 2f64.powi(LEVELS as i32);
    let shift = 0.2 / 2f64.powi(wall_level as i32);
    let mut t = Tunnel {
        lo,
        hi,
        cells: [0; 3],
        direction: w.direction,
        up: w.up,
        velocity: w.velocity,
        ground: w.ground,
        gap: w.gap,
        level: LEVELS,
        zones: vec![],
        frontal,
        curved: s.faces().iter().any(|f| f.normal.is_none()),
    };
    for k in 0..3 {
        // Wie beim Innenraum: Zellgröße je Richtung so, dass keine Wand auf einer Zellfläche oder Zellmitte liegt
        let need = [room(k, false, [AHEAD, ASIDE, BEHIND]), room(k, true, [AHEAD, ASIDE, BEHIND])];
        match need {
            [Some(a), Some(b)] => {
                let h = ext[k] / (ext[k] / size).round().max(1.0);
                let base = h * coarse;
                let before = (a / base).ceil();
                t.lo[k] = lo[k] - before * base - shift * h;
                t.cells[k] = (before + ((ext[k] + b) / base).ceil()) as usize + 1;
                t.hi[k] = t.lo[k] + t.cells[k] as f64 * base;
            }
            [low, high] => {
                // Boden genau an seinem Platz, die abgewandte Seite des Teils passend zum Raster
                let far = w.gap + ext[k];
                let h = far / ((far / size).round().max(1.0) + shift);
                let base = h * coarse;
                t.cells[k] = ((far + low.or(high).unwrap_or(0.0)) / base).ceil() as usize;
                let len = t.cells[k] as f64 * base;
                if low.is_none() {
                    t.lo[k] = lo[k] - w.gap;
                    t.hi[k] = t.lo[k] + len;
                } else {
                    t.hi[k] = hi[k] + w.gap;
                    t.lo[k] = t.hi[k] - len;
                }
            }
        }
    }
    t.zones = ZONES
        .iter()
        .map(|m| {
            [
                [0, 1, 2].map(|k| room(k, false, *m).map_or(t.lo[k], |x| (lo[k] - x).max(t.lo[k]))),
                [0, 1, 2].map(|k| room(k, true, *m).map_or(t.hi[k], |x| (hi[k] + x).min(t.hi[k]))),
            ]
        })
        .collect();
    t
}

/// Umströmung prüfen und auslegen; `body` ist das Bauteil
pub(crate) fn prepare(case: &FlowCase, body: &Surface) -> Result<Setup> {
    let bad = |m: &str| Err(CfdError::Input(m.into()));
    let fluid = Fluid::from_def(&case.fluid)?;
    let Some(w) = &case.wind else { return bad("Umströmung: Angaben zum Wind fehlen ([wind])") };
    if !(case.inlets.is_empty() && case.outlets.is_empty() && case.symmetries.is_empty() && case.closed.is_empty()) {
        return bad("bei Umströmung gibt es keine Ein- und Auslässe am Teil, der Windkanal bringt sie mit");
    }
    if !(w.velocity.is_finite() && w.velocity > 0.0) {
        return bad("die Windgeschwindigkeit muss größer als 0 sein");
    }
    if !(w.intensity > 0.0 && w.intensity <= 1.0) {
        return bad("Turbulenzgrad des Windes zwischen 0 und 1 angeben (0.01 = 1 %)");
    }
    if w.direction.axis() == w.up.axis() {
        return bad("Windrichtung und „oben“ dürfen nicht auf derselben Achse liegen");
    }
    if !(w.gap.is_finite() && w.gap >= 0.0) {
        return bad("der Abstand zum Boden darf nicht negativ sein");
    }
    let wall_level = case.check_mesh()?;
    let (lo, hi) = body.bbox();
    let ext = sub(hi, lo);
    let ax = w.direction.axis();
    let area = frontal(body, ax);
    if area.is_nan() || area <= 0.0 || ext.iter().any(|e| *e <= 0.0) {
        return Err(CfdError::Geometry("das Teil hat in Windrichtung keine Ausdehnung".into()));
    }
    let d = (0..3).filter(|k| *k != ax).map(|k| ext[k]).fold(0.0, f64::max);
    let size = match case.mesh.size {
        Some(h) => h,
        None => {
            // 20 Zellen auf die Bezugslänge und 5 auf die dünnste Seite; bei sehr vielen Zellen gröber, bis zu 12
            let l = d.max(ext[ax] / 3.0);
            let thin = ext.iter().fold(f64::INFINITY, |a, b| a.min(*b));
            let mut h = (l / 20.0).min(thin / 5.0);
            while h < l / 12.0 && tunnel(body, w, h, wall_level, area).cells_estimate(h) > AUTO_CELLS {
                h *= 1.05;
            }
            crate::case::round3(h)
        }
    };
    if !(size.is_finite() && size > 0.0) {
        return bad("Zellgröße muss größer als 0 sein");
    }
    if size > d {
        return Err(CfdError::Input(format!("Zellgröße {size} mm ist zu grob für dieses Teil – kleiner wählen")));
    }
    if d / size > 1000.0 {
        return Err(CfdError::Input(format!("Zellgröße {size} mm ergibt zu viele Zellen – größer wählen")));
    }
    let t = tunnel(body, w, size, wall_level, area);

    let re = crate::fluid::reynolds(&fluid, w.velocity, d);
    let turbulent = match case.turbulence {
        Turbulence::Auto => re >= 2300.0,
        Turbulence::Laminar => false,
        Turbulence::KOmegaSst => true,
    };
    // freier Wind: Wirbelzähigkeit fünfmal so groß wie die des Mediums, sonst klingt die Turbulenz vor dem Teil ab
    // oder verdickt die Strömung
    let k = 1.5 * (w.velocity * w.intensity).powi(2);
    let omega = k / (5.0 * fluid.nu());
    let section = t.section();
    let wall_area: f64 = body.faces().iter().map(|f| f.area).sum();
    let mut boundaries = vec![
        Boundary { patch: "inlet1".into(), label: "Wind".into(), surfaces: vec![], area: section, d_h: d, kind: BoundaryKind::Inlet { velocity: w.velocity, k, omega } },
        Boundary { patch: "outlet1".into(), label: "Kanalende".into(), surfaces: vec![], area: section, d_h: d, kind: BoundaryKind::Outlet { pressure: 0.0 } },
        Boundary { patch: "tunnel".into(), label: "Kanalwände (reibungsfrei)".into(), surfaces: vec![], area: 0.0, d_h: d, kind: BoundaryKind::Symmetry },
        Boundary { patch: "wall".into(), label: "Bauteil".into(), surfaces: body.tags(), area: wall_area, d_h: d, kind: BoundaryKind::Wall },
    ];
    if w.ground != Ground::None {
        let v = if w.ground == Ground::Moving { w.velocity } else { 0.0 };
        boundaries.push(Boundary {
            patch: "ground".into(),
            label: "Boden".into(),
            surfaces: vec![],
            area: 0.0,
            d_h: d,
            kind: BoundaryKind::Ground { velocity: w.direction.vector().map(|x| v * x) },
        });
    }

    let layers = case.mesh.y_plus.and_then(|target| {
        // Reibung einer angeströmten Platte so lang wie das Teil
        let rl = crate::fluid::reynolds(&fluid, w.velocity, ext[ax]).max(1.0);
        let cf = if rl < 5e5 { 0.664 / rl.sqrt() } else { 0.058 / rl.powf(0.2) }.max(0.058 / rl.powf(0.2));
        let per_mm = w.velocity * (cf / 2.0).sqrt() * 0.5e-3 / fluid.nu();
        Layers::fit(target / per_mm, size / 2f64.powi(wall_level as i32))
    });
    let setup = Setup {
        y_plus: case.mesh.y_plus,
        layers,
        turbulent,
        fluid,
        boundaries,
        reynolds: re,
        size,
        wall_level,
        iterations: case.solver.iterations,
        cores: case.solver.cores,
        tunnel: Some(t),
    };
    let n = setup.cells(body);
    if n > MAX_CELLS {
        return Err(CfdError::Input(format!("Zellgröße {size} mm ergibt rund {:.0} Mio. Zellen (Grenze {:.0} Mio.) – größer wählen", n / 1e6, MAX_CELLS / 1e6)));
    }
    Ok(setup)
}

impl Setup {
    /// geschätzte Zellzahl im Windkanal ohne die Lagen am Teil
    pub(crate) fn tunnel_cells(&self) -> Option<f64> {
        self.tunnel.as_ref().map(|t| t.cells_estimate(self.size))
    }
}

/// Kräfte auf das Bauteil
#[derive(Debug, Clone, Serialize)]
pub struct Forces {
    /// Widerstand (mit dem Wind), Auftrieb (nach oben), Seitenkraft [N]
    pub drag: f64,
    pub lift: f64,
    pub side: f64,
    /// ± Schwankung des Widerstands [N]
    pub swing: f64,
    /// Beiwerte, bezogen auf die Stirnfläche
    pub cd: f64,
    pub cl: f64,
    /// Anteil der Reibung am Widerstand (0…1)
    pub friction: f64,
    /// Stirnfläche [mm²]
    pub area: f64,
}

impl Tunnel {
    /// (Widerstand, Auftrieb, Seitenkraft)
    pub fn split(&self, f: P) -> P {
        let (e, u) = (self.direction.vector(), self.up.vector());
        [dot(f, e), dot(f, u), dot(f, cross(u, e))]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(wind: serde_json::Value) -> FlowCase {
        serde_json::from_value(serde_json::json!({ "geometry": "", "space": "outside", "fluid": { "name": "luft" }, "wind": wind })).unwrap()
    }

    #[test]
    fn stirnflaeche() {
        let s = Surface::block([30.0, 20.0, 10.0]);
        for (k, a) in [200.0, 300.0, 600.0].iter().enumerate() {
            assert!((frontal(&s, k) - a).abs() < 0.01 * a);
        }
        // Rohr quer: Rechteck
        let poly: Vec<[f64; 2]> = (0..90).map(|i| (i as f64 * 4f64.to_radians()).sin_cos()).map(|(a, b)| [5.0 * b, 5.0 * a]).collect();
        let c = Surface::prism(&poly, &[1; 90], 40.0, [2, 3]);
        assert!((frontal(&c, 0) - 400.0).abs() < 4.0 && (frontal(&c, 2) - 78.5).abs() < 1.0);
    }

    #[test]
    fn kasten_nach_regel() {
        let mut s = Surface::block([100.0, 100.0, 100.0]);
        s.points.iter_mut().for_each(|p| p[2] += 7.0);
        let r = case(serde_json::json!({ "velocity": 10.0 })).prepare(&s).unwrap();
        let t = r.tunnel.as_ref().unwrap();
        assert!(t.lo[0] <= -500.0 && t.hi[0] >= 1600.0 && t.hi[0] < 1700.0 && t.lo[2] <= -493.0);
        assert!(100.0 * t.frontal / t.section() < 1.0);
        assert!(r.turbulent && (100e3..300e3).contains(&r.cells(&s)), "{}", r.cells(&s));
        // Gegenwind auf stehendem Boden, Teil 20 mm darüber
        let r = case(serde_json::json!({ "velocity": 10.0, "direction": "-y", "ground": "fixed", "gap": 20.0 })).prepare(&s).unwrap();
        let t = r.tunnel.as_ref().unwrap();
        assert!((t.lo[2] + 13.0).abs() < 1e-9 && t.lo[1] < -1500.0 && t.hi[1] < 750.0);
        assert!(t.zones.iter().all(|z| (z[0][2] - t.lo[2]).abs() < 1e-9));
        assert!(matches!(r.boundaries.last().unwrap().kind, BoundaryKind::Ground { velocity: [0.0, _, 0.0] }));
        // keine Wand auf einer Zellfläche
        let h = t.cell().map(|h| h / 8.0);
        for (k, w) in [(0, 0.0), (0, 100.0), (1, 0.0), (1, 100.0), (2, 107.0)] {
            let r = (w - t.lo[k]) / h[k];
            assert!((r - r.round()).abs() > 0.15 && (r - r.round()).abs() < 0.35, "{k} {w} {r}");
        }
        assert_eq!(t.split([1.0, -3.0, 2.0]), [3.0, 2.0, 1.0]);
        assert!(case(serde_json::json!({ "velocity": 10.0, "direction": "z" })).prepare(&s).is_err());
        assert!(case(serde_json::json!({ "velocity": 0.0 })).prepare(&s).is_err());
    }
}
