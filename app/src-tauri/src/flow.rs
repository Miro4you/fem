//! Reiter „Strömung“: Geometrie zeigen, Eingaben prüfen, Aufträge anlegen und verwalten.
//!
//! Gerechnet wird in einem eigenen Prozess (dasselbe Programm mit `WORKER_ARG`). Er läuft weiter, wenn das Fenster
//! oder der Browser geschlossen wird; die Verständigung geht über Dateien, siehe `cfd_core::jobs`.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use cfd_core::field::{self, Field, Seeds};
use cfd_core::fluid::Fluid;
use cfd_core::foam::Foam;
use cfd_core::jobs::{Detail, Kind, Queue, Row, State};
use cfd_core::case::Space;
use cfd_core::room::Part;
use cfd_core::{CfdError, FlowCase, Progress, Setup, Surface};
use fem_core::flow::{Check, FlowSurface};
use serde::{Deserialize, Serialize};

pub const WORKER_ARG: &str = "--stroemung-rechnen";

fn text(e: impl ToString) -> String {
    e.to_string()
}

// --- Ablage -------------------------------------------------------------------------------------

/// Ordner der Rechnungen: `PROJEKT_FEM_STROEMUNG`, sonst im Datenordner des Benutzers (Rechnungen werden groß und
/// gehören nicht zu den Einstellungen)
pub fn root() -> Result<PathBuf, String> {
    let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(p) = var("PROJEKT_FEM_STROEMUNG") {
        return Ok(p);
    }
    let base = var("XDG_DATA_HOME")
        .or_else(|| var("HOME").map(|h| h.join(".local/share")))
        .or_else(|| var("LOCALAPPDATA"))
        .ok_or("Kein Datenordner gefunden")?;
    Ok(base.join("projekt-fem").join("stroemung"))
}

fn queue() -> Result<Queue, String> {
    Queue::open(&root()?).map_err(text)
}

// --- Rechenprozess --------------------------------------------------------------------------------

/// Pfad des eigenen Programms. Wurde es seit dem Start neu gebaut, hängt Linux „ (deleted)“ an.
fn own_program() -> Result<PathBuf, String> {
    // im AppImage ist der eigene Pfad nur eingehängt, solange das Fenster offen ist
    if let Some(p) = std::env::var_os("APPIMAGE") {
        return Ok(p.into());
    }
    let p = std::env::current_exe().map_err(text)?;
    Ok(match p.to_str().and_then(|s| s.strip_suffix(" (deleted)")) {
        Some(s) => s.into(),
        None => p,
    })
}

/// Rechenprozess starten, falls etwas wartet und keiner läuft
fn ensure_worker(q: &Queue) -> Result<(), String> {
    static LAST: Mutex<Option<std::thread::JoinHandle<()>>> = Mutex::new(None);
    if !q.needs_worker() {
        return Ok(());
    }
    let mut last = LAST.lock().map_err(text)?;
    // schon gestartet, hat nur die Sperre noch nicht genommen
    if last.as_ref().is_some_and(|t| !t.is_finished()) {
        return Ok(());
    }
    let log = std::fs::File::create(q.root().join("rechenprozess.log")).map_err(text)?;
    let mut c = Command::new(own_program()?);
    c.arg(WORKER_ARG).env("PROJEKT_FEM_STROEMUNG", q.root()).stdin(Stdio::null()).stdout(Stdio::null()).stderr(log);
    #[cfg(unix)]
    // SAFETY: setsid und nice sind nach fork erlaubt
    unsafe {
        use std::os::unix::process::CommandExt;
        c.pre_exec(|| {
            // eigene Sitzung: Schließen des Terminals beendet die Rechnung nicht
            libc::setsid();
            // Bedienung hat Vorrang
            let _ = libc::nice(10);
            Ok(())
        });
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0000_0008 | 0x0000_0200); // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
    }
    let mut child = c.spawn().map_err(|e| format!("Rechenprozess startet nicht: {e}"))?;
    *last = Some(std::thread::spawn(move || {
        let _ = child.wait();
    }));
    Ok(())
}

/// Einstieg des Rechenprozesses
pub fn run_worker() {
    if let Err(e) = queue().and_then(|q| q.work().map_err(text)) {
        eprintln!("Fehler: {e}");
        std::process::exit(1);
    }
}

// --- OpenFOAM -------------------------------------------------------------------------------------

#[derive(Serialize)]
pub struct Status {
    /// z. B. „v2506 · Docker-Image …“, leer wenn nicht gefunden
    foam: Option<String>,
    error: Option<String>,
    /// Rechenkerne ohne Hyperthreading und insgesamt
    cores: usize,
    threads: usize,
    /// freier Arbeitsspeicher [GB]
    memory: Option<f64>,
    /// Ablage der Rechnungen
    dir: Option<String>,
}

/// einmal gefundenes OpenFOAM merken (die Suche startet unter Umständen einen Container)
fn foam() -> Result<Foam, String> {
    static FOUND: Mutex<Option<Foam>> = Mutex::new(None);
    let mut f = FOUND.lock().map_err(text)?;
    if f.is_none() {
        *f = Some(Foam::find().map_err(text)?);
    }
    f.clone().ok_or_else(String::new)
}

pub fn status() -> Status {
    let f = foam();
    Status {
        foam: f.as_ref().ok().map(|f| format!("v{} · {}", f.version, f.place())),
        error: f.err(),
        cores: cfd_core::run::physical_cores(),
        threads: std::thread::available_parallelism().map_or(1, |n| n.get()),
        memory: free_memory(),
        dir: root().ok().map(|p| p.display().to_string()),
    }
}

fn free_memory() -> Option<f64> {
    let t = std::fs::read_to_string("/proc/meminfo").ok()?;
    let kb: f64 = t.lines().find_map(|l| l.strip_prefix("MemAvailable:"))?.split_whitespace().next()?.parse().ok()?;
    let host = kb / 1e6;
    Some(container_memory().map_or(host, |c| host.min(c)))
}

/// Im Container zählt dessen Grenze (mem_limit), /proc/meminfo zeigt den ganzen Rechner. cgroup v2, sonst v1 [GB]
fn container_memory() -> Option<f64> {
    let v2 = ("/sys/fs/cgroup/", "memory.max", "memory.current", "inactive_file ");
    let v1 = ("/sys/fs/cgroup/memory/", "memory.limit_in_bytes", "memory.usage_in_bytes", "total_inactive_file ");
    [v2, v1].into_iter().find_map(|(dir, max, used, cache)| {
        let read = |f: &str| std::fs::read_to_string(format!("{dir}{f}")).ok();
        let num = |t: String| t.trim().parse::<f64>().ok();
        // Zwischenspeicher für Dateien gibt das System bei Bedarf wieder her
        let cache = read("memory.stat").and_then(|t| t.lines().find_map(|l| l.strip_prefix(cache).map(str::to_string))).and_then(num).unwrap_or(0.0);
        Some((num(read(max)?)? - num(read(used)?)? + cache).max(0.0) / 1e9)
    })
}

// --- Geometrie ------------------------------------------------------------------------------------

/// Oberfläche für die 3D-Ansicht, gleiche Felder wie `MeshView`
#[derive(Serialize)]
pub struct GeometryView {
    positions: Vec<f32>,
    triangles: Vec<u32>,
    tri_surface: Vec<i32>,
    feature_edges: Vec<u32>,
    mesh_edges: Vec<u32>,
    bbox: [[f64; 3]; 2],
    /// [mm³]
    volume: f64,
    surfaces: Vec<cfd_core::surface::FaceInfo>,
    /// durchgehende Öffnungen mit ebenem Rand: ein Zeichen, dass es ein Bauteil ist und kein Luftraum
    openings: usize,
    /// Hinweis, falls die Geometrie so nicht rechenbar ist
    problem: Option<String>,
}

/// Oberfläche einlesen; die letzten bleiben im Speicher, weil jede Eingabe sie zum Prüfen braucht
fn surface(path: &str) -> Result<Arc<Surface>, String> {
    type Key = (PathBuf, Option<SystemTime>);
    static KEEP: Mutex<VecDeque<(Key, Arc<Surface>)>> = Mutex::new(VecDeque::new());
    let p = PathBuf::from(path);
    let key = (p.clone(), std::fs::metadata(&p).and_then(|m| m.modified()).ok());
    if let Some((_, s)) = KEEP.lock().map_err(text)?.iter().find(|(k, _)| *k == key) {
        return Ok(s.clone());
    }
    let s = Arc::new(Surface::from_step(&p, None, &Progress::default()).map_err(text)?);
    let mut k = KEEP.lock().map_err(text)?;
    k.push_front((key, s.clone()));
    k.truncate(4);
    Ok(s)
}

/// Geometrie, wie man sie anklickt. Beim Bauteil sind seine Öffnungen eigene Flächen (Nummern ab `room::LID`).
pub fn open(path: &str, space: Space) -> Result<GeometryView, String> {
    let s = surface(path)?;
    if space == Space::Fluid && s.bodies > 1 {
        let problem = format!("Die Datei enthält {} Körper. Gebraucht wird nur der durchströmte Raum als ein Körper. Ist es ein Bauteil, oben „Im Bauteil“ oder „Um das Bauteil“ wählen.", s.bodies);
        return Ok(GeometryView { problem: Some(problem), ..view(&s) });
    }
    if space == Space::Outside || s.check_closed().is_err() {
        return Ok(view(&s));
    }
    let part = Part::new(&s).map_err(text)?;
    if space == Space::Fluid {
        return Ok(GeometryView { openings: part.lids(), ..view(&s) });
    }
    let problem = (part.lids() == 0).then(|| "Am Bauteil ist keine Öffnung mit ebenem Rand zu finden. Den Luftraum dann in Onshape als eigenen Körper anlegen.".to_string());
    Ok(GeometryView { volume: s.volume(), problem, ..view(&part.with_lids()) })
}

/// Raum, in dem gerechnet wird (zum Ansehen)
pub fn room(a: &CheckArgs) -> Result<GeometryView, String> {
    Ok(view(&a.case.room(&*surface(&a.path)?).map_err(text)?))
}

fn view(s: &Surface) -> GeometryView {
    // Kante → Fläche auf der einen Seite, Rand zwischen zwei CAD-Flächen?
    let mut edges: HashMap<(usize, usize), (i32, bool)> = HashMap::new();
    for (t, &tag) in s.tris.iter().zip(&s.tag) {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            edges.entry((a.min(b), a.max(b))).and_modify(|e| e.1 = e.0 != tag).or_insert((tag, true));
        }
    }
    let flat = |only: bool| edges.iter().filter(|(_, v)| !only || v.1).flat_map(|(&(a, b), _)| [a as u32, b as u32]).collect();
    let (lo, hi) = s.bbox();
    GeometryView {
        positions: s.points.iter().flat_map(|p| p.map(|x| x as f32)).collect(),
        triangles: s.tris.iter().flat_map(|t| t.map(|i| i as u32)).collect(),
        tri_surface: s.tag.clone(),
        feature_edges: flat(true),
        mesh_edges: flat(false),
        bbox: [lo, hi],
        volume: s.volume(),
        surfaces: s.faces(),
        openings: 0,
        problem: s.check_closed().err().map(text),
    }
}

// --- Prüfen und starten -----------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct CheckArgs {
    pub path: String,
    pub case: FlowCase,
}

#[derive(Serialize)]
pub struct CheckView {
    /// Bauteil undicht; dann fehlt alles andere
    leak: Option<Leak>,
    #[serde(flatten)]
    plan: Option<Plan>,
}

#[derive(Serialize)]
pub struct Leak {
    text: String,
    /// Öffnungen, die noch zuzuordnen sind
    lids: Vec<i32>,
    at: Option<[f64; 3]>,
}

#[derive(Serialize)]
pub struct Plan {
    setup: Setup,
    /// geschätzte Zellzahl und Arbeitsspeicher [GB]
    cells: f64,
    memory: f64,
    memory_free: Option<f64>,
    /// dieselben Angaben für das feinste Netz der Netzstudie
    study_cells: f64,
    study_memory: f64,
}

pub fn check(a: &CheckArgs) -> Result<CheckView, String> {
    let s = match a.case.room(&*surface(&a.path)?) {
        Err(CfdError::Leak { text, lids, at }) => return Ok(CheckView { leak: Some(Leak { text, lids, at }), plan: None }),
        r => r.map_err(text)?,
    };
    let setup = a.case.prepare(&s).map_err(text)?;
    let cells = setup.cells(&s);
    let mut finer = a.case.clone();
    finer.mesh.size = Some(setup.size / cfd_core::study::STEP);
    // zu fein für die Netzstudie: dann lässt die Oberfläche sie nicht zu
    let fine = finer.prepare(&s).map_or(f64::MAX, |f| f.cells(&s));
    let memory = cfd_core::run::memory_estimate;
    let plan = Plan { cells, memory: memory(cells), memory_free: free_memory(), study_cells: fine, study_memory: memory(fine), setup };
    Ok(CheckView { leak: None, plan: Some(plan) })
}

#[derive(Deserialize)]
pub struct StartArgs {
    pub path: String,
    pub case: FlowCase,
    pub name: String,
    #[serde(default)]
    pub kind: Kind,
}

pub fn start(a: &StartArgs) -> Result<String, String> {
    // Fehler gleich melden, nicht erst im Auftrag
    let s = surface(&a.path)?;
    s.check_closed().map_err(text)?;
    a.case.prepare(&a.case.room(&s).map_err(text)?).map_err(text)?;
    foam()?;
    let q = queue()?;
    let id = q.add(&a.name, Path::new(&a.path), a.case.clone(), a.kind).map_err(text)?;
    ensure_worker(&q)?;
    Ok(id)
}

// --- Aufträge -------------------------------------------------------------------------------------

pub fn jobs() -> Result<Vec<Row>, String> {
    let q = queue()?;
    ensure_worker(&q)?;
    Ok(q.list())
}

pub fn job(id: &str) -> Result<Detail, String> {
    queue()?.detail(id).map_err(text)
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Cancel,
    /// vom letzten Stand weiter
    Resume,
    /// von vorn
    Restart,
    Remove,
}

#[derive(Deserialize)]
pub struct ActionArgs {
    pub id: String,
    pub action: Action,
    /// zusätzliche Iterationen beim Fortsetzen
    #[serde(default)]
    pub more: usize,
}

pub fn action(a: &ActionArgs) -> Result<(), String> {
    let q = queue()?;
    match a.action {
        Action::Cancel => q.cancel(&a.id),
        Action::Resume => q.restart(&a.id, false, a.more),
        Action::Restart => q.restart(&a.id, true, 0),
        Action::Remove => q.remove(&a.id),
    }
    .map_err(text)?;
    ensure_worker(&q)
}

// --- Strömungsfeld ansehen --------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(tag = "what", rename_all = "lowercase")]
pub enum Look {
    Info,
    /// Ebene normal·x = offset [mm]
    Slice { normal: [f64; 3], offset: f64 },
    Wall,
    Backflow,
    Lines { from: Seeds, count: usize },
    /// Werte entlang einer Strecke [mm]
    Sample { a: [f64; 3], b: [f64; 3] },
}

#[derive(Deserialize)]
pub struct FieldArgs {
    pub id: String,
    #[serde(flatten)]
    pub look: Look,
}

/// zuletzt angesehene Felder: (Zeitordner, Feld, zuletzt benutzt). Zwei genügen für den Vergleich.
static FIELDS: Mutex<Vec<(PathBuf, Arc<Field>, Instant)>> = Mutex::new(Vec::new());
const FIELD_KEEP: Duration = Duration::from_secs(600);

fn load_field(id: &str) -> Result<Arc<Field>, String> {
    let q = queue()?;
    let case = q.case_dir(id).map_err(text)?;
    // eine fortgesetzte Rechnung hat danach einen anderen Zeitordner
    let key = cfd_core::foam::read::latest(&case).map_err(text)?;
    let mut all = FIELDS.lock().map_err(text)?;
    if let Some(e) = all.iter_mut().find(|e| e.0 == key) {
        e.2 = Instant::now();
        return Ok(e.1.clone());
    }
    let fluid = Fluid::from_def(&q.load(id).map_err(text)?.case.fluid).map_err(text)?;
    // Sperre halten: zwei Anfragen sollen dasselbe Feld nicht doppelt lesen
    let f = Arc::new(Field::load(&case, fluid.density).map_err(text)?);
    all.sort_by_key(|e| std::cmp::Reverse(e.2));
    all.truncate(1);
    if all.is_empty() {
        // Speicher freigeben, wenn niemand mehr hinsieht
        std::thread::spawn(|| loop {
            std::thread::sleep(FIELD_KEEP / 4);
            let Ok(mut all) = FIELDS.lock() else { return };
            all.retain(|e| e.2.elapsed() < FIELD_KEEP);
            if all.is_empty() {
                return;
            }
        });
    }
    all.push((key, f.clone(), Instant::now()));
    Ok(f)
}

#[derive(Serialize)]
#[serde(untagged)]
pub enum Seen {
    Info(field::Info),
    Surface(field::Colored),
    Lines(field::Lines),
    Samples(field::Samples),
}

/// Ausschnitt des Feldes
pub fn look(a: &FieldArgs) -> Result<Seen, String> {
    let f = load_field(&a.id)?;
    Ok(match &a.look {
        Look::Info => Seen::Info(f.info()),
        Look::Slice { normal, offset } => Seen::Surface(f.slice(*normal, *offset).map_err(text)?),
        Look::Wall => Seen::Surface(f.wall()),
        Look::Backflow => Seen::Surface(f.backflow()),
        Look::Lines { from, count } => Seen::Lines(f.streamlines(*from, *count)),
        Look::Sample { a, b } => Seen::Samples(f.sample(*a, *b, 300)),
    })
}

// --- Last für die Festigkeitsrechnung ----------------------------------------------------------------

/// Druck und Wandreibung einer fertigen Rechnung
pub fn wall(id: &str) -> Result<Arc<FlowSurface>, String> {
    static LAST: Mutex<Option<(PathBuf, Arc<FlowSurface>)>> = Mutex::new(None);
    let q = queue()?;
    let job = q.load(id).map_err(|_| "Die Strömungsrechnung gibt es auf diesem Rechner nicht (mehr). In der Last eine andere wählen.".to_string())?;
    if job.state != State::Done {
        return Err(format!("Die Strömungsrechnung „{}“ ist nicht fertig.", job.name));
    }
    let case = q.case_dir(id).map_err(text)?;
    let key = cfd_core::foam::read::latest(&case).map_err(text)?;
    if let Some((_, w)) = LAST.lock().map_err(text)?.as_ref().filter(|l| l.0 == key) {
        return Ok(w.clone());
    }
    let fluid = Fluid::from_def(&job.case.fluid).map_err(text)?;
    let w = Arc::new(load_field(id)?.wall_load(&case, &fluid).map_err(text)?);
    *LAST.lock().map_err(text)? = Some((key, w.clone()));
    Ok(w)
}

/// Bauteil einer Rechnung zum Öffnen im FEM: eigene Kopie, sie bleibt, wenn die Rechnung gelöscht wird
pub fn part(id: &str) -> Result<PathBuf, String> {
    let q = queue()?;
    let name = q.load(id).map_err(text)?.name;
    let dir = crate::cad::inbox_dir()?.join(format!("stroemung-{id}"));
    std::fs::create_dir_all(&dir).map_err(text)?;
    let path = dir.join(format!("{}.step", crate::cad::clean_name(&name)));
    std::fs::copy(q.geometry(id).map_err(text)?, &path).map_err(text)?;
    Ok(path)
}

/// zulässige Abweichung der Kräfte und nötiger Anteil der Wand, der am Bauteil anliegt
const FORCE_LIMIT: f64 = 0.02;
const SHARE_LIMIT: f64 = 0.95;

/// Was an der übertragenen Last nicht stimmt
pub fn complaint(k: &Check) -> Option<String> {
    let percent = |x: f64| format!("{:.1} %", 100.0 * x).replace('.', ",");
    if k.area <= 0.0 {
        return Some("Die Strömungsrechnung berührt das Bauteil nirgends. Gehört sie zu diesem Teil, und liegt es an derselben Stelle?".into());
    }
    if k.share < SHARE_LIMIT {
        return Some(format!(
            "Nur {} der Wand aus der Strömungsrechnung liegen am Bauteil an, der Rest der Kraft fehlt hier. Wurde das Teil danach geändert oder verschoben, die Strömung neu rechnen.",
            percent(k.share)
        ));
    }
    (k.deviation() > FORCE_LIMIT).then(|| {
        format!("Die Kraft aus der Strömung kommt nur ungenau an, Abweichung {} (zulässig 2 %). Das FEM-Netz feiner machen.", percent(k.deviation()))
    })
}

#[derive(Serialize)]
pub struct LoadView {
    #[serde(flatten)]
    check: Check,
    deviation: f64,
    complaint: Option<String>,
    /// CAD-Flächen, die überwiegend in der Strömung liegen
    surfaces: Vec<i32>,
}

pub fn load_view(mesh: &fem_core::Mesh, faces: &[fem_core::Face], id: &str) -> Result<LoadView, String> {
    let t = fem_core::flow::transfer(mesh, faces, &(0..faces.len()).collect::<Vec<_>>(), &*wall(id)?);
    let mut area: HashMap<i32, [f64; 2]> = HashMap::new();
    for f in faces {
        let c: Vec<[f64; 3]> = f.nodes.iter().map(|n| mesh.nodes[*n]).collect();
        let a: f64 = fem_core::element::tri_integration_points(&c, 1).iter().map(|q| q.nda.norm()).sum();
        area.entry(f.tag.unwrap_or(0)).or_default()[1] += a;
    }
    for (f, a) in &t.faces {
        area.entry(faces[*f].tag.unwrap_or(0)).or_default()[0] += a;
    }
    let mut surfaces: Vec<i32> = area.into_iter().filter(|(_, [wet, all])| *wet > 0.5 * all).map(|x| x.0).collect();
    surfaces.sort_unstable();
    Ok(LoadView { deviation: t.check.deviation(), complaint: complaint(&t.check), check: t.check, surfaces })
}

// --- ParaView -------------------------------------------------------------------------------------

/// Endstand als eine Datei (für den Browser zum Herunterladen)
pub fn vtu(id: &str) -> Result<PathBuf, String> {
    // zwei Anfragen gleichzeitig würden dieselbe Datei schreiben
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().map_err(text)?;
    cfd_core::run::export_vtu(&foam()?, &queue()?.case_dir(id).map_err(text)?, &Progress::default()).map_err(text)
}

/// ParaView auf diesem Rechner mit dem Fallordner öffnen
pub fn paraview(id: &str) -> Result<(), String> {
    let file = queue()?.case_dir(id).map_err(text)?.join("fall.foam");
    let mut tries: Vec<(&str, Vec<&str>)> = vec![("paraview", vec![])];
    if cfg!(target_os = "linux") {
        let flatpak = Command::new("flatpak").args(["info", "org.paraview.ParaView"]).stdout(Stdio::null()).stderr(Stdio::null()).status();
        if flatpak.is_ok_and(|s| s.success()) {
            tries.push(("flatpak", vec!["run", "org.paraview.ParaView"]));
        }
    }
    if cfg!(target_os = "macos") {
        tries = vec![("open", vec!["-a", "ParaView"])];
    }
    for (program, args) in tries {
        if let Ok(mut c) = Command::new(program).args(args).arg(&file).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
            std::thread::spawn(move || c.wait());
            return Ok(());
        }
    }
    Err(format!("ParaView nicht gefunden. In ParaView von Hand öffnen: {}", file.display()))
}

// --- Projektdatei -----------------------------------------------------------------------------------

pub fn store_step(name: &str, data: &str) -> Result<String, String> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(text)?;
    let dir = std::env::temp_dir().join("projekt-fem-uploads").join(crate::server::new_key());
    std::fs::create_dir_all(&dir).map_err(text)?;
    let path = dir.join(format!("{}.step", crate::cad::clean_name(name)));
    std::fs::write(&path, bytes).map_err(text)?;
    Ok(path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warnung_zur_last() {
        let k = |force: f64, share: f64| Check {
            force_flow: [10.0, 0.0, 0.0],
            force: [force, 0.0, 0.0],
            gross_flow: 20.0,
            gross: 20.0,
            share,
            area: 100.0,
            center: [0.0; 3],
            pressure: [0.0; 2],
        };
        assert_eq!(complaint(&k(10.1, 1.0)), None);
        assert!(complaint(&k(10.3, 1.0)).unwrap().contains("Abweichung 3,0 %"));
        assert!(complaint(&k(10.0, 0.8)).unwrap().contains("80,0 % der Wand"));
        assert!(complaint(&Check { area: 0.0, ..k(0.0, 0.0) }).unwrap().contains("nirgends"));
    }
}
