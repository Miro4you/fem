//! Prüffälle: ganze Kette (Netz, Löser, Auswertung) gegen exakte Lösungen, Formeln und Messungen.

use std::path::Path;

use crate::foam::{proc, read, write, Foam};
use crate::judge::Level;
use crate::room::{Part, LID};
use crate::run::{clean_dir, solve, FlowResult};
use crate::{io_err, CfdError, FlowCase, Progress, Result, Surface};

#[derive(Debug, Clone)]
pub struct Check {
    pub case: &'static str,
    pub quantity: &'static str,
    pub value: f64,
    pub reference: f64,
    /// zulässige Abweichung (0,02 = 2 %)
    pub tolerance: f64,
    pub source: &'static str,
}

impl Check {
    pub fn rel_error(&self) -> f64 {
        self.value / self.reference - 1.0
    }
    pub fn passed(&self) -> bool {
        self.rel_error().abs() <= self.tolerance
    }
}

type Case = (&'static str, fn(&Foam, &Path, &Progress) -> Result<Check>);

const CASES: [Case; 8] = [
    ("rohr-laminar", pipe_laminar),
    ("rohr-turbulent", pipe_turbulent),
    ("stufe", step),
    ("knick", elbow),
    ("kurzer-kanal", short_duct),
    ("bauteil", housing),
    ("wuerfel", cube),
    ("druck-ins-fem", to_fem),
];

/// Alle Prüffälle nacheinander; `done` wird nach jedem aufgerufen
pub fn all(foam: &Foam, dir: &Path, progress: &Progress, mut done: impl FnMut(&str, &Result<Check>)) -> Result<bool> {
    clean_dir(dir)?;
    std::fs::write(dir.join(write::MARKER), "").map_err(io_err(dir))?;
    let n = CASES.len() as f64;
    let mut good = true;
    for (i, (name, f)) in CASES.iter().enumerate() {
        let r = f(foam, &dir.join(name), &progress.part(&format!("Prüffall {name}: "), i as f64 / n, 1.0 / n));
        if matches!(r, Err(CfdError::Cancelled)) {
            return Err(CfdError::Cancelled);
        }
        good &= r.as_ref().is_ok_and(Check::passed);
        done(name, &r);
    }
    Ok(good)
}

fn run(foam: &Foam, dir: &Path, progress: &Progress, surf: &Surface, mut case: serde_json::Value) -> Result<FlowResult> {
    case["geometry"] = "".into();
    let case: FlowCase = serde_json::from_value(case).map_err(|e| CfdError::Input(e.to_string()))?;
    let surf = &case.room(surf)?;
    let r = solve(foam, &case.prepare(surf)?, surf, dir, progress, &|_| {})?;
    if let Some(f) = r.forces.as_ref().filter(|f| !r.log.converged && f.swing > 0.03 * f.drag) {
        return Err(CfdError::Foam(format!("nicht konvergiert, der Widerstand schwankt um ±{:.3} N", f.swing)));
    }
    if !r.log.converged && r.dp_swing > 0.02 * r.dp_static.abs() {
        return Err(CfdError::Foam(format!("nicht konvergiert, der Druckverlust schwankt um ±{:.2} Pa", r.dp_swing)));
    }
    Ok(r)
}

/// Zellwerte der letzten Iteration; Längen in m, p geteilt durch Dichte
struct Cells {
    c: Vec<Vec<f64>>,
    v: Vec<Vec<f64>>,
    p: Vec<Vec<f64>>,
    u: Vec<Vec<f64>>,
}

fn cells(foam: &Foam, dir: &Path, progress: &Progress) -> Result<Cells> {
    proc::run(foam, dir, "simpleFoam", &["-postProcess", "-dict", "system/zellen", "-latestTime"], progress, |_| {})?;
    let t = read::latest(dir)?;
    let get = |n: &str| read::field(&t.join(n));
    Ok(Cells { c: get("C")?, v: get("V")?, p: get("p")?, u: get("U")? })
}

impl Cells {
    /// Druckgefälle −dp/dx [Pa/m je kg/m³] im Bereich x0…x1 [m], Ausgleichsgerade mit dem Zellvolumen gewichtet
    fn gradient(&self, x0: f64, x1: f64) -> f64 {
        let pick = || (0..self.c.len()).filter(|&i| (x0..x1).contains(&self.c[i][0])).map(|i| (self.v[i][0], self.c[i][0], self.p[i][0]));
        let w: f64 = pick().map(|a| a.0).sum();
        let (mx, mp) = pick().fold((0.0, 0.0), |s, a| (s.0 + a.0 * a.1 / w, s.1 + a.0 * a.2 / w));
        let (sxy, sxx) = pick().fold((0.0, 0.0), |s, a| (s.0 + a.0 * (a.1 - mx) * (a.2 - mp), s.1 + a.0 * (a.1 - mx).powi(2)));
        -sxy / sxx
    }

    /// Stelle, ab der die Strömung am Boden wieder vorwärts läuft [m], gesucht ab `x0`; `dx` = Breite der Spalten
    fn reattachment(&self, x0: f64, dx: f64) -> Option<f64> {
        let mut low: std::collections::BTreeMap<i64, (f64, f64, f64)> = Default::default();
        for (c, u) in self.c.iter().zip(&self.u).filter(|(c, _)| c[0] > x0) {
            let e = low.entry(((c[0] - x0) / dx) as i64).or_insert((f64::INFINITY, 0.0, 0.0));
            if c[1] < e.0 {
                *e = (c[1], c[0], u[0]);
            }
        }
        let row: Vec<(f64, f64)> = low.values().map(|v| (v.1, v.2)).collect();
        row.windows(2).find(|w| w[0].1 < 0.0 && w[1].1 >= 0.0).map(|w| w[0].0 - w[0].1 * (w[1].0 - w[0].0) / (w[1].1 - w[0].1))
    }
}

/// Rohr entlang x: Einlass 1, Auslass 2, Wand 3
fn pipe(d: f64, l: f64) -> Surface {
    let n = 120;
    let poly: Vec<[f64; 2]> = (0..n)
        .map(|i| {
            let a = std::f64::consts::TAU * i as f64 / n as f64;
            [0.5 * d * a.cos(), 0.5 * d * a.sin()]
        })
        .collect();
    let mut s = Surface::prism(&poly, &vec![3; n], l, [1, 2]);
    // (x, y, z) → (z, x, y): Drehung, die Normalen bleiben außen
    for p in &mut s.points {
        *p = [p[2], p[0], p[1]];
    }
    s
}

fn pipe_laminar(foam: &Foam, dir: &Path, progress: &Progress) -> Result<Check> {
    let (d, u, mu, rho) = (0.02, 0.1, 0.04, 860.0);
    run(foam, dir, progress, &pipe(20.0, 400.0), serde_json::json!({
        "fluid": { "name": "Öl", "density": rho, "viscosity": mu }, "mesh": { "size": 2.0 },
        "inlet": [{ "name": "ein", "surfaces": [1], "velocity": u }], "outlet": [{ "name": "aus", "surfaces": [2] }]
    }))?;
    Ok(Check {
        case: "Rohr laminar (Re 43)",
        quantity: "Druckgefälle [Pa/m]",
        value: rho * cells(foam, dir, progress)?.gradient(0.15, 0.35),
        reference: 32.0 * mu * u / (d * d),
        tolerance: 0.02,
        source: "Hagen-Poiseuille, exakt",
    })
}

/// Rohrreibungszahl für glatte Rohre nach Colebrook
fn colebrook(re: f64) -> f64 {
    (0..50).fold(0.02f64, |f, _| (-2.0 * (2.51 / (re * f.sqrt())).log10()).powi(-2))
}

fn pipe_turbulent(foam: &Foam, dir: &Path, progress: &Progress) -> Result<Check> {
    let (d, u, nu) = (0.05, 15.0, 1.5e-5);
    run(foam, dir, progress, &pipe(50.0, 2000.0), serde_json::json!({
        "fluid": { "name": "Luft", "density": 1.2, "viscosity": 1.2 * nu }, "mesh": { "size": 5.0, "y_plus": 40.0 },
        "inlet": [{ "name": "ein", "surfaces": [1], "velocity": u }], "outlet": [{ "name": "aus", "surfaces": [2] }]
    }))?;
    Ok(Check {
        case: "Rohr turbulent (Re 50 000)",
        quantity: "Reibungszahl",
        value: cells(foam, dir, progress)?.gradient(1.2, 1.9) * d / (0.5 * u * u),
        reference: colebrook(u * d / nu),
        tolerance: 0.1,
        source: "Colebrook, glatt",
    })
}

/// Rückspringende Stufe nach Driver und Seegmiller (1985): Kanal 8 H, hinter der Stufe 9 H hoch
fn step(foam: &Foam, dir: &Path, progress: &Progress) -> Result<Check> {
    let h = 12.7;
    let cell = h / 5.0;
    // Stufe bei x = 0; 110 H Anlauf für die Grenzschicht, 50 H Nachlauf
    let poly = [[-110.0, 1.0], [0.0, 1.0], [0.0, 0.0], [50.0, 0.0], [50.0, 9.0], [-110.0, 9.0]].map(|p: [f64; 2]| p.map(|x| x * h));
    let surf = Surface::prism(&poly, &[3, 3, 3, 2, 3, 1], 2.0 * cell, [4, 5]);
    let (u, rho) = (44.2, 1.2);
    run(foam, dir, progress, &surf, serde_json::json!({
        "fluid": { "name": "Luft", "density": rho, "viscosity": rho * u * h * 1e-3 / 36_000.0 }, "mesh": { "size": cell, "y_plus": 40.0 },
        "inlet": [{ "name": "ein", "surfaces": [1], "velocity": u, "intensity": 0.01, "length_scale": 5.0 }],
        "outlet": [{ "name": "aus", "surfaces": [2] }],
        "symmetry": [{ "name": "vorn", "surfaces": [4] }, { "name": "hinten", "surfaces": [5] }]
    }))?;
    // die ersten 2 H auslassen: dort dreht in der Ecke ein kleiner Gegenwirbel
    let x = cells(foam, dir, progress)?.reattachment(2.0 * h * 1e-3, cell * 1e-3);
    Ok(Check {
        case: "Rückspringende Stufe (Re 36 000)",
        quantity: "Länge der Ablösung / H",
        value: x.ok_or_else(|| CfdError::Foam("keine Ablösung hinter der Stufe gefunden".into()))? / (h * 1e-3),
        reference: 6.26,
        tolerance: 0.15,
        source: "Messung Driver/Seegmiller, 6,26 ± 0,1",
    })
}

/// L-Kanal 100 × 100 mm mit 300 mm Zulauf, Auslass bei `length` [mm]
fn l_duct(foam: &Foam, dir: &Path, progress: &Progress, length: f64) -> Result<FlowResult> {
    let poly = [[0.0, 0.0], [length, 0.0], [length, 100.0], [100.0, 100.0], [100.0, 300.0], [0.0, 300.0]];
    let surf = Surface::prism(&poly, &[3, 2, 3, 3, 1, 3], 100.0, [3, 3]);
    run(foam, dir, progress, &surf, serde_json::json!({
        "fluid": { "name": "luft" }, "mesh": { "size": 10.0, "y_plus": 40.0 },
        "inlet": [{ "name": "Einlass", "surfaces": [1], "velocity": 5.0, "length_scale": 10.0 }],
        "outlet": [{ "name": "Auslass", "surfaces": [2] }]
    }))
}

fn elbow(foam: &Foam, dir: &Path, progress: &Progress) -> Result<Check> {
    let r = l_duct(foam, dir, progress, 600.0)?;
    // Handbuchwerte gelten für den Knick allein: Reibung der geraden Stücke (250 + 550 mm) abziehen
    let friction = colebrook(33_000.0) * 8.0;
    Ok(Check {
        case: "90°-Knick, scharfkantig",
        quantity: "Verlustbeiwert ohne Kanalreibung",
        value: r.zeta - friction,
        reference: 1.3,
        tolerance: 0.2,
        source: "Tabellenwert 1,3",
    })
}

/// Auslass im Rückströmgebiet: das Ergebnis taugt nichts, und das Programm muss es merken
fn short_duct(foam: &Foam, dir: &Path, progress: &Progress) -> Result<Check> {
    let r = l_duct(foam, dir, progress, 220.0)?;
    let warned = r.findings.iter().any(|f| f.topic == "Rückströmung" && f.level == Level::Bad);
    Ok(Check {
        case: "Zu kurzer Kanal",
        quantity: "Warnung vor Rückströmung",
        value: if warned { 1.0 } else { 0.0 },
        reference: 1.0,
        tolerance: 0.0,
        source: "muss erscheinen",
    })
}

/// L-Kanal als Blechgehäuse: Der Luftraum darin muss dasselbe ergeben wie der gezeichnete Kanal
fn housing(foam: &Foam, dir: &Path, progress: &Progress) -> Result<Check> {
    let w = 5.0;
    // Gehäuse im Schnitt: außen um die Wandstärke größer, in der Tiefe zwei Deckplatten
    let inner = [[0.0, 0.0], [600.0, 0.0], [600.0, 100.0], [100.0, 100.0], [100.0, 300.0], [0.0, 300.0]];
    let outer = [[-w, -w], [600.0, -w], [600.0, 100.0 + w], [100.0 + w, 100.0 + w], [100.0 + w, 300.0], [-w, 300.0]];
    let part = shell(&outer, &inner, 100.0, w);
    let p = Part::new(&part)?;
    if p.lids() != 2 {
        return Err(CfdError::Geometry(format!("{} Öffnungen statt 2 gefunden", p.lids())));
    }
    let lids = p.with_lids();
    let find = |axis: usize, v: f64| -> Vec<i32> { lids.in_plane(axis, v).into_iter().filter(|t| *t >= LID).collect() };
    let r = run(foam, &dir.join("gehaeuse"), progress, &part, serde_json::json!({
        "space": "inside", "fluid": { "name": "luft" }, "mesh": { "size": 10.0, "y_plus": 40.0 },
        "inlet": [{ "name": "Einlass", "surfaces": find(1, 300.0), "velocity": 5.0, "length_scale": 10.0 }],
        "outlet": [{ "name": "Auslass", "surfaces": find(0, 600.0) }]
    }))?;
    let drawn = l_duct(foam, &dir.join("luftraum"), progress, 600.0)?;
    Ok(Check {
        case: "Luftraum aus dem Bauteil",
        quantity: "Druckverlust statisch [Pa]",
        value: r.dp_static,
        reference: drawn.dp_static,
        tolerance: 0.01,
        source: "gezeichneter Luftraum",
    })
}

/// Blechgehäuse aus zwei gleichartigen Vielecken: `depth` tief im Lichten, Wandstärke `w`. Wo sich die Seiten der
/// Vielecke treffen (gleiche Gerade), ist es offen.
fn shell(outer: &[[f64; 2]], inner: &[[f64; 2]], depth: f64, w: f64) -> Surface {
    let n = outer.len();
    let open: Vec<bool> = (0..n)
        .map(|i| {
            let j = (i + 1) % n;
            (0..2).any(|k| [outer[i][k], outer[j][k], inner[i][k], inner[j][k]].iter().all(|v| (v - outer[i][k]).abs() < 1e-9))
        })
        .collect();
    let mut raw: Vec<(i32, [[f64; 3]; 3])> = Vec::new();
    let (a, b) = (Surface::prism(outer, &(1..=n as i32).collect::<Vec<_>>(), depth + 2.0 * w, [20, 21]), Surface::prism(inner, &(31..=30 + n as i32).collect::<Vec<_>>(), depth, [50, 51]));
    let is_open = |t: i32| t < 20 && open[t as usize - 1] || (31..50).contains(&t) && open[t as usize - 31];
    for (s, dz) in [(&a, -w), (&b, 0.0)] {
        raw.extend((0..s.tris.len()).filter(|i| !is_open(s.tag[*i])).map(|i| (s.tag[i], s.corners(i).map(|p| [p[0], p[1], p[2] + dz]))));
    }
    // Stirnring um jede Öffnung
    for i in (0..n).filter(|i| open[*i]) {
        let j = (i + 1) % n;
        let o = [[outer[i], outer[j]], [outer[j], outer[i]]];
        let q = [[inner[i], inner[j]], [inner[j], inner[i]]];
        let ring = |c: [[[f64; 2]; 2]; 2], lo: f64, hi: f64| [[c[0][0][0], c[0][0][1], lo], [c[0][1][0], c[0][1][1], lo], [c[1][0][0], c[1][0][1], hi], [c[1][1][0], c[1][1][1], hi]];
        let (o, q) = (ring(o, -w, depth + w), ring(q, 0.0, depth));
        for k in 0..4 {
            let m = (k + 1) % 4;
            raw.push((60 + i as i32, [o[k], o[m], q[m]]));
            raw.push((60 + i as i32, [o[k], q[m], q[k]]));
        }
    }
    Surface::weld(&raw)
}

/// Druck und Wandreibung des Würfels davor auf ein FEM-Netz übertragen, das die Strömung nicht kennt
fn to_fem(_: &Foam, dir: &Path, _: &Progress) -> Result<Check> {
    let run = dir.with_file_name("wuerfel");
    let bad = |e: fem_core::FemError| CfdError::Foam(e.to_string());
    let fluid = crate::fluid::Fluid::from_def(&serde_json::from_value(serde_json::json!({ "name": "luft" })).map_err(|e| CfdError::Input(e.to_string()))?)?;
    let wall = crate::field::Field::load(&run, fluid.density)?.wall_load(&run, &fluid)?;
    let mesh = fem_core::generate::box_mesh([100.0; 3], [7; 3], fem_core::Order::Quadratic).map_err(bad)?;
    let faces = mesh.boundary_faces();
    let t = fem_core::flow::transfer(&mesh, &faces, &(0..faces.len()).collect::<Vec<_>>(), &wall);
    let foam = read::forces(&run)?.last().map_or(0.0, |f| f.0[0]);
    Ok(Check {
        case: "Druck ins FEM (Würfel im Wind)",
        quantity: "Kraft im FEM [N]",
        value: t.nodal.iter().map(|n| n.1[0]).sum(),
        reference: foam,
        tolerance: 0.02,
        source: "Kraft, die OpenFOAM selbst angibt",
    })
}

/// Würfel im freien Wind: scharfe Kanten legen die Ablösung fest, der Beiwert hängt kaum von der Geschwindigkeit ab
fn cube(foam: &Foam, dir: &Path, progress: &Progress) -> Result<Check> {
    let r = run(foam, dir, progress, &Surface::block([100.0; 3]), serde_json::json!({
        "space": "outside", "fluid": { "name": "luft" }, "mesh": { "size": 8.0 }, "solver": { "iterations": 600 },
        "wind": { "velocity": 10.0 }
    }))?;
    Ok(Check {
        case: "Würfel im Wind (Re 66 000)",
        quantity: "Widerstandsbeiwert cw",
        value: r.forces.map_or(0.0, |f| f.cd),
        reference: 1.05,
        tolerance: 0.1,
        source: "Tabellenwert 1,05 für Re 10⁴ bis 10⁶",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gehaeuse_des_l_kanals() {
        let inner = [[0.0, 0.0], [600.0, 0.0], [600.0, 100.0], [100.0, 100.0], [100.0, 300.0], [0.0, 300.0]];
        let outer = [[-5.0, -5.0], [600.0, -5.0], [600.0, 105.0], [105.0, 105.0], [105.0, 300.0], [-5.0, 300.0]];
        let s = shell(&outer, &inner, 100.0, 5.0);
        s.check_closed().unwrap();
        let p = Part::new(&s).unwrap();
        assert_eq!(p.lids(), 2);
        assert!((p.room(&[LID, LID + 1], &[]).unwrap().volume() - 8e6).abs() < 1.0);
    }

    #[test]
    fn auswertung_der_felder() {
        assert!((colebrook(50_000.0) - 0.0209).abs() < 1e-4);
        let s = pipe(20.0, 400.0);
        s.check_closed().unwrap();
        assert_eq!((s.in_plane(0, 0.0), s.in_plane(0, 400.0)), (vec![1], vec![2]));
        let x: Vec<f64> = (0..100).map(|i| 0.01 * i as f64).collect();
        let c = Cells {
            c: x.iter().map(|&x| vec![x, 0.0, 0.0]).collect(),
            v: vec![vec![1.0]; 100],
            p: x.iter().map(|&x| vec![5.0 - 3.0 * x]).collect(),
            u: x.iter().map(|&x| vec![x - 0.625, 0.0, 0.0]).collect(),
        };
        assert!((c.gradient(0.2, 0.8) - 3.0).abs() < 1e-9);
        assert!((c.reattachment(0.1, 0.01).unwrap() - 0.625).abs() < 0.011);
    }
}
