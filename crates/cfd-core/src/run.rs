//! Ablauf einer Rechnung: Fall schreiben → vernetzen → lösen → auswerten.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::case::{BoundaryKind, Setup};
use crate::foam::log::SolverLog;
use crate::foam::read::{self, MeshCheck};
use crate::foam::{proc, write, Foam};
use crate::judge::{judge, Finding};
use crate::{io_err, CfdError, Progress, Result, Surface};

/// Werte an einem Ein- oder Auslass
#[derive(Debug, Clone, Serialize)]
pub struct Opening {
    pub label: String,
    pub inlet: bool,
    /// Volumenstrom [m³/s], positiv = in Strömungsrichtung (hinein am Einlass, hinaus am Auslass)
    pub flow: f64,
    /// statischer Druck, Flächenmittel [Pa]
    pub p_static: f64,
    /// Gesamtdruck, mit dem Volumenstrom gemittelt [Pa]
    pub p_total: f64,
    /// Anteil, der gegen die Strömungsrichtung fließt (0…1)
    pub backflow: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FlowResult {
    pub case_dir: PathBuf,
    pub openings: Vec<Opening>,
    /// Druckverlust statisch und gesamt [Pa]
    pub dp_static: f64,
    pub dp_total: f64,
    /// Schwankung des statischen Druckverlusts (± Pa) im Auswertebereich
    pub dp_swing: f64,
    /// Verlustbeiwert: Gesamtdruckverlust durch Staudruck am schnellsten Einlass
    pub zeta: f64,
    pub mass_error: f64,
    pub u_max: Option<f64>,
    pub y_plus: Option<[f64; 3]>,
    pub mesh: MeshCheck,
    pub log: SolverLog,
    pub cores: usize,
    /// Sekunden für Vernetzen und Lösen
    pub seconds: [f64; 2],
    pub findings: Vec<Finding>,
}

/// Fallordner vorbereiten. Ein vorhandener Ordner wird nur geleert, wenn er von uns stammt.
pub(crate) fn clean_dir(dir: &Path) -> Result<()> {
    if dir.exists() {
        let empty = std::fs::read_dir(dir).map_err(io_err(dir))?.next().is_none();
        if !empty && !dir.join(write::MARKER).is_file() {
            return Err(CfdError::Input(format!("{} enthält fremde Dateien – anderen Ordner wählen", dir.display())));
        }
        std::fs::remove_dir_all(dir).map_err(io_err(dir))?;
    }
    std::fs::create_dir_all(dir).map_err(io_err(dir))
}

pub fn solve(foam: &Foam, setup: &Setup, surf: &Surface, dir: &Path, progress: &Progress) -> Result<FlowResult> {
    surf.check_closed()?;
    clean_dir(dir)?;
    let dir = &dir.canonicalize().map_err(io_err(dir))?;
    write::write_case(dir, setup, surf)?;

    let t0 = std::time::Instant::now();
    let mesh = make_mesh(foam, setup, surf, dir, progress)?;
    let t_mesh = t0.elapsed().as_secs_f64();

    let t0 = std::time::Instant::now();
    let cores = match setup.cores {
        // unter etwa 20 000 Zellen je Kern kostet die Abstimmung mehr, als sie bringt
        0 => physical_cores().min(1 + mesh.cells / 20_000),
        n => n.min(std::thread::available_parallelism().map_or(1, |n| n.get())),
    };
    let mut log = SolverLog::default();
    let start = std::time::Instant::now();
    let n = setup.iterations;
    let mut on_line = |l: &str| {
        if log.line(l) {
            let s = start.elapsed().as_secs();
            let res = log.last("p").map(|p| format!(" · Residuum p {p:.1e}")).unwrap_or_default();
            progress.report(&format!("Rechnen: Iteration {} von höchstens {n}{res} · {}:{:02} min", log.iteration, s / 60, s % 60), Some(0.2 + 0.75 * log.iteration as f64 / n as f64));
        }
    };
    let done = if cores > 1 {
        write::write_decompose(dir, cores)?;
        proc::run(foam, dir, "decomposePar", &["-force"], progress, |_| {})?;
        proc::run_parallel(foam, dir, "simpleFoam", cores, progress, &mut on_line)
    } else {
        proc::run(foam, dir, "simpleFoam", &[], progress, &mut on_line)
    };
    match done {
        Err(CfdError::Foam(m)) if log.diverged || m.contains("sigFpe") || m.contains("signal: 8") => {
            return Err(CfdError::Foam(format!(
                "die Rechnung ist nach {} Iterationen entgleist (Zahlen werden unendlich). Häufige Ursachen: schlechtes Netz, falsch gewählte Ränder\n{m}",
                log.iteration
            )))
        }
        r => r?,
    }
    if cores > 1 {
        proc::run(foam, dir, "reconstructPar", &["-latestTime"], progress, |_| {})?;
        // die Teilfelder sind jetzt doppelt vorhanden
        for i in 0..cores {
            let _ = std::fs::remove_dir_all(dir.join(format!("processor{i}")));
        }
    }
    let t_solve = t0.elapsed().as_secs_f64();
    progress.report("Auswerten", Some(0.97));
    proc::run(foam, dir, "simpleFoam", &["-postProcess", "-dict", "system/auswertung", "-latestTime"], progress, |_| {})?;

    let r = evaluate(setup, dir, mesh, log, cores, [t_mesh, t_solve])?;
    let out = dir.join("ergebnis.json");
    let json = serde_json::to_string_pretty(&serde_json::json!({ "fall": setup, "ergebnis": r })).map_err(|e| CfdError::Input(e.to_string()))?;
    std::fs::write(&out, json).map_err(io_err(&out))?;
    Ok(r)
}

fn make_mesh(foam: &Foam, setup: &Setup, surf: &Surface, dir: &Path, progress: &Progress) -> Result<MeshCheck> {
    progress.report("Vernetzen: Hintergrundnetz", Some(0.02));
    proc::run(foam, dir, "blockMesh", &[], progress, |_| {})?;
    proc::run(foam, dir, "surfaceFeatureExtract", &[], progress, |_| {})?;
    progress.report("Vernetzen: an die Geometrie anpassen", Some(0.05));
    proc::run(foam, dir, "snappyHexMesh", &["-overwrite"], progress, |_| {})?;
    if let Some(l) = &setup.layers {
        progress.report("Vernetzen: Wandschichten", Some(0.15));
        for _ in 0..l.splits {
            proc::run(foam, dir, "refineWallLayer", &["-overwrite", "(wall)", &format!("{:.6}", l.ratio)], progress, |_| {})?;
        }
    }
    write::mark_symmetry(dir, setup)?;
    let mut text = String::new();
    proc::run(foam, dir, "checkMesh", &[], progress, |l| {
        text.push_str(l);
        text.push('\n');
    })?;
    let mut mesh = read::mesh_check(&text);
    let faces = read::patch_faces(dir)?;
    for b in &setup.boundaries {
        if !faces.iter().any(|(n, c)| *n == b.patch && *c > 0) {
            return Err(CfdError::Geometry(format!("„{}“ kommt im Netz nicht vor – Zellgröße verkleinern (jetzt {:.3} mm)", b.label, setup.size)));
        }
    }
    // Netz und CAD-Raum müssen gleich groß sein, sonst ist der falsche Bereich gefüllt oder etwas zugesetzt
    let v = surf.volume();
    mesh.volume_ratio = mesh.volume / v;
    if (mesh.volume_ratio - 1.0).abs() > 0.1 {
        return Err(CfdError::Geometry(format!(
            "das Netz füllt {:.0} % des Raums (CAD {:.4} dm³, Netz {:.4} dm³) – enge Stellen brauchen kleinere Zellen",
            100.0 * mesh.volume_ratio,
            v * 1e-6,
            mesh.volume * 1e-6
        )));
    }
    Ok(mesh)
}

/// Kerne ohne Hyperthreading (doppelt belegte Kerne bremsen die Strömungsrechnung eher)
fn physical_cores() -> usize {
    let logical = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut ids: Vec<(String, String)> = std::fs::read_to_string("/proc/cpuinfo")
        .map(|t| {
            t.split("\n\n")
                .filter_map(|b| {
                    let get = |k: &str| b.lines().find(|l| l.starts_with(k)).and_then(|l| l.split(':').nth(1)).map(|v| v.trim().to_string());
                    Some((get("physical id")?, get("core id")?))
                })
                .collect()
        })
        .unwrap_or_default();
    ids.sort();
    ids.dedup();
    if ids.is_empty() { logical } else { ids.len().min(logical) }
}

/// Auswertebereich am Ende einer Messreihe: (Wert, ± Schwankung). Konvergiert zählt der letzte Wert, sonst das
/// Mittel über die letzten 30 % der Iterationen.
fn settle(v: &[f64], converged: bool) -> (f64, f64) {
    let n = if converged { 20 } else { (v.len() * 3 / 10).max(20) }.min(v.len());
    let w = &v[v.len() - n..];
    let (lo, hi) = w.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &x| (a.min(x), b.max(x)));
    let value = if converged { v[v.len() - 1] } else { w.iter().sum::<f64>() / n as f64 };
    (value, 0.5 * (hi - lo))
}

fn evaluate(setup: &Setup, dir: &Path, mesh: MeshCheck, log: SolverLog, cores: usize, seconds: [f64; 2]) -> Result<FlowResult> {
    let rho = setup.fluid.density;
    let mut openings = Vec::new();
    // Druckverlust je Iteration, mit dem Volumenstrom gewichtet
    let mut dp: Vec<f64> = Vec::new();
    let mut dpt: Vec<f64> = Vec::new();
    let mut data = Vec::new();
    for b in setup.boundaries.iter().filter(|b| write::is_opening(b)) {
        let s = |n: &str| read::series(dir, &format!("{}_{n}", b.patch));
        data.push((b, matches!(b.kind, BoundaryKind::Inlet { .. }), s("p")?, s("pt")?, s("q")?, s("qmag")?));
    }
    let n = data.iter().map(|d| d.2.len().min(d.3.len()).min(d.4.len()).min(d.5.len())).min().unwrap_or(0);
    let mean = |i: usize, inlet: bool, total: bool| {
        let (mut a, mut q) = (0.0, 0.0);
        for d in data.iter().filter(|d| d.1 == inlet) {
            a += if total { d.3[i] } else { d.2[i] } * d.4[i].abs();
            q += d.4[i].abs();
        }
        a / q
    };
    for i in 0..n {
        dp.push(rho * (mean(i, true, false) - mean(i, false, false)));
        dpt.push(rho * (mean(i, true, true) - mean(i, false, true)));
    }
    let (mut q_in, mut q_sum) = (0.0, 0.0);
    for (b, inlet, p, pt, q, qm) in &data {
        let at = |v: &[f64]| settle(&v[..n], log.converged).0;
        let (q, qm) = (at(q), at(qm));
        // OpenFOAM zählt nach außen positiv
        let flow = if *inlet { -q } else { q };
        q_sum += q;
        if *inlet {
            q_in += flow;
        }
        openings.push(Opening {
            label: b.label.clone(),
            inlet: *inlet,
            flow,
            p_static: rho * at(p),
            p_total: rho * at(pt),
            backflow: (0.5 * (qm - flow) / qm).max(0.0),
        });
    }
    let (dp_static, dp_swing) = settle(&dp, log.converged);
    let dp_total = settle(&dpt, log.converged).0;
    if !(dp_static.is_finite() && dp_total.is_finite() && q_in > 0.0) {
        return Err(CfdError::Foam("das Ergebnis enthält keine gültigen Zahlen – Netz und Ränder prüfen".into()));
    }
    let v = setup.inlets().map(|x| x.1).fold(0.0, f64::max);
    let mut r = FlowResult {
        case_dir: dir.to_path_buf(),
        openings,
        dp_static,
        dp_total,
        dp_swing,
        zeta: dp_total / (0.5 * rho * v * v),
        mass_error: (q_sum / q_in).abs(),
        u_max: read::u_max(dir),
        y_plus: read::y_plus(dir),
        mesh,
        log,
        cores,
        seconds,
        findings: vec![],
    };
    r.findings = judge(setup, &r);
    Ok(r)
}

/// Ergebnis des Selbsttests
#[derive(Debug, Clone)]
pub struct SelfTest {
    /// Kanal mit Luft, turbulent
    pub air: FlowResult,
    /// Kanal mit Öl, laminar: Druckverlust gerechnet geteilt durch exakte Lösung
    pub friction_ratio: f64,
}

/// Selbsttest: zwei kleine Kanäle durch die ganze Kette.
///
/// Der zweite hat eine exakte Lösung. Das ist nötig, weil es Pakete gibt, die ohne Fehlermeldung, mit perfekter
/// Konvergenz und Massenbilanz eine falsche Reibung liefern (conda-forge v2412: 24 % zu viel).
pub fn self_test(foam: &Foam, dir: &Path, progress: &Progress) -> Result<SelfTest> {
    clean_dir(dir)?;
    std::fs::write(dir.join(write::MARKER), "").map_err(io_err(dir))?;
    let run = |name: &str, size: [f64; 3], fluid: &str, cell: f64, velocity: f64| {
        let surf = Surface::block(size);
        let case: crate::FlowCase = serde_json::from_value(serde_json::json!({
            "geometry": "", "fluid": { "name": fluid }, "mesh": { "size": cell }, "solver": { "iterations": 300, "cores": 1 },
            "inlet": [{ "name": "Einlass", "surfaces": [1], "velocity": velocity }],
            "outlet": [{ "name": "Auslass", "surfaces": [2] }]
        }))
        .map_err(|e| CfdError::Input(e.to_string()))?;
        let setup = case.prepare(&surf)?;
        solve(foam, &setup, &surf, &dir.join(name), progress).map(|r| (r, setup.fluid.viscosity))
    };
    // 5 m/s · 0,01 m² = 0,05 m³/s; Druckverlust eines so kurzen Kanals: wenige Pa
    let (air, _) = run("luft", [300.0, 100.0, 100.0], "luft", 12.5, 5.0)?;
    let q = air.openings[1].flow;
    if (q - 0.05).abs() > 0.0005 || !(0.1..10.0).contains(&air.dp_total) || air.u_max.is_none() || air.y_plus.is_none() {
        return Err(CfdError::Foam(format!("Selbsttest liefert falsche Werte (Volumenstrom {q:.4} statt 0.0500 m³/s, Druckverlust {:.2} Pa)", air.dp_total)));
    }
    // schleichende Strömung im quadratischen Kanal: Δp = 28,454 · μ · U · L / D² (f·Re = 56,908); Einlaufstrecke vernachlässigbar
    let (u, l, d) = (0.01, 0.4, 0.02);
    let (oil, mu) = run("oel", [l * 1e3, d * 1e3, d * 1e3], "oel", 1e3 * d / 12.0, u)?;
    let friction_ratio = oil.dp_static / (28.454 * mu * u * l / (d * d));
    if !(0.92..1.08).contains(&friction_ratio) {
        return Err(CfdError::Foam(format!(
            "dieses OpenFOAM-Paket rechnet die Reibung falsch: {:.0} % vom exakten Wert. Bitte ein offizielles Paket von openfoam.com verwenden",
            100.0 * friction_ratio
        )));
    }
    Ok(SelfTest { air, friction_ratio })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(n: &str) -> PathBuf {
        std::env::temp_dir().join(format!("cfd-test-{n}-{}", std::process::id()))
    }

    #[test]
    fn fremde_ordner_bleiben_unberuehrt() {
        let d = tmp("fremd");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("wichtig.txt"), "x").unwrap();
        assert!(clean_dir(&d).unwrap_err().to_string().contains("fremde Dateien"));
        assert!(d.join("wichtig.txt").is_file());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn mittelwert_bei_schwankung() {
        let v: Vec<f64> = (0..100).map(|i| 10.0 + if i % 2 == 0 { 1.0 } else { -1.0 }).collect();
        let (m, s) = settle(&v, false);
        assert!((m - 10.0).abs() < 1e-9 && (s - 1.0).abs() < 1e-9);
    }

    #[test]
    fn selbsttest_openfoam() {
        let Ok(foam) = Foam::find() else {
            eprintln!("OpenFOAM fehlt – Test übersprungen");
            return;
        };
        let d = tmp("selbst");
        let r = self_test(&foam, &d, &Progress::default()).unwrap();
        assert!(r.air.mass_error < 1e-3 && r.air.log.converged, "{r:?}");
        std::fs::remove_dir_all(&d).unwrap();
    }

    /// gleiche Rechnung auf zwei Kernen muss dasselbe liefern
    #[test]
    fn parallel_wie_seriell() {
        let Ok(foam) = Foam::find() else {
            eprintln!("OpenFOAM fehlt – Test übersprungen");
            return;
        };
        let surf = Surface::block([300.0, 100.0, 100.0]);
        let run = |cores: usize| {
            let case: crate::FlowCase = serde_json::from_value(serde_json::json!({
                "geometry": "", "fluid": { "name": "luft" }, "mesh": { "size": 12.5 }, "solver": { "cores": cores },
                "inlet": [{ "name": "a", "surfaces": [1], "velocity": 5.0 }], "outlet": [{ "name": "b", "surfaces": [2] }]
            }))
            .unwrap();
            let d = tmp(&format!("kerne{cores}"));
            let r = solve(&foam, &case.prepare(&surf).unwrap(), &surf, &d, &Progress::default()).unwrap();
            assert!(!d.join("processor0").exists() && r.y_plus.is_some() && r.u_max.is_some());
            std::fs::remove_dir_all(&d).unwrap();
            r
        };
        let (a, b) = (run(1), run(2));
        assert_eq!(b.cores, 2);
        assert!((a.dp_total / b.dp_total - 1.0).abs() < 0.01, "{} {}", a.dp_total, b.dp_total);
    }

    #[test]
    fn abbrechen_beendet_die_rechnung() {
        let Ok(foam) = Foam::find() else {
            eprintln!("OpenFOAM fehlt – Test übersprungen");
            return;
        };
        let d = tmp("abbruch");
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let f2 = flag.clone();
        // sobald der Löser läuft, abbrechen
        let p = Progress::new(move |t, _| {
            if t.starts_with("Rechnen") {
                f2.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        })
        .with_cancel(flag);
        assert!(matches!(self_test(&foam, &d, &p), Err(CfdError::Cancelled)));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
