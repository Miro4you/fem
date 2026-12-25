//! Fallbeschreibung ohne Bezug auf einen bestimmten Löser.

use serde::{Deserialize, Serialize};

use crate::fluid::{Fluid, FluidDef};
use crate::room::EXTENSION;
use crate::wind::{Tunnel, Wind};
use crate::{CfdError, Result, Surface};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FlowCase {
    /// STEP-Datei; was sie zeigt, steht in `space`
    pub geometry: String,
    #[serde(default)]
    pub space: Space,
    pub fluid: FluidDef,
    #[serde(default)]
    pub turbulence: Turbulence,
    #[serde(default)]
    pub mesh: MeshWish,
    #[serde(default)]
    pub solver: SolverWish,
    #[serde(default, rename = "inlet")]
    pub inlets: Vec<Inlet>,
    #[serde(default, rename = "outlet")]
    pub outlets: Vec<Outlet>,
    #[serde(default, rename = "symmetry")]
    pub symmetries: Vec<Symmetry>,
    /// Öffnungen des Bauteils, die verschlossen werden (nur `space = "inside"`)
    #[serde(default)]
    pub closed: Vec<i32>,
    /// nur `space = "outside"`
    #[serde(default)]
    pub wind: Option<Wind>,
}

/// Was die Geometrie zeigt
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Space {
    /// den durchströmten Raum selbst als Körper
    #[default]
    Fluid,
    /// das Bauteil; durchströmt wird sein Inneres zwischen den gewählten Öffnungen
    Inside,
    /// das Bauteil; es steht im Wind
    Outside,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Turbulence {
    /// aus der Reynolds-Zahl: unter 2300 laminar, sonst k-ω-SST
    #[default]
    Auto,
    Laminar,
    KOmegaSst,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MeshWish {
    /// Zellgröße [mm]; leer = automatisch (engster Einlass bzw. Auslass / 10)
    pub size: Option<f64>,
    /// Zellen an der Wand so oft halbieren (0–3)
    pub wall_level: u8,
    /// gewünschtes y⁺ der ersten Zelle an der Wand; daraus folgen Dicke und Zahl der Wandschichten.
    /// Leer = keine Schichten, y⁺ ergibt sich aus der Zellgröße
    pub y_plus: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SolverWish {
    pub iterations: usize,
    /// Rechenkerne; 0 = automatisch
    pub cores: usize,
}

impl Default for SolverWish {
    fn default() -> Self {
        SolverWish { iterations: 1000, cores: 0 }
    }
}

/// Ebene Auswahl: alle Flächen, die ganz in der Ebene liegen
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plane {
    pub axis: fem_core::Axis,
    pub value: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inlet {
    pub name: String,
    #[serde(default)]
    pub surfaces: Vec<i32>,
    pub plane: Option<Plane>,
    /// Geschwindigkeit senkrecht in den Raum hinein [m/s]
    pub velocity: Option<f64>,
    /// Volumenstrom [m³/h]
    pub volume_flow: Option<f64>,
    /// Massenstrom [kg/s]
    pub mass_flow: Option<f64>,
    /// Turbulenzgrad (0,05 = 5 %)
    #[serde(default = "default_intensity")]
    pub intensity: f64,
    /// turbulentes Längenmaß [mm]; leer = 7 % des hydraulischen Durchmessers
    pub length_scale: Option<f64>,
}

fn default_intensity() -> f64 {
    0.05
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Outlet {
    pub name: String,
    #[serde(default)]
    pub surfaces: Vec<i32>,
    pub plane: Option<Plane>,
    /// statischer Druck [Pa] gegenüber der Umgebung
    #[serde(default)]
    pub pressure: f64,
    /// Kanal hinter dem Auslass verlängern, in hydraulischen Durchmessern. Leer = nur bei Rückströmung, 0 = nie
    #[serde(default)]
    pub extend: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Symmetry {
    pub name: String,
    #[serde(default)]
    pub surfaces: Vec<i32>,
    pub plane: Option<Plane>,
}

/// Rand, aufgelöst auf Flächennummern. `patch` ist der interne Name im Löser – bewusst fest vergeben, damit
/// Texte aus der Oberfläche nie in die Steuerdateien von OpenFOAM gelangen (die könnten Programmcode enthalten).
#[derive(Debug, Clone, Serialize)]
pub struct Boundary {
    pub patch: String,
    pub label: String,
    pub surfaces: Vec<i32>,
    /// [mm²]
    pub area: f64,
    /// hydraulischer Durchmesser 4·A/U [mm]
    pub d_h: f64,
    pub kind: BoundaryKind,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum BoundaryKind {
    /// mittlere Geschwindigkeit [m/s], k und ω am Einlass
    Inlet { velocity: f64, k: f64, omega: f64 },
    Outlet { pressure: f64 },
    Symmetry,
    Wall,
    /// reibungsfreie Wand: Verlängerung hinter dem Auslass
    Slip,
    /// Boden des Windkanals mit seiner Geschwindigkeit [m/s]
    Ground { velocity: [f64; 3] },
}

/// Dünne Zellschichten entlang der Wand.
///
/// snappyHexMesh erzeugt nur eine Schicht der Dicke `thickness`; die wird danach `splits`-mal geteilt. Mehrere
/// Schichten auf einmal scheitern regelmäßig an Ecken, eine einzelne entsteht praktisch überall.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Layers {
    /// Gesamtdicke [mm]
    pub thickness: f64,
    /// Anteil der wandnahen Hälfte bei jeder Teilung (Wachstum der Schichten = 1/ratio)
    pub ratio: f64,
    pub splits: usize,
}

impl Layers {
    /// Dicke der Zelle an der Wand [mm]
    pub fn first(&self) -> f64 {
        self.thickness * self.ratio.powi(self.splits as i32)
    }

    /// Schichten für die Wandzelle `first` in Zellen der Größe `cell`; leer, wenn die Zellen schon fein genug sind
    pub(crate) fn fit(first: f64, cell: f64) -> Option<Layers> {
        // dicker als 0,6 Zellen reißt snappyHexMesh an Ecken auf
        let full = 0.6 * cell;
        if first > 0.8 * cell {
            return None;
        }
        if first >= 0.75 * full {
            return Some(Layers { thickness: first.min(full), ratio: 1.0, splits: 0 });
        }
        let splits = ((first / full).ln() / LAYER_RATIO.ln()).round().max(1.0);
        Some(Layers { thickness: full, ratio: (first / full).powf(1.0 / splits), splits: splits as usize })
    }
}

/// angestrebter Teilungsfaktor
const LAYER_RATIO: f64 = 0.7;

/// Geprüfter Fall mit allen berechneten Größen
#[derive(Debug, Clone, Serialize)]
pub struct Setup {
    pub fluid: Fluid,
    pub boundaries: Vec<Boundary>,
    pub reynolds: f64,
    pub turbulent: bool,
    /// Zellgröße [mm]
    pub size: f64,
    pub wall_level: u8,
    /// gewünschtes y⁺ und die Wandschichten dafür
    pub y_plus: Option<f64>,
    pub layers: Option<Layers>,
    pub iterations: usize,
    pub cores: usize,
    /// Windkanal bei Umströmung
    pub tunnel: Option<Tunnel>,
}

impl Setup {
    pub fn inlets(&self) -> impl Iterator<Item = (&Boundary, f64)> {
        self.boundaries.iter().filter_map(|b| match b.kind {
            BoundaryKind::Inlet { velocity, .. } => Some((b, velocity)),
            _ => None,
        })
    }

    /// geschätzte Zellzahl für ein Volumen [mm³] und eine Wandfläche [mm²]
    pub fn cells_estimate(&self, volume: f64, wall_area: f64) -> f64 {
        let h = self.size;
        let mut n = self.tunnel_cells().unwrap_or(volume / h.powi(3));
        for l in 1..=self.wall_level as i32 {
            // je Stufe etwa 3 Lagen feiner Zellen entlang der Wand
            n += 3.0 * wall_area / (h / 2f64.powi(l)).powi(2);
        }
        if let Some(l) = &self.layers {
            n += (l.splits + 1) as f64 * wall_area / (h / 2f64.powi(self.wall_level as i32)).powi(2);
        }
        n
    }

    /// geschätzte Zellzahl für diese Geometrie
    pub fn cells(&self, surf: &Surface) -> f64 {
        let wall = self.boundaries.iter().filter(|b| matches!(b.kind, BoundaryKind::Wall)).map(|b| b.area).sum();
        self.cells_estimate(surf.volume(), wall)
    }
}

/// Obergrenze der Zellzahl: schützt den Rechner vor Tippfehlern bei der Zellgröße (≈ 1–2 GB je Million Zellen)
pub const MAX_CELLS: f64 = 20e6;

/// So viele Zellen im Innern dürfen es ohne Vorgabe werden, bevor die Automatik gröber wählt
pub const AUTO_CELLS: f64 = 200e3;

/// auf drei Stellen runden
pub(crate) fn round3(v: f64) -> f64 {
    let p = 10f64.powi(2 - v.abs().log10().floor() as i32);
    if p.is_finite() { (v * p).round() / p } else { v }
}

impl FlowCase {
    /// Angaben zu Netz und Löser prüfen → Stufen der Wandverfeinerung
    pub(crate) fn check_mesh(&self) -> Result<u8> {
        if self.mesh.wall_level > 3 {
            return Err(CfdError::Input("Wandverfeinerung (wall_level) höchstens 3".into()));
        }
        if self.solver.iterations == 0 {
            return Err(CfdError::Input("Anzahl der Iterationen muss größer als 0 sein".into()));
        }
        if self.mesh.y_plus.is_some_and(|t| !(0.5..=300.0).contains(&t)) {
            return Err(CfdError::Input("Ziel für y⁺ zwischen 0,5 und 300 angeben (üblich: 1 oder 30 bis 100)".into()));
        }
        Ok(self.mesh.wall_level)
    }

    /// Fall prüfen und auslegen. `surf` kommt aus [`FlowCase::room`]
    pub fn prepare(&self, surf: &Surface) -> Result<Setup> {
        if self.space == Space::Outside {
            return crate::wind::prepare(self, surf);
        }
        if self.wind.is_some() {
            return Err(CfdError::Input("[wind] gilt nur für Umströmung (space = \"outside\")".into()));
        }
        let fluid = Fluid::from_def(&self.fluid)?;
        if self.inlets.is_empty() || self.outlets.is_empty() {
            return Err(CfdError::Input("mindestens ein Einlass ([[inlet]]) und ein Auslass ([[outlet]]) nötig".into()));
        }
        let mut used: Vec<(i32, String)> = Vec::new();
        let mut pick = |label: &str, tags: &[i32], plane: &Option<Plane>| -> Result<Vec<i32>> {
            let tags: Vec<i32> = match (tags.is_empty(), plane) {
                (false, None) => tags.to_vec(),
                (true, Some(p)) => surf.in_plane(p.axis.index(), p.value),
                _ => return Err(CfdError::Input(format!("„{label}“: genau eine Auswahl angeben (surfaces oder plane)"))),
            };
            if tags.is_empty() {
                return Err(CfdError::Input(format!("„{label}“: keine Fläche in dieser Ebene")));
            }
            for &t in &tags {
                if !surf.has(t) {
                    return Err(CfdError::Input(format!("„{label}“: Fläche {t} gibt es nicht")));
                }
                if let Some((_, other)) = used.iter().find(|(u, _)| *u == t) {
                    return Err(CfdError::Input(format!("Fläche {t} ist „{other}“ und „{label}“ gleichzeitig zugeordnet")));
                }
                used.push((t, label.to_string()));
            }
            Ok(tags)
        };

        let mirrors = self.symmetries.iter().map(|b| pick(&b.name, &b.surfaces, &b.plane)).collect::<Result<Vec<_>>>()?;
        let mirror = mirrors.concat();

        let mut boundaries = Vec::new();
        let mut re: f64 = 0.0;
        for (i, b) in self.inlets.iter().enumerate() {
            let surfaces = pick(&b.name, &b.surfaces, &b.plane)?;
            let (area, d_h) = surf.opening(&surfaces, &mirror);
            let area_m2 = area * 1e-6;
            let velocity = match (b.velocity, b.volume_flow, b.mass_flow) {
                (Some(v), None, None) => v,
                (None, Some(q), None) => q / 3600.0 / area_m2,
                (None, None, Some(m)) => m / fluid.density / area_m2,
                _ => return Err(CfdError::Input(format!("Einlass „{}“: genau eines von velocity, volume_flow oder mass_flow angeben", b.name))),
            };
            if !(velocity.is_finite() && velocity > 0.0) {
                return Err(CfdError::Input(format!(
                    "Einlass „{}“: die Strömung muss größer als 0 sein. Strömt es hier hinaus, Einlass und Auslass tauschen",
                    b.name
                )));
            }
            if !(b.intensity > 0.0 && b.intensity <= 1.0) {
                return Err(CfdError::Input(format!("Einlass „{}“: Turbulenzgrad zwischen 0 und 1 angeben (0.05 = 5 %)", b.name)));
            }
            let length = b.length_scale.unwrap_or(0.07 * d_h);
            if !(length.is_finite() && length > 0.0) {
                return Err(CfdError::Input(format!("Einlass „{}“: Längenmaß muss größer als 0 sein", b.name)));
            }
            let (k, omega) = crate::fluid::inlet_turbulence(velocity, b.intensity, length);
            re = re.max(crate::fluid::reynolds(&fluid, velocity, d_h));
            boundaries.push(Boundary {
                patch: format!("inlet{}", i + 1),
                label: b.name.clone(),
                surfaces,
                area,
                d_h,
                kind: BoundaryKind::Inlet { velocity, k, omega },
            });
        }
        for (i, b) in self.outlets.iter().enumerate() {
            let surfaces = pick(&b.name, &b.surfaces, &b.plane)?;
            if !b.pressure.is_finite() {
                return Err(CfdError::Input(format!("Auslass „{}“: Druck ist keine Zahl", b.name)));
            }
            let (area, d_h) = surf.opening(&surfaces, &mirror);
            let kind = BoundaryKind::Outlet { pressure: b.pressure };
            boundaries.push(Boundary { patch: format!("outlet{}", i + 1), label: b.name.clone(), surfaces, area, d_h, kind });
        }
        for (i, (b, surfaces)) in self.symmetries.iter().zip(mirrors).enumerate() {
            let (area, d_h) = surf.opening(&surfaces, &mirror);
            boundaries.push(Boundary { patch: format!("symmetry{}", i + 1), label: b.name.clone(), surfaces, area, d_h, kind: BoundaryKind::Symmetry });
        }
        let (longer, rest): (Vec<i32>, Vec<i32>) = surf
            .tags()
            .into_iter()
            .filter(|t| !used.iter().any(|(u, _)| u == t))
            .partition(|t| *t >= EXTENSION);
        if !longer.is_empty() {
            let (area, d_h) = surf.opening(&longer, &mirror);
            boundaries.push(Boundary { patch: "extension".into(), label: "Verlängerung".into(), surfaces: longer, area, d_h, kind: BoundaryKind::Slip });
        }
        if !rest.is_empty() {
            let (area, d_h) = surf.opening(&rest, &mirror);
            boundaries.push(Boundary { patch: "wall".into(), label: "Wand".into(), surfaces: rest, area, d_h, kind: BoundaryKind::Wall });
        }

        let narrow = boundaries
            .iter()
            .filter(|b| matches!(b.kind, BoundaryKind::Inlet { .. } | BoundaryKind::Outlet { .. }))
            .map(|b| b.d_h)
            .fold(f64::INFINITY, f64::min);
        // ohne Vorgabe: 10 Zellen je hydraulischem Durchmesser, bei sehr vielen Zellen bis zu 6 (im Spalt sind das 5 bzw. 3)
        let auto = || {
            let fit = (surf.volume() / AUTO_CELLS).cbrt();
            round3((narrow / 10.0).max(fit.min(narrow / 6.0)))
        };
        let size = self.mesh.size.unwrap_or_else(auto);
        if !(size.is_finite() && size > 0.0) {
            return Err(CfdError::Input("Zellgröße muss größer als 0 sein".into()));
        }
        let wall_level = self.check_mesh()?;
        let mut layers = None;
        if let Some(target) = self.mesh.y_plus {
            // engste Öffnung mit der dort größten Geschwindigkeit bestimmt die Wandreibung
            let flow: f64 = boundaries.iter().filter_map(|b| if let BoundaryKind::Inlet { velocity, .. } = b.kind { Some(velocity * b.area) } else { None }).sum();
            let outlets: Vec<&Boundary> = boundaries.iter().filter(|b| matches!(b.kind, BoundaryKind::Outlet { .. })).collect();
            let out_area: f64 = outlets.iter().map(|b| b.area).sum();
            let per_mm = boundaries
                .iter()
                .filter_map(|b| match b.kind {
                    BoundaryKind::Inlet { velocity, .. } => Some((velocity, b.d_h)),
                    BoundaryKind::Outlet { .. } => Some((flow / out_area, b.d_h)),
                    _ => None,
                })
                .map(|(v, d)| crate::fluid::y_plus_estimate(&fluid, v, d, 1.0))
                .fold(0.0, f64::max);
            let first = target / per_mm;
            layers = Layers::fit(first, size / 2f64.powi(wall_level as i32));
        }
        let setup = Setup {
            y_plus: self.mesh.y_plus,
            layers,
            turbulent: match self.turbulence {
                Turbulence::Auto => re >= 2300.0,
                Turbulence::Laminar => false,
                Turbulence::KOmegaSst => true,
            },
            fluid,
            boundaries,
            reynolds: re,
            size,
            wall_level,
            iterations: self.solver.iterations,
            cores: self.solver.cores,
            tunnel: None,
        };
        let n = setup.cells(surf);
        if n > MAX_CELLS {
            return Err(CfdError::Input(format!("Zellgröße {size} mm ergibt rund {:.0} Mio. Zellen (Grenze {:.0} Mio.) – größer wählen", n / 1e6, MAX_CELLS / 1e6)));
        }
        if n < 200.0 {
            return Err(CfdError::Input(format!("Zellgröße {size} mm ist zu grob für dieses Teil – kleiner wählen")));
        }
        Ok(setup)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case() -> FlowCase {
        serde_json::from_value(serde_json::json!({
            "geometry": "", "fluid": { "name": "luft" },
            "inlet": [{ "name": "links", "plane": { "axis": "x", "value": 0.0 }, "velocity": 5.0 }],
            "outlet": [{ "name": "rechts", "plane": { "axis": "x", "value": 400.0 } }]
        }))
        .unwrap()
    }

    #[test]
    fn aufloesen_und_vorschlag() {
        let s = Surface::block([400.0, 100.0, 100.0]);
        let r = case().prepare(&s).unwrap();
        assert!(r.turbulent && (r.reynolds - 33_000.0).abs() < 200.0);
        assert!((r.size - 10.0).abs() < 1e-9);
        assert_eq!(r.boundaries.iter().map(|b| b.patch.as_str()).collect::<Vec<_>>(), ["inlet1", "outlet1", "wall"]);
        // langer Spalt: gröber statt 10 Zellen je Durchmesser, aber nie unter 6
        let size = |x: f64, w: f64| {
            let mut c = case();
            c.outlets[0].plane.as_mut().unwrap().value = x;
            let s = Surface::block([x, w, 300.0]);
            let d_h = 2.0 * w * 300.0 / (w + 300.0);
            (c.prepare(&s).unwrap().size / d_h, s.volume())
        };
        let (rel, v) = size(1000.0, 10.0);
        let d_h = 2.0 * 10.0 * 300.0 / 310.0;
        assert!(rel > 0.101 && rel < 1.0 / 6.0 && (v / (rel * d_h).powi(3) / AUTO_CELLS - 1.0).abs() < 0.02, "{rel}");
        assert!((size(3000.0, 5.0).0 - 1.0 / 6.0).abs() < 1e-3);
        // halber Kanal mit Symmetrie: gleiche Reynolds-Zahl wie der ganze
        let mut h = case();
        h.symmetries.push(Symmetry { name: "Mitte".into(), surfaces: vec![4], plane: None });
        assert!((h.prepare(&Surface::block([400.0, 50.0, 100.0])).unwrap().reynolds / r.reynolds - 1.0).abs() < 1e-9);
        // gleiche Strömung als Volumenstrom: 5 m/s · 0,01 m² = 180 m³/h
        let mut c = case();
        c.inlets[0].velocity = None;
        c.inlets[0].volume_flow = Some(180.0);
        assert!((c.prepare(&s).unwrap().inlets().next().unwrap().1 - 5.0).abs() < 1e-9);
        c.inlets[0].volume_flow = Some(1.0);
        assert!(!c.prepare(&s).unwrap().turbulent);
    }

    #[test]
    fn wandschichten_treffen_das_ziel() {
        let s = Surface::block([400.0, 100.0, 100.0]);
        let mut c = case();
        for target in [1.0, 5.0, 30.0, 50.0] {
            c.mesh.y_plus = Some(target);
            let r = c.prepare(&s).unwrap();
            let l = r.layers.unwrap();
            let y = crate::fluid::y_plus_estimate(&r.fluid, 5.0, 100.0, l.first());
            assert!((y / target - 1.0).abs() < 0.2 && l.ratio > 0.5, "{target} {y} {l:?}");
        }
        // Zellen ohnehin fein genug
        c.mesh.y_plus = Some(200.0);
        assert!(c.prepare(&s).unwrap().layers.is_none());
        c.mesh.y_plus = Some(0.0);
        assert!(c.prepare(&s).is_err());
    }

    #[test]
    fn eingabefehler() {
        let s = Surface::block([400.0, 100.0, 100.0]);
        let err = |f: &dyn Fn(&mut FlowCase)| {
            let mut c = case();
            f(&mut c);
            c.prepare(&s).unwrap_err().to_string()
        };
        assert!(err(&|c| c.inlets[0].velocity = Some(-5.0)).contains("tauschen"));
        assert!(err(&|c| c.inlets[0].mass_flow = Some(1.0)).contains("genau eines"));
        assert!(err(&|c| c.mesh.size = Some(0.1)).contains("Mio. Zellen"));
        assert!(err(&|c| c.outlets[0].plane = Some(Plane { axis: fem_core::Axis::X, value: 0.0 })).contains("gleichzeitig"));
        assert!(err(&|c| c.outlets[0].plane = Some(Plane { axis: fem_core::Axis::X, value: 7.0 })).contains("keine Fläche"));
    }
}
