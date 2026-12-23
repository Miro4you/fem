//! OpenFOAM suchen, Variante und Version prüfen.
//!
//! Reihenfolge: `FEM_OPENFOAM`, bereits geladene Umgebung, in FreeCAD/CfdOF eingetragener Ort, übliche Orte,
//! zuletzt ein vorhandenes Docker-Image.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::docker;
use crate::{CfdError, Result};

/// älteste unterstützte Version (openfoam.com zählt Jahr und Monat: 2206 = Juni 2022)
pub const MIN_VERSION: u32 = 2206;

/// Programme, die wir brauchen
const PROGRAMS: [&str; 6] = ["blockMesh", "surfaceFeatureExtract", "snappyHexMesh", "refineWallLayer", "checkMesh", "simpleFoam"];

#[derive(Debug, Clone)]
pub struct Foam {
    /// Installationsordner, bei Docker der im Image
    pub dir: PathBuf,
    /// Docker-Image, sonst leer: direkt auf dem Rechner installiert
    pub image: Option<String>,
    /// z. B. 2412
    pub version: u32,
    pub(super) env: HashMap<String, String>,
}

impl Foam {
    pub fn find() -> Result<Foam> {
        if let Some(p) = std::env::var_os("FEM_OPENFOAM") {
            if let Some(image) = p.to_str().and_then(|p| p.strip_prefix("docker:")) {
                return Foam::in_docker(image);
            }
            return Foam::at(Path::new(&p));
        }
        let mut reasons = Vec::new();
        let mut found: Vec<Foam> = Vec::new();
        for d in candidates() {
            match Foam::at(&d) {
                Ok(f) => found.push(f),
                Err(e) => reasons.push(format!("  {e}")),
            }
        }
        // die neueste
        if let Some(f) = found.into_iter().max_by_key(|f| f.version) {
            return Ok(f);
        }
        match docker::images() {
            Ok(list) if list.is_empty() => reasons.push("  Docker: kein Image opencfd/openfoam-… vorhanden".into()),
            Ok(list) => {
                for i in list {
                    match Foam::in_docker(&i) {
                        Ok(f) => return Ok(f),
                        Err(e) => reasons.push(format!("  {e}")),
                    }
                }
            }
            Err(m) => reasons.push(format!("  {m}")),
        }
        Err({
            let mut m = format!(
                "nicht gefunden. Nötig ist die Variante von openfoam.com ab v{MIN_VERSION}, entweder installiert \
                 (Ort angeben: FEM_OPENFOAM=/pfad/zu/OpenFOAM-v2506) oder als Docker-Image (docker pull opencfd/openfoam-default:2506)"
            );
            if !reasons.is_empty() {
                m += "\nGeprüft und verworfen:\n";
                m += &reasons.join("\n");
            }
            CfdError::Foam(m)
        })
    }

    /// OpenFOAM in einem vorhandenen Docker-Image
    pub fn in_docker(image: &str) -> Result<Foam> {
        let fail = |m: &str| CfdError::Foam(format!("Docker-Image {image}: {m}"));
        if image.is_empty() || image.starts_with('-') {
            return Err(fail("ungültiger Name"));
        }
        let env = docker::environment(image, &PROGRAMS).map_err(|m| fail(&m))?;
        let version = parse_version(env.get("WM_PROJECT_VERSION").map_or("", |v| v)).map_err(|m| fail(&m))?;
        let dir = env.get("WM_PROJECT_DIR").map(PathBuf::from).unwrap_or_default();
        let mut env = env;
        mpi_settings(&mut env);
        Ok(Foam { dir, image: Some(image.to_string()), version, env })
    }

    /// für Anzeigen
    pub fn place(&self) -> String {
        match &self.image {
            Some(i) => format!("Docker-Image {i}"),
            None => self.dir.display().to_string(),
        }
    }

    /// Installation in `path` (Ordner oder dessen etc/bashrc)
    pub fn at(path: &Path) -> Result<Foam> {
        let dir = match path.file_name() {
            Some(n) if n == "bashrc" => path.parent().and_then(Path::parent).unwrap_or(path),
            _ => path,
        };
        let fail = |m: &str| CfdError::Foam(format!("{}: {m}", dir.display()));
        // conda-Umgebungen bringen ein eigenes Startskript mit, deren etc/bashrc passt dort nicht
        let conda = dir.join("etc/conda/activate.d/openfoam_activate.sh");
        let script = if conda.is_file() { conda } else { dir.join("etc/bashrc") };
        if !script.is_file() {
            return Err(fail("keine OpenFOAM-Installation (etc/bashrc fehlt)"));
        }
        // Umgebung einmal auslesen; danach starten wir die Programme direkt, ohne Shell.
        // Der Pfad darf kein Aufrufparameter sein: etc/bashrc lädt Dateien aus „$@“ nach und riefe sich endlos selbst auf.
        let mut cmd = Command::new("bash");
        cmd.args(["--noprofile", "--norc", "-c", "source \"$PROJEKT_FEM_SCRIPT\" >/dev/null 2>&1; env -0"]).env("PROJEKT_FEM_SCRIPT", &script);
        cmd.env("CONDA_PREFIX", dir);
        for k in ["WM_PROJECT_DIR", "WM_PROJECT_VERSION", "FOAM_API", "FOAM_ETC", "FOAM_INST_DIR"] {
            cmd.env_remove(k);
        }
        let out = cmd.output().map_err(|e| fail(&format!("bash: {e}")))?;
        let mut env: HashMap<String, String> = String::from_utf8_lossy(&out.stdout)
            .split('\0')
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let bin = dir.join("bin");
        if script.ends_with("openfoam_activate.sh") {
            let path = env.get("PATH").cloned().unwrap_or_default();
            env.insert("PATH".into(), format!("{}:{path}", bin.display()));
        }
        mpi_settings(&mut env);

        let v = env.get("WM_PROJECT_VERSION").cloned().unwrap_or_default();
        let version = parse_version(&v).map_err(|m| fail(&m))?;
        // nachgerechnet am Kanal mit exakter Lösung; Prüfen trotzdem möglich mit FEM_OPENFOAM_UNGEPRUEFT=1
        if script.ends_with("openfoam_activate.sh") && version == 2412 && std::env::var_os("FEM_OPENFOAM_UNGEPRUEFT").is_none() {
            return Err(fail("das conda-Paket von v2412 rechnet die Reibung 24 % zu hoch. Bitte ein anderes Paket verwenden"));
        }
        let foam = Foam { dir: dir.to_path_buf(), image: None, version, env };
        for p in PROGRAMS {
            if foam.program(p).is_none() {
                return Err(fail(&format!("Programm {p} fehlt – Installation unvollständig")));
            }
        }
        Ok(foam)
    }

    /// Pfad eines Programms in der OpenFOAM-Umgebung
    fn program(&self, name: &str) -> Option<PathBuf> {
        std::env::split_paths(self.env.get("PATH")?).map(|d| d.join(name)).find(|p| p.is_file())
    }

    /// Befehl im Fallordner; bei Docker mit dem Namen des Containers. `args[0]` ist das Programm.
    pub(super) fn command(&self, case: &Path, args: &[String]) -> Result<(Command, Option<String>)> {
        if let Some(image) = &self.image {
            let (c, name) = docker::command(image, &self.env, case, args);
            return Ok((c, Some(name)));
        }
        let p = self.program(&args[0]).ok_or_else(|| CfdError::Foam(format!("Programm {} fehlt in {}", args[0], self.dir.display())))?;
        let mut c = Command::new(p);
        c.args(&args[1..]).env_clear().envs(&self.env).current_dir(case);
        Ok((c, None))
    }
}

/// Einstellungen für OpenMPI. In Containern läuft oft alles als root, das verweigert es ohne Zustimmung
fn mpi_settings(env: &mut HashMap<String, String>) {
    env.insert("OMPI_ALLOW_RUN_AS_ROOT".into(), "1".into());
    env.insert("OMPI_ALLOW_RUN_AS_ROOT_CONFIRM".into(), "1".into());
    // Prozesse nicht fest an Kerne heften: zwei gleichzeitige Rechnungen lägen sonst beide auf Kern 0, 1, …
    // (OpenMPI 4 und 5)
    env.insert("OMPI_MCA_hwloc_base_binding_policy".into(), "none".into());
    env.insert("PRTE_MCA_hwloc_default_binding_policy".into(), "none".into());
}

/// „v2412“ → 2412. Die Variante von openfoam.org zählt einfach durch (11, 12, 13) und hat andere Dateien und Befehle.
fn parse_version(v: &str) -> std::result::Result<u32, String> {
    let t = v.trim().trim_start_matches('v');
    // „2412“ oder „1912.200626“ (Debian)
    let head: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
    match head.parse::<u32>() {
        Ok(n) if n >= MIN_VERSION => Ok(n),
        Ok(n) if n >= 1000 => Err(format!("Version v{n} ist zu alt (nötig ab v{MIN_VERSION})")),
        Ok(n) => Err(format!("OpenFOAM {n} stammt von openfoam.org und wird nicht unterstützt (nötig: openfoam.com ab v{MIN_VERSION})")),
        Err(_) if v.is_empty() => Err("Version nicht erkennbar".into()),
        Err(_) => Err(format!("Version „{v}“ wird nicht unterstützt (nötig: openfoam.com ab v{MIN_VERSION})")),
    }
}

fn candidates() -> Vec<PathBuf> {
    let mut c: Vec<PathBuf> = Vec::new();
    if let Some(d) = std::env::var_os("WM_PROJECT_DIR") {
        c.push(d.into());
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if let Some(h) = &home {
        c.extend(cfdof_paths(h));
    }
    let mut roots = vec![
        PathBuf::from("/usr/lib/openfoam"),
        PathBuf::from("/opt"),
        PathBuf::from("/opt/OpenFOAM"),
        PathBuf::from("/opt/openfoam"),
        PathBuf::from("/usr/share"),
    ];
    if let Some(h) = &home {
        roots.push(h.join("OpenFOAM"));
    }
    for r in roots {
        let Ok(list) = std::fs::read_dir(&r) else { continue };
        for e in list.flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            if name.starts_with("openfoam") && e.path().join("etc/bashrc").is_file() {
                c.push(e.path());
            }
        }
    }
    let mut seen = Vec::new();
    c.retain(|p| {
        let k = p.canonicalize().unwrap_or_else(|_| p.clone());
        !seen.contains(&k) && {
            seen.push(k);
            true
        }
    });
    c
}

/// In CfdOF eingetragener OpenFOAM-Ordner aus den FreeCAD-Einstellungen
fn cfdof_paths(home: &Path) -> Vec<PathBuf> {
    let mut cfg = Vec::new();
    for base in [".config/FreeCAD", ".local/share/FreeCAD", "Library/Preferences/FreeCAD", "Library/Application Support/FreeCAD"] {
        let base = home.join(base);
        cfg.push(base.join("user.cfg"));
        if let Ok(l) = std::fs::read_dir(&base) {
            // neuere FreeCAD-Versionen legen je Version einen Unterordner an
            cfg.extend(l.flatten().map(|e| e.path().join("user.cfg")));
        }
    }
    cfg.iter().filter_map(|p| std::fs::read_to_string(p).ok()).flat_map(|t| cfdof_entry(&t)).collect()
}

fn cfdof_entry(cfg: &str) -> Vec<PathBuf> {
    let Some(start) = cfg.find("Name=\"CfdOF\"") else { return vec![] };
    cfg[start..]
        .lines()
        .filter(|l| l.contains("Name=\"InstallationPath\""))
        .filter_map(|l| l.split_once('>')?.1.split_once('<').map(|x| x.0.trim().to_string()))
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Das echte Startskript lädt alles nach, was als Aufrufparameter übergeben wird
    #[test]
    fn startskript_ohne_aufrufparameter() {
        let d = std::env::temp_dir().join(format!("cfd-test-find-{}", std::process::id()));
        std::fs::create_dir_all(d.join("etc")).unwrap();
        std::fs::create_dir_all(d.join("bin")).unwrap();
        for p in PROGRAMS {
            std::fs::write(d.join("bin").join(p), "").unwrap();
        }
        let rc = d.join("etc/bashrc");
        std::fs::write(&rc, format!("[ $# -eq 0 ] || exit 1\nexport WM_PROJECT_VERSION=v2512 PATH={}/bin:$PATH\n", d.display())).unwrap();
        let f = Foam::at(&rc).unwrap();
        assert_eq!((f.version, f.dir.as_path()), (2512, d.as_path()));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn varianten() {
        assert_eq!(parse_version("v2412"), Ok(2412));
        assert!(parse_version("1912.200626").unwrap_err().contains("zu alt"));
        assert!(parse_version("12").unwrap_err().contains("openfoam.org"));
        assert!(parse_version("dev").is_err());
    }

    #[test]
    fn ort_aus_freecad() {
        let cfg = "<FCParamGroup Name=\"Mod\">\n<FCParamGroup Name=\"CfdOF\">\n<FCText Name=\"DefaultOutputPath\"></FCText>\n\
                   <FCText Name=\"InstallationPath\">/opt/OpenFOAM/OpenFOAM-v2406</FCText>\n</FCParamGroup>";
        assert_eq!(cfdof_entry(cfg), [PathBuf::from("/opt/OpenFOAM/OpenFOAM-v2406")]);
        assert!(cfdof_entry("<x/>").is_empty());
    }
}
