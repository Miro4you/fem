//! Kommandozeile für Projekt-FEM.
//!
//!   projekt-fem rechnen <fall.toml> [-o ergebnis.vtu] [--loeser auto|direkt|iterativ]
//!   projekt-fem validieren

use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{bail, Context, Result};
use fem_core::generate::box_mesh;
use fem_core::{validate, Axis, Fix, Load, LocalFix, Material, Model, Order, Region, Selection, SolverKind};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    mesh: MeshDef,
    material: Material,
    #[serde(default)]
    group: Vec<GroupDef>,
    #[serde(default)]
    support: Vec<SupportDef>,
    #[serde(default)]
    load: Vec<LoadDef>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum MeshDef {
    /// Quader von (0,0,0) bis size
    Box {
        size: [f64; 3],
        cells: [usize; 3],
        #[serde(default = "default_order")]
        order: u8,
    },
}

fn default_order() -> u8 {
    2
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupDef {
    name: String,
    plane: Option<PlaneDef>,
    #[serde(rename = "box")]
    bbox: Option<BoxDef>,
    /// Wirkbereich: Last/Lager nur auf diesem Teil der Flächen
    region: Option<Region>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaneDef {
    axis: Axis,
    value: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BoxDef {
    min: [f64; 3],
    max: [f64; 3],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SupportDef {
    group: String,
    /// festgehaltene Richtungen, Standard: alle (feste Einspannung)
    fix: Option<Vec<Axis>>,
    /// lokale Lagerung: { type = "normal" } oder
    /// { type = "cylindrical", origin = [...], axis = [...], radial = true, tangential = false, axial = true }
    local: Option<LocalFix>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LoadDef {
    group: String,
    force: Option<[f64; 3]>,
    traction: Option<[f64; 3]>,
    pressure: Option<f64>,
    moment: Option<[f64; 3]>,
    bearing: Option<[f64; 3]>,
}

fn build_model(case: Case) -> Result<Model> {
    let mesh = match case.mesh {
        MeshDef::Box { size, cells, order } => {
            let order = match order {
                1 => Order::Linear,
                2 => Order::Quadratic,
                o => bail!("Ansatzordnung {o} gibt es nicht (1 = TET4, 2 = TET10)"),
            };
            box_mesh(size, cells, order)?
        }
    };
    let mut model = Model::new(mesh, case.material);
    for g in case.group {
        let sel = match (g.plane, g.bbox) {
            (Some(p), None) => Selection::Plane { axis: p.axis, value: p.value },
            (None, Some(b)) => Selection::Box { min: b.min, max: b.max },
            _ => bail!("Gruppe „{}“: genau eine Auswahl angeben (plane oder box)", g.name),
        };
        model = model.group_in(&g.name, sel, g.region);
    }
    for s in case.support {
        if let Some(local) = s.local {
            model = model.support_local(&s.group, local);
            continue;
        }
        let fix = match s.fix {
            None => Fix::all(),
            Some(axes) => {
                let mut f = Fix::default();
                for a in axes {
                    f.set(a, Some(0.0));
                }
                f
            }
        };
        model = model.support(&s.group, fix);
    }
    for l in case.load {
        let load = match (l.force, l.traction, l.pressure, l.moment, l.bearing) {
            (Some(force), None, None, None, None) => Load::Force { group: l.group, force },
            (None, Some(traction), None, None, None) => Load::Traction { group: l.group, traction },
            (None, None, Some(pressure), None, None) => Load::Pressure { group: l.group, pressure },
            (None, None, None, Some(moment), None) => Load::Moment { group: l.group, moment },
            (None, None, None, None, Some(force)) => Load::Bearing { group: l.group, force },
            _ => bail!("Last auf „{}“: genau eines von force, traction, pressure, moment oder bearing angeben", l.group),
        };
        model = model.load(load);
    }
    if model.supports.is_empty() {
        bail!("keine Lagerung definiert ([[support]])");
    }
    Ok(model)
}

fn run(path: &Path, out: Option<PathBuf>, solver: SolverKind) -> Result<()> {
    let text = std::fs::read_to_string(path).with_context(|| format!("{} nicht lesbar", path.display()))?;
    let case: Case = toml::from_str(&text).with_context(|| format!("Fehler in {}", path.display()))?;

    let t0 = Instant::now();
    let model = build_model(case)?.solver(solver);
    let mesh = &model.mesh;
    println!(
        "Netz:       {} Knoten, {} Elemente ({}), Volumen {:.4}",
        mesh.nodes.len(),
        mesh.n_elems(),
        if mesh.npe == 10 { "TET10" } else { "TET4" },
        mesh.volume()
    );
    let res = fem_core::solve(&model)?;
    let method = match res.iterations {
        Some(n) => format!("iterativ, {n} Iterationen"),
        None => "direkt".into(),
    };
    println!("Rechnung:   {} Unbekannte in {:.2} s ({method})", res.n_equations, t0.elapsed().as_secs_f64());

    let (n, u) = res.max_displacement();
    let p = mesh.nodes[n];
    println!("\nmax. Verschiebung:       {u:.6}  bei ({:.3}, {:.3}, {:.3})", p[0], p[1], p[2]);
    let (n, s) = res.max_von_mises();
    let p = mesh.nodes[n];
    println!("max. Vergleichsspannung: {s:.3}  bei ({:.3}, {:.3}, {:.3})  [von Mises]", p[0], p[1], p[2]);
    let s1 = res.principal.iter().map(|p| p[0]).fold(f64::NEG_INFINITY, f64::max);
    let s3 = res.principal.iter().map(|p| p[2]).fold(f64::INFINITY, f64::min);
    println!("Hauptspannungen:         σ1 max {s1:.3}   σ3 min {s3:.3}");
    if let Some(sf) = res.safety_factor(&model.material) {
        let re = model.material.yield_strength.unwrap();
        let verdict = if sf >= 1.0 { "hält (elastisch)" } else { "FLIESST – Bauteil versagt" };
        println!("Sicherheit gegen Fließen: S = {re} / {s:.3} = {sf:.2}  → {verdict}");
    }
    println!("\nLagerreaktionen:");
    for (name, r) in &res.reactions {
        println!("  {name:20} Fx {:>12.4}  Fy {:>12.4}  Fz {:>12.4}", r[0], r[1], r[2]);
    }

    let (l, r) = (res.total_load, res.total_reaction);
    println!("  {:20} Fx {:>12.4}  Fy {:>12.4}  Fz {:>12.4}", "Summe aller Lager", r[0], r[1], r[2]);
    println!("  {:20} Fx {:>12.4}  Fy {:>12.4}  Fz {:>12.4}", "Summe aller Lasten", l[0], l[1], l[2]);
    if res.reactions.len() > 1 {
        println!("  (Knoten, die zu mehreren Lagergruppen gehören, zählen in jeder Gruppe mit)");
    }

    let out = out.unwrap_or_else(|| path.with_extension("vtu"));
    let mut file = std::io::BufWriter::new(std::fs::File::create(&out).with_context(|| format!("{} nicht schreibbar", out.display()))?);
    fem_core::vtk::write_vtu(&mut file, mesh, &res)?;
    println!("\nErgebnis gespeichert: {} (z. B. mit ParaView öffnen)", out.display());
    Ok(())
}

fn validate_all() -> Result<()> {
    let checks = validate::all()?;
    let mut last = String::new();
    for c in &checks {
        if c.case != last {
            println!("\n{}", c.case);
            last = c.case.clone();
        }
        println!(
            "  {:38} FEM {:>12.6}   Theorie {:>12.6}   {:+7.3} %  {}",
            c.quantity,
            c.fem,
            c.theory,
            100.0 * c.rel_error(),
            if c.passed() { "ok" } else { "NICHT BESTANDEN" }
        );
    }
    let failed = checks.iter().filter(|c| !c.passed()).count();
    println!("\n{} von {} Prüfungen bestanden", checks.len() - failed, checks.len());
    if failed > 0 {
        bail!("{failed} Prüfung(en) nicht bestanden");
    }
    Ok(())
}

/// Strg+C: laufende Rechnung samt Teilprozessen und Container sauber beenden
fn cancel_flag() -> std::sync::Arc<std::sync::atomic::AtomicBool> {
    use std::sync::{atomic::AtomicBool, atomic::Ordering, Arc, OnceLock};
    static FLAG: OnceLock<Arc<AtomicBool>> = OnceLock::new();
    FLAG.get_or_init(|| {
        let flag = Arc::new(AtomicBool::new(false));
        let f = flag.clone();
        let _ = ctrlc::set_handler(move || {
            // zweites Strg+C beendet sofort
            if f.swap(true, Ordering::Relaxed) {
                std::process::exit(130);
            }
        });
        flag
    })
    .clone()
}

/// Fortschritt in einer Zeile (nur im Terminal, nicht in umgeleiteten Protokollen)
fn terminal_progress() -> fem_core::Progress {
    use std::io::{IsTerminal, Write};
    let show = std::io::stderr().is_terminal();
    fem_core::Progress::new(move |text, _| {
        if show {
            eprint!("\r\x1b[K{text}");
            let _ = std::io::stderr().flush();
        }
    })
    .with_cancel(cancel_flag())
}

fn clear_line() {
    use std::io::IsTerminal;
    if std::io::stderr().is_terminal() {
        eprint!("\r\x1b[K");
    }
}

/// Flächennummern einer STEP-Datei (für `surfaces = [...]`)
fn flow_faces(step: &Path) -> Result<()> {
    let s = cfd_core::Surface::from_step(step, None, &terminal_progress())?;
    clear_line();
    let volume = s.volume();
    s.check_closed()?;
    let part = cfd_core::room::Part::new(&s)?;
    let s = part.with_lids();
    println!("Volumen {:.4} dm³\n\nFläche       Größe [mm²]   Mitte [mm]                        Normale", volume * 1e-6);
    for f in s.faces() {
        let c = f.center.map(|x| if x.abs() < 5e-3 { 0.0 } else { x });
        let n = f.normal.map_or("gekrümmt".to_string(), |n| {
            let n = n.map(|x| if x.abs() < 5e-4 { 0.0 } else { x });
            format!("({:.2}, {:.2}, {:.2})", n[0], n[1], n[2])
        });
        println!("{:>6} {:>17.1}   ({:>8.2}, {:>8.2}, {:>8.2})   {n}", f.tag, f.area, c[0], c[1], c[2]);
    }
    if part.lids() > 0 {
        println!("\nFlächen ab {} sind Öffnungen des Bauteils (für space = \"inside\")", cfd_core::room::LID);
    }
    Ok(())
}

fn flow_check() -> Result<()> {
    let foam = cfd_core::foam::Foam::find()?;
    println!("OpenFOAM v{} · {}", foam.version, foam.place());
    let dir = std::env::temp_dir().join(format!("projekt-cfd-selbsttest-{}", std::process::id()));
    let r = cfd_core::run::self_test(&foam, &dir, &terminal_progress());
    clear_line();
    // bei Fehlern bleibt der Ordner mit den Protokollen stehen
    let r = r.with_context(|| format!("Selbsttest nicht bestanden, Protokolle in {}", dir.display()))?;
    let _ = std::fs::remove_dir_all(&dir);
    println!("Selbsttest bestanden: Volumenstrom stimmt, Reibung {:.1} % vom exakten Wert", 100.0 * r.friction_ratio);
    Ok(())
}

fn flow_validate(out: Option<PathBuf>) -> Result<()> {
    let foam = cfd_core::foam::Foam::find()?;
    println!("OpenFOAM v{} · {} · dauert einige Minuten\n", foam.version, foam.place());
    let keep = out.is_some();
    let dir = out.unwrap_or_else(|| std::env::temp_dir().join(format!("projekt-cfd-pruefung-{}", std::process::id())));
    let good = cfd_core::validate::all(&foam, &dir, &terminal_progress(), |name, r| {
        clear_line();
        match r {
            Ok(c) => println!(
                "{:33} {:33} {:>9.4}   Vergleich {:>9.4} ({})   {:+.1} % von ±{:.0} %   {}",
                c.case,
                c.quantity,
                c.value,
                c.reference,
                c.source,
                100.0 * c.rel_error(),
                100.0 * c.tolerance,
                if c.passed() { "ok" } else { "NICHT BESTANDEN" }
            ),
            Err(e) => println!("{name}: NICHT BESTANDEN – {e}"),
        }
    });
    clear_line();
    if !good? {
        bail!("nicht alle Prüffälle bestanden, Rechnungen in {}", dir.display());
    }
    if !keep {
        let _ = std::fs::remove_dir_all(&dir);
    }
    Ok(())
}

/// Eingabedatei lesen; liefert auch den Pfad der STEP-Datei (gilt relativ zur Eingabedatei)
fn flow_case(path: &Path, cores: Option<usize>) -> Result<(cfd_core::FlowCase, PathBuf)> {
    let text = std::fs::read_to_string(path).with_context(|| format!("{} nicht lesbar", path.display()))?;
    let mut case: cfd_core::FlowCase = toml::from_str(&text).with_context(|| format!("Fehler in {}", path.display()))?;
    if let Some(n) = cores {
        case.solver.cores = n;
    }
    let step = path.parent().unwrap_or(Path::new(".")).join(&case.geometry);
    Ok((case, step))
}

fn flow_study(path: &Path, out: Option<PathBuf>, cores: Option<usize>) -> Result<()> {
    let (mut case, step) = flow_case(path, cores)?;
    let foam = cfd_core::foam::Foam::find()?;
    let progress = terminal_progress();
    let dir = out.unwrap_or_else(|| path.with_extension("netzstudie.stroemung"));
    let s = cfd_core::study::study(&foam, &mut case, &step, &dir, &progress, &|_| {}, &|_| Ok(()));
    clear_line();
    let s = s?;
    if s.drag.is_some() {
        println!("{:8} {:>10} {:>10} {:>14} {:>8}", "Netz", "Zelle [mm]", "Zellen", "Widerstand [N]", "cw");
        for (name, (h, r)) in ["grob", "mittel", "fein"].iter().zip(&s.runs) {
            let f = r.forces.as_ref().map_or((0.0, 0.0), |f| (f.drag, f.cd));
            println!("{name:8} {h:>10.2} {:>10} {:>14.4} {:>8.3}", r.mesh.cells, f.0, f.1);
        }
    } else {
        println!("{:8} {:>10} {:>10} {:>18} {:>16} {:>8} {:>7}   Konvergenz", "Netz", "Zelle [mm]", "Zellen", "Δp statisch [Pa]", "Δp gesamt [Pa]", "ζ", "y⁺");
        for (name, (h, r)) in ["grob", "mittel", "fein"].iter().zip(&s.runs) {
            println!(
                "{name:8} {h:>10.2} {:>10} {:>18.2} {:>16.2} {:>8.2} {:>7}   {}",
                r.mesh.cells,
                r.dp_static,
                r.dp_total,
                r.zeta,
                r.y_plus.map_or("–".into(), |y| format!("{:.0}", y[2])),
                if r.log.converged { format!("ja, {} Iterationen", r.log.iteration) } else { format!("nein, Schwankung ±{:.2} Pa", r.dp_swing) }
            );
        }
    }
    println!();
    let rows = match s.drag {
        Some(d) => vec![("Widerstand", d, "N")],
        None => vec![("Druckverlust statisch", s.dp_static, "Pa"), ("Druckverlust gesamt", s.dp_total, "Pa")],
    };
    for (what, e, unit) in rows {
        let percent = 100.0 * e.uncertainty / e.value.abs();
        let how = if e.monotonic { "die Netze nähern sich einem Endwert" } else { "kein gleichmäßiger Verlauf, aus der Streuung geschätzt" };
        println!("{what:22} {:.4} ± {:.4} {unit}  (±{percent:.1} %, {how})", e.value, e.uncertainty);
    }
    println!("\nDie Unsicherheit umfasst nur Netz und Rechenverlauf, nicht das Turbulenzmodell oder ungenaue Randwerte.");
    println!("Ergebnisse: {}", dir.display());
    Ok(())
}

fn flow_run(path: &Path, out: Option<PathBuf>, cores: Option<usize>) -> Result<()> {
    use cfd_core::case::BoundaryKind;
    use cfd_core::judge::Level;
    let (mut case, step) = flow_case(path, cores)?;
    let foam = cfd_core::foam::Foam::find()?;
    let progress = terminal_progress();
    let dir = out.unwrap_or_else(|| path.with_extension("stroemung"));
    let done = cfd_core::run::solve_case(&foam, &mut case, &step, false, &dir, &progress, &|_| {}, &|_| Ok(()));
    clear_line();
    let (setup, r) = done?;
    println!("Medium:     {} (ρ = {} kg/m³, μ = {:.3e} Pa·s)", setup.fluid.name, setup.fluid.density, setup.fluid.viscosity);
    println!("Strömung:   Re = {:.0} → {}", setup.reynolds, if setup.turbulent { "turbulent (k-ω-SST)" } else { "laminar" });
    for b in &setup.boundaries {
        let what = match b.kind {
            BoundaryKind::Inlet { velocity, .. } => format!("Einlass, {velocity:.3} m/s"),
            BoundaryKind::Outlet { pressure } => format!("Auslass, {pressure} Pa"),
            BoundaryKind::Symmetry => "Symmetrie".into(),
            BoundaryKind::Wall => "Wand".into(),
            BoundaryKind::Slip => "reibungsfrei".into(),
            BoundaryKind::Ground { velocity: v } => format!("Boden, bewegt mit ({:.2}, {:.2}, {:.2}) m/s", v[0], v[1], v[2]),
        };
        println!("  {:12} Flächen {:?}: {what}", b.label, b.surfaces);
    }
    println!("OpenFOAM:   v{} · {} · Zellgröße {:.2} mm", foam.version, foam.place(), setup.size);
    println!(
        "Rechnung:   {} Zellen, {} Iterationen, {} Kern(e), Netz {:.1} s, Lösen {:.1} s\n",
        r.mesh.cells, r.log.iteration, r.cores, r.seconds[0], r.seconds[1]
    );
    if let Some(f) = &r.forces {
        println!("Widerstand:             {:.4} N{}   (Beiwert cw = {:.3} mit Stirnfläche {:.1} cm²)", f.drag, if r.log.converged { String::new() } else { format!(" ± {:.4}", f.swing) }, f.cd, f.area / 100.0);
        println!("Auftrieb:               {:.4} N   (Beiwert {:.3})", f.lift, f.cl);
        println!("Anteil der Reibung:     {:.0} % des Widerstands", 100.0 * f.friction);
    } else {
        println!("Druckverlust statisch:  {:.2} Pa{}", r.dp_static, if r.log.converged { String::new() } else { format!("  ± {:.2}", r.dp_swing) });
        println!("Druckverlust gesamt:    {:.2} Pa   (Verlustbeiwert ζ = {:.2})", r.dp_total, r.zeta);
    }
    if let Some(u) = r.u_max {
        println!("größte Geschwindigkeit: {u:.2} m/s");
    }
    println!("\n{:14} {:>12} {:>14} {:>14}", "Öffnung", "m³/h", "p stat. [Pa]", "p ges. [Pa]");
    for o in &r.openings {
        println!("{:14} {:>12.2} {:>14.2} {:>14.2}", o.label, o.flow * 3600.0, o.p_static, o.p_total);
    }
    println!("\nBeurteilung:");
    for f in &r.findings {
        let mark = match f.level {
            Level::Ok => "ok     ",
            Level::Hint => "HINWEIS",
            Level::Bad => "PROBLEM",
        };
        println!("  {mark}  {}: {}", f.topic, f.text);
    }
    println!("\nIn ParaView öffnen: {}", r.case_dir.join("fall.foam").display());
    Ok(())
}

const USAGE: &str = "Projekt-FEM – lineare Statik für 3D-Bauteile

Verwendung:
  projekt-fem rechnen <fall.toml> [-o ergebnis.vtu]   Rechnung ausführen
  projekt-fem validieren                              Lehrbuchfälle gegen Theorie prüfen
  projekt-fem stroemung <fall.toml> [-o ordner]       Strömung rechnen (OpenFOAM)
  projekt-fem stroemung netzstudie <fall.toml>        auf drei Netzen rechnen, Unsicherheit schätzen
  projekt-fem stroemung validieren                    Strömung gegen Theorie und Messungen prüfen
  projekt-fem stroemung flaechen <raum.step>          Flächennummern für Ein- und Auslass anzeigen
  projekt-fem stroemung pruefen                       OpenFOAM suchen und Selbsttest rechnen

Optionen für „rechnen“:
  -o <datei.vtu>                     Ergebnisdatei (Standard: neben der Eingabedatei)
  --loeser auto|direkt|iterativ      Gleichungslöser (Standard auto: iterativ ab 50 000 Unbekannten)

Optionen für „stroemung“:
  -o <ordner>                        Fallordner (Standard: neben der Eingabedatei)
  --kerne <n>                        Rechenkerne (Standard: automatisch)";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("rechnen" | "run") if args.len() >= 2 => {
            let opt = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1));
            let out = opt("-o").map(PathBuf::from);
            match opt("--loeser").map(String::as_str) {
                None | Some("auto") => run(Path::new(&args[1]), out, SolverKind::Auto),
                Some("direkt") => run(Path::new(&args[1]), out, SolverKind::Direct),
                Some("iterativ") => run(Path::new(&args[1]), out, SolverKind::Iterative),
                Some(o) => Err(anyhow::anyhow!("unbekannter Löser „{o}“ (auto, direkt oder iterativ)")),
            }
        }
        Some("validieren" | "validate") => validate_all(),
        Some("stroemung" | "strömung") if args.len() >= 2 => {
            let opt = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1));
            match (args[1].as_str(), args.get(2)) {
                ("pruefen", _) => flow_check(),
                ("validieren", _) => flow_validate(opt("-o").map(PathBuf::from)),
                ("netzstudie", None) => Err(anyhow::anyhow!("Eingabedatei angeben")),
                ("flaechen", Some(step)) => flow_faces(Path::new(step)),
                ("flaechen", None) => Err(anyhow::anyhow!("STEP-Datei angeben")),
                (case, next) => match opt("--kerne").map(|n| n.parse::<usize>()).transpose() {
                    Ok(cores) if case == "netzstudie" => {
                        flow_study(Path::new(next.map_or("", |n| n)), opt("-o").map(PathBuf::from), cores)
                    }
                    Ok(cores) => flow_run(Path::new(case), opt("-o").map(PathBuf::from), cores),
                    Err(_) => Err(anyhow::anyhow!("--kerne: ganze Zahl angeben")),
                },
            }
        }
        _ => {
            println!("{USAGE}");
            return;
        }
    };
    if let Err(e) = result {
        eprintln!("Fehler: {e:#}");
        std::process::exit(1);
    }
}
