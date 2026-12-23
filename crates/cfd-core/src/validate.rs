//! Prüffälle: ganze Kette (Netz, Löser, Auswertung) gegen exakte Lösungen, Formeln und Messungen.

use std::path::Path;

use crate::foam::{proc, read, write, Foam};
use crate::judge::Level;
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

const CASES: [Case; 5] = [
    ("rohr-laminar", pipe_laminar),
    ("rohr-turbulent", pipe_turbulent),
    ("stufe", step),
    ("knick", elbow),
    ("kurzer-kanal", short_duct),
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
    let r = solve(foam, &case.prepare(surf)?, surf, dir, progress, &|_| {})?;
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

#[cfg(test)]
mod tests {
    use super::*;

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
