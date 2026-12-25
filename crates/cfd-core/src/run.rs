//! Ablauf einer Rechnung: Fall schreiben → vernetzen → lösen → auswerten.

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::case::{Boundary, BoundaryKind, Setup, Space};
use crate::foam::log::SolverLog;
use crate::foam::read::{self, MeshCheck};
use crate::foam::{proc, write, Foam};
use crate::judge::{judge, Finding};
use crate::wind::Forces;
use crate::{io_err, CfdError, FlowCase, Progress, Result, Surface};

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
    /// Kräfte auf das Teil bei Umströmung; die Druckverluste sind dann 0
    pub forces: Option<Forces>,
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

/// Verlauf einer laufenden Rechnung für die Anzeige
#[derive(Debug, Clone, Default, Serialize)]
pub struct Live {
    pub iteration: usize,
    pub residuals: std::collections::BTreeMap<String, Vec<f64>>,
    /// Druckverlust statisch und gesamt [Pa] je Iteration
    pub dp_static: Vec<f64>,
    pub dp_total: Vec<f64>,
    /// Widerstand und Auftrieb [N] bei Umströmung
    pub drag: Vec<f64>,
    pub lift: Vec<f64>,
}

/// Empfänger für den Verlauf, höchstens einmal je Sekunde aufgerufen
pub type Watch<'a> = &'a dyn Fn(Live);

/// Netzprüfung; liegt erst im Fallordner, wenn das Netz vollständig ist
const MESH_DONE: &str = "netz.json";

pub fn solve(foam: &Foam, setup: &Setup, surf: &Surface, dir: &Path, progress: &Progress, watch: Watch) -> Result<FlowResult> {
    surf.check_closed()?;
    clean_dir(dir)?;
    let dir = &dir.canonicalize().map_err(io_err(dir))?;
    write::write_case(dir, setup, surf)?;

    let t0 = std::time::Instant::now();
    let mesh = make_mesh(foam, setup, surf, dir, progress)?;
    let seconds = t0.elapsed().as_secs_f64();
    let done = dir.join(MESH_DONE);
    std::fs::write(&done, serde_json::json!({ "netz": mesh, "sekunden": seconds }).to_string()).map_err(io_err(&done))?;
    iterate(foam, setup, dir, mesh, seconds, Start::Fresh, progress, watch)
}

/// Ab diesem Anteil (Rückströmung am Auslass) wird der Auslass verlängert
pub const BACKFLOW: f64 = 0.01;

/// Auslässe mit Rückströmung verlängern, soweit nicht von Hand festgelegt. `auto` merkt sich, welche das waren: beim
/// zweiten Mal doppelt so lang, dann ist Schluss. Liefert false, wenn nichts zu tun ist.
pub(crate) fn lengthen(case: &mut FlowCase, r: &FlowResult, auto: &mut Vec<usize>) -> bool {
    let mut any = false;
    if case.space == Space::Outside {
        return false;
    }
    for (i, (o, out)) in case.outlets.iter_mut().zip(r.openings.iter().filter(|o| !o.inlet)).enumerate() {
        let next = match o.extend {
            None => 5.0,
            Some(5.0) if auto.contains(&i) => 10.0,
            _ => continue,
        };
        if out.backflow > BACKFLOW {
            o.extend = Some(next);
            auto.push(i);
            any = true;
        }
    }
    any
}

/// Fall aus der STEP-Datei rechnen. Strömt am Auslass etwas zurück, wird er verlängert und neu gerechnet; `changed`
/// erfährt den geänderten Fall. `resume`: am Stand im Fallordner weiterrechnen, falls es einen gibt.
#[allow(clippy::too_many_arguments)]
pub fn solve_case(foam: &Foam, case: &mut FlowCase, step: &Path, resume_old: bool, dir: &Path, progress: &Progress, watch: Watch, changed: &dyn Fn(&FlowCase) -> Result<()>) -> Result<(Setup, FlowResult)> {
    let (surf, setup) = case.open(step, progress)?;
    let r = if resume_old && resumable(dir, setup.turbulent).is_some() {
        resume(foam, &setup, dir, progress, watch)?
    } else {
        solve(foam, &setup, &surf, dir, progress, watch)?
    };
    let mut best = (setup, r);
    let mut auto = Vec::new();
    loop {
        let mut next = case.clone();
        if !lengthen(&mut next, &best.1, &mut auto) {
            return Ok(best);
        }
        progress.report("Strömung läuft am Auslass zurück: Kanal wird verlängert", None);
        // geht es geometrisch nicht, bleibt das Ergebnis mit seiner Beurteilung stehen
        let Ok((surf, setup)) = next.open(step, progress) else { return Ok(best) };
        *case = next;
        changed(case)?;
        let part = progress.part("Mit verlängertem Auslass: ", 0.0, 1.0);
        best.1 = solve(foam, &setup, &surf, dir, &part, watch)?;
        best.0 = setup;
    }
}

/// Stand, von dem aus eine Rechnung weitergehen kann
#[derive(Debug, Clone, Copy, PartialEq)]
enum Start {
    Fresh,
    /// ab dieser Iteration, Felder liegen zusammengesetzt im Fallordner
    Whole(usize),
    /// ab dieser Iteration, Felder liegen noch auf so viele Teile verteilt
    Parts(usize, usize),
}

fn parts(dir: &Path) -> Vec<PathBuf> {
    (0..).map(|i| dir.join(format!("processor{i}"))).take_while(|p| p.is_dir()).collect()
}

fn find_start(dir: &Path, turbulent: bool) -> Start {
    let done = |d: &Path| -> Vec<usize> { read::times(d).into_iter().filter(|(_, p)| read::complete(p, turbulent)).map(|x| x.0).collect() };
    let whole = done(dir).pop().unwrap_or(0);
    let p = parts(dir);
    // nur Stände, die in allen Teilen heil sind
    let common = p.iter().map(|d| done(d)).reduce(|a, b| a.into_iter().filter(|t| b.contains(t)).collect()).and_then(|mut t| t.pop()).unwrap_or(0);
    match (whole, common) {
        (0, 0) => Start::Fresh,
        (w, c) if c > w => Start::Parts(c, p.len()),
        (w, _) => Start::Whole(w),
    }
}

/// Iteration, ab der sich die Rechnung im Fallordner fortsetzen lässt
pub fn resumable(dir: &Path, turbulent: bool) -> Option<usize> {
    if !dir.join(MESH_DONE).is_file() {
        return None;
    }
    match find_start(dir, turbulent) {
        Start::Fresh => None,
        Start::Whole(n) | Start::Parts(n, _) => Some(n),
    }
}

/// Abgebrochene Rechnung vom letzten gesicherten Stand fortsetzen oder eine fertige mit mehr Iterationen weiterführen.
/// `setup` muss bis auf Iterationen und Kerne zum Fallordner passen.
pub fn resume(foam: &Foam, setup: &Setup, dir: &Path, progress: &Progress, watch: Watch) -> Result<FlowResult> {
    let dir = &dir.canonicalize().map_err(io_err(dir))?;
    let p = dir.join(MESH_DONE);
    let text = std::fs::read_to_string(&p).map_err(io_err(&p))?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| CfdError::Input(format!("{}: {e}", p.display())))?;
    let mesh: MeshCheck = serde_json::from_value(v["netz"].clone()).map_err(|e| CfdError::Input(format!("{}: {e}", p.display())))?;
    let start = find_start(dir, setup.turbulent);
    let from = match start {
        Start::Fresh => 0,
        Start::Whole(n) | Start::Parts(n, _) => n,
    };
    // Alles nach dem Stand verwerfen: halb geschriebene Felder und Messwerte, die gleich neu entstehen
    for d in parts(dir).iter().chain([dir]) {
        for (_, t) in read::times(d).into_iter().filter(|(t, _)| *t > from) {
            std::fs::remove_dir_all(&t).map_err(io_err(&t))?;
        }
    }
    for f in std::fs::read_dir(dir.join("postProcessing")).into_iter().flatten().flatten() {
        for t in std::fs::read_dir(f.path()).into_iter().flatten().flatten() {
            if t.file_name().to_string_lossy().parse::<usize>().is_ok_and(|n| n >= from) {
                std::fs::remove_dir_all(t.path()).map_err(io_err(&t.path()))?;
            }
        }
    }
    iterate(foam, setup, dir, mesh, v["sekunden"].as_f64().unwrap_or(0.0), start, progress, watch)
}

/// Protokolle der bisherigen Abschnitte einlesen und das letzte beiseitelegen (der Löser schreibt ein neues)
fn earlier_log(dir: &Path, from: usize) -> Result<SolverLog> {
    let mut old: Vec<(usize, PathBuf)> = std::fs::read_dir(dir)
        .map_err(io_err(dir))?
        .flatten()
        .filter_map(|e| Some((e.file_name().to_string_lossy().strip_prefix("log.simpleFoam.teil")?.parse().ok()?, e.path())))
        .collect();
    old.sort();
    let now = dir.join("log.simpleFoam");
    if now.is_file() {
        let n = old.last().map_or(1, |x| x.0 + 1);
        let to = dir.join(format!("log.simpleFoam.teil{n}"));
        std::fs::rename(&now, &to).map_err(io_err(&now))?;
        old.push((n, to));
    }
    let mut log = SolverLog::default();
    for (_, p) in old {
        let text = std::fs::read(&p).map_err(io_err(&p))?;
        let mut first = true;
        for l in String::from_utf8_lossy(&text).lines() {
            // jeder Abschnitt beginnt an einem gesicherten Stand, der frühere kann weiter gekommen sein
            if let (true, Some(n)) = (first, l.strip_prefix("Time = ").and_then(|t| t.trim().trim_end_matches('s').parse::<usize>().ok())) {
                log.truncate(n.saturating_sub(1));
                first = false;
            }
            log.line(l);
        }
    }
    log.truncate(from);
    Ok(log)
}

#[allow(clippy::too_many_arguments)]
fn iterate(foam: &Foam, setup: &Setup, dir: &Path, mesh: MeshCheck, t_mesh: f64, start: Start, progress: &Progress, watch: Watch) -> Result<FlowResult> {
    let t0 = std::time::Instant::now();
    let from = match start {
        Start::Fresh => 0,
        Start::Whole(n) | Start::Parts(n, _) => n,
    };
    let cores = match (start, setup.cores) {
        // so aufgeteilt, wie die Felder schon liegen
        (Start::Parts(_, n), _) => n,
        // unter etwa 20 000 Zellen je Kern kostet die Abstimmung mehr, als sie bringt
        (_, 0) => physical_cores().min(1 + mesh.cells / 20_000),
        (_, n) => n.min(std::thread::available_parallelism().map_or(1, |n| n.get())),
    };
    let mut log = if from > 0 { earlier_log(dir, from)? } else { SolverLog::default() };
    write::write_control(dir, setup, from)?;
    let begin = std::time::Instant::now();
    let n = setup.iterations;
    let mut shown: Option<std::time::Instant> = None;
    let mut on_line = |l: &str| {
        if log.line(l) {
            let s = begin.elapsed().as_secs();
            let res = log.last("p").map(|p| format!(" · Residuum p {p:.1e}")).unwrap_or_default();
            progress.report(&format!("Rechnen: Iteration {} von höchstens {n}{res} · {}:{:02} min", log.iteration, s / 60, s % 60), Some(0.2 + 0.75 * log.iteration as f64 / n as f64));
            if shown.is_none_or(|t| t.elapsed().as_millis() >= 1000) {
                shown = Some(std::time::Instant::now());
                watch(live(setup, dir, &log));
            }
        }
    };
    let done = if cores > 1 {
        if !matches!(start, Start::Parts(..)) {
            write::write_decompose(dir, cores)?;
            let args: &[&str] = if from > 0 { &["-force", "-latestTime"] } else { &["-force"] };
            proc::run(foam, dir, "decomposePar", args, progress, |_| {})?;
        }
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
        for p in parts(dir) {
            let _ = std::fs::remove_dir_all(p);
        }
    }
    // nur der Endstand zählt
    let mut old = read::times(dir);
    old.pop();
    for (_, t) in old {
        let _ = std::fs::remove_dir_all(t);
    }
    let t_solve = t0.elapsed().as_secs_f64();
    progress.report("Auswerten", Some(0.97));
    proc::run(foam, dir, "simpleFoam", &["-postProcess", "-dict", "system/auswertung", "-latestTime"], progress, |_| {})?;

    watch(live(setup, dir, &log));
    let r = evaluate(setup, dir, mesh, log, cores, [t_mesh, t_solve])?;
    let out = dir.join("ergebnis.json");
    let json = serde_json::to_string_pretty(&serde_json::json!({ "fall": setup, "ergebnis": r })).map_err(|e| CfdError::Input(e.to_string()))?;
    std::fs::write(&out, json).map_err(io_err(&out))?;
    Ok(r)
}

fn live(setup: &Setup, dir: &Path, log: &SolverLog) -> Live {
    if let Some(t) = &setup.tunnel {
        let f = read::forces(dir).unwrap_or_default();
        let (drag, lift) = f.iter().map(|f| t.split(f.0)).map(|f| (f[0], f[1])).unzip();
        return Live { iteration: log.iteration, residuals: log.residuals.clone(), drag, lift, ..Live::default() };
    }
    let (dp_static, dp_total) = measured(setup, dir).map(|m| m.pressure_drop(setup.fluid.density)).unwrap_or_default();
    Live { iteration: log.iteration, residuals: log.residuals.clone(), dp_static, dp_total, ..Live::default() }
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
            proc::run(foam, dir, "refineWallLayer", &["-overwrite", if setup.boundaries.iter().any(|b| matches!(b.kind, BoundaryKind::Slip)) { "(wall extension)" } else { "(wall)" }, &format!("{:.6}", l.ratio)], progress, |_| {})?;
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
    if let Some(t) = &setup.tunnel {
        // Was das Netz ausspart, muss das Teil sein
        mesh.volume_ratio = (t.volume() - mesh.volume) / surf.displaced();
        if !(0.7..1.3).contains(&mesh.volume_ratio) {
            return Err(CfdError::Geometry(format!(
                "das Netz spart {:.0} % vom Volumen des Teils aus – dünne Stellen brauchen kleinere Zellen (jetzt {:.3} mm)",
                100.0 * mesh.volume_ratio,
                setup.size
            )));
        }
        return Ok(mesh);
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

/// Endstand als eine Datei für ParaView (Geschwindigkeit in m/s, Druck in Pa). Für Rechner, die den Fallordner nicht sehen.
pub fn export_vtu(foam: &Foam, dir: &Path, progress: &Progress) -> Result<PathBuf> {
    let dir = &dir.canonicalize().map_err(io_err(dir))?;
    let time = read::latest(dir)?;
    let find = || {
        std::fs::read_dir(dir.join("VTK")).ok()?.flatten().map(|e| e.path().join("internal.vtu")).filter(|p| p.is_file()).max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
    };
    let age = |p: &Path| p.metadata().and_then(|m| m.modified()).ok();
    if let Some(p) = find().filter(|p| age(p) >= age(&time.join("p_Pa"))) {
        return Ok(p);
    }
    let fields = "(U p_Pa p_gesamt_Pa k omega yPlus)";
    proc::run(foam, dir, "foamToVTK", &["-latestTime", "-no-boundary", "-overwrite", "-name", "VTK", "-fields", fields], progress, |_| {})?;
    find().ok_or_else(|| CfdError::Foam("foamToVTK hat keine Datei geschrieben".into()))
}

/// Geschätzter Arbeitsspeicher [GB], gemessen am Duct mit 125 000 Zellen. Am meisten braucht das Vernetzen.
pub fn memory_estimate(cells: f64) -> f64 {
    0.1 + 2.6e-6 * cells
}

/// Kerne ohne Hyperthreading (doppelt belegte Kerne bremsen die Strömungsrechnung eher)
pub fn physical_cores() -> usize {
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

/// Messreihen einer Öffnung: statischer Druck, Gesamtdruck, Volumenstrom, Betrag des Volumenstroms
struct Series<'a> {
    b: &'a Boundary,
    inlet: bool,
    p: Vec<f64>,
    pt: Vec<f64>,
    q: Vec<f64>,
    qmag: Vec<f64>,
}

struct Measured<'a> {
    data: Vec<Series<'a>>,
    /// Iterationen, für die alle Werte vorliegen
    n: usize,
}

fn measured<'a>(setup: &'a Setup, dir: &Path) -> Result<Measured<'a>> {
    let mut data = Vec::new();
    for b in setup.boundaries.iter().filter(|b| write::is_opening(b)) {
        let s = |n: &str| read::series(dir, &format!("{}_{n}", b.patch));
        data.push(Series { b, inlet: matches!(b.kind, BoundaryKind::Inlet { .. }), p: s("p")?, pt: s("pt")?, q: s("q")?, qmag: s("qmag")? });
    }
    let n = data.iter().map(|d| d.p.len().min(d.pt.len()).min(d.q.len()).min(d.qmag.len())).min().unwrap_or(0);
    Ok(Measured { data, n })
}

impl Measured<'_> {
    /// Druckverlust je Iteration (statisch, gesamt) [Pa], mit dem Volumenstrom gewichtet
    fn pressure_drop(&self, rho: f64) -> (Vec<f64>, Vec<f64>) {
        let mean = |i: usize, inlet: bool, total: bool| {
            let (mut a, mut q) = (0.0, 0.0);
            for d in self.data.iter().filter(|d| d.inlet == inlet) {
                a += if total { d.pt[i] } else { d.p[i] } * d.q[i].abs();
                q += d.q[i].abs();
            }
            a / q
        };
        let drop = |total: bool| (0..self.n).map(|i| rho * (mean(i, true, total) - mean(i, false, total))).collect();
        (drop(false), drop(true))
    }
}

fn evaluate(setup: &Setup, dir: &Path, mesh: MeshCheck, log: SolverLog, cores: usize, seconds: [f64; 2]) -> Result<FlowResult> {
    let rho = setup.fluid.density;
    let mut openings = Vec::new();
    let m = measured(setup, dir)?;
    let (dp, dpt) = m.pressure_drop(rho);
    if m.n == 0 {
        return Err(CfdError::Foam("keine Messwerte – die Rechnung hat keine Iteration geschafft".into()));
    }
    let (mut q_in, mut q_sum) = (0.0, 0.0);
    for d in &m.data {
        let at = |v: &[f64]| settle(&v[..m.n], log.converged).0;
        let (q, qm) = (at(&d.q), at(&d.qmag));
        // OpenFOAM zählt nach außen positiv
        let flow = if d.inlet { -q } else { q };
        q_sum += q;
        if d.inlet {
            q_in += flow;
        }
        openings.push(Opening {
            label: d.b.label.clone(),
            inlet: d.inlet,
            flow,
            p_static: rho * at(&d.p),
            p_total: rho * at(&d.pt),
            backflow: (0.5 * (qm - flow) / qm).max(0.0),
        });
    }
    let forces = match &setup.tunnel {
        None => None,
        Some(t) => {
            let f = read::forces(dir)?;
            let part = |k: usize, pressure: bool| settle(&f.iter().map(|f| t.split(if pressure { f.1 } else { f.0 })[k]).collect::<Vec<_>>(), log.converged);
            let ((drag, swing), lift) = (part(0, false), part(1, false).0);
            let q = 0.5 * rho * t.velocity * t.velocity * t.frontal * 1e-6;
            Some(Forces { drag, lift, side: part(2, false).0, swing, cd: drag / q, cl: lift / q, friction: 1.0 - part(0, true).0 / drag, area: t.frontal })
        }
    };
    let ((dp_static, dp_swing), dp_total) = match &forces {
        Some(_) => ((0.0, 0.0), 0.0),
        None => (settle(&dp, log.converged), settle(&dpt, log.converged).0),
    };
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
        forces,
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
        solve(foam, &setup, &surf, &dir.join(name), progress, &|_| {}).map(|r| (r, setup.fluid.viscosity))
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
            let r = solve(&foam, &case.prepare(&surf).unwrap(), &surf, &d, &Progress::default(), &|_| {}).unwrap();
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
