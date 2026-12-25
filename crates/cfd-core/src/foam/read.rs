//! Ergebnisse von OpenFOAM einlesen (kleine Textdateien; das volle Feld öffnet ParaView).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{io_err, CfdError, Result};

/// Messwert je Iteration aus `postProcessing/<name>/<Zeit>/surfaceFieldValue.dat`. Eine fortgesetzte Rechnung legt
/// je Abschnitt einen eigenen Ordner an, benannt nach der Iteration, ab der er beginnt.
pub fn series(case: &Path, name: &str) -> Result<Vec<f64>> {
    let mut v: Vec<(f64, f64)> = Vec::new();
    for (start, p) in data_files(case, name, "surfaceFieldValue.dat")? {
        let text = std::fs::read_to_string(&p).map_err(io_err(&p))?;
        v.retain(|x| x.0 <= start);
        // die letzte Zeile kann gerade erst halb geschrieben sein
        let whole = text.rfind('\n').map_or("", |i| &text[..i]);
        v.extend(whole.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()).map(|l| {
            let mut w = l.split_whitespace().map(|x| x.parse().unwrap_or(f64::NAN));
            (w.next().unwrap_or(f64::NAN), w.next().unwrap_or(f64::NAN))
        }));
    }
    if v.is_empty() {
        return Err(CfdError::Foam(format!("{name}: keine Messwerte")));
    }
    Ok(v.into_iter().map(|x| x.1).collect())
}

/// Kraft auf das Bauteil je Iteration [N]: (gesamt, Anteil des Drucks)
pub fn forces(case: &Path) -> Result<Vec<([f64; 3], [f64; 3])>> {
    let mut v: Vec<(f64, [f64; 3], [f64; 3])> = Vec::new();
    for (start, p) in data_files(case, "kraft", "force.dat")? {
        let text = std::fs::read_to_string(&p).map_err(io_err(&p))?;
        v.retain(|x| x.0 <= start);
        let whole = text.rfind('\n').map_or("", |i| &text[..i]);
        for l in whole.lines().filter(|l| !l.starts_with('#')) {
            let w: Vec<f64> = l.split(|c: char| c.is_whitespace() || c == '(' || c == ')').filter(|x| !x.is_empty()).map(|x| x.parse().unwrap_or(f64::NAN)).collect();
            if w.len() >= 7 {
                v.push((w[0], [w[1], w[2], w[3]], [w[4], w[5], w[6]]));
            }
        }
    }
    if v.is_empty() {
        return Err(CfdError::Foam("keine Kräfte gemessen".into()));
    }
    Ok(v.into_iter().map(|x| (x.1, x.2)).collect())
}

fn data_file(case: &Path, name: &str, file: &str) -> Result<PathBuf> {
    data_files(case, name, file)?.pop().map(|t| t.1).ok_or_else(|| CfdError::Foam(format!("{name}: keine Auswertung")))
}

/// (Anfang, Datei), nach dem Anfang sortiert
fn data_files(case: &Path, name: &str, file: &str) -> Result<Vec<(f64, PathBuf)>> {
    let dir = case.join("postProcessing").join(name);
    let mut times: Vec<(f64, PathBuf)> = std::fs::read_dir(&dir)
        .map_err(io_err(&dir))?
        .flatten()
        .filter_map(|e| Some((e.file_name().to_string_lossy().parse().ok()?, e.path().join(file))))
        .filter(|(_, p)| p.is_file())
        .collect();
    times.sort_by(|a, b| a.0.total_cmp(&b.0));
    Ok(times)
}

/// Zeitordner mit einer Iteration größer als 0, aufsteigend
pub fn times(case: &Path) -> Vec<(usize, PathBuf)> {
    let mut v: Vec<(usize, PathBuf)> = std::fs::read_dir(case)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some((e.file_name().to_string_lossy().parse::<usize>().ok().filter(|n| *n > 0)?, e.path())))
        .collect();
    v.sort();
    v
}

/// Zeitordner vollständig geschrieben? OpenFOAM schließt jede Datei mit einer Kommentarzeile ab.
pub fn complete(time: &Path, turbulent: bool) -> bool {
    let need: &[&str] = if turbulent { &["U", "p", "phi", "k", "omega", "nut"] } else { &["U", "p", "phi"] };
    need.iter().all(|f| {
        use std::io::{Read, Seek, SeekFrom};
        let mut end = String::new();
        std::fs::File::open(time.join(f))
            .and_then(|mut h| {
                let n = h.metadata()?.len();
                h.seek(SeekFrom::Start(n.saturating_sub(120)))?;
                h.read_to_string(&mut end)
            })
            .is_ok()
            && end.trim_end().ends_with("*** //")
    })
}

/// y⁺ an der Wand: (kleinster, größter, mittlerer Wert)
pub fn y_plus(case: &Path) -> Option<[f64; 3]> {
    let text = std::fs::read_to_string(data_file(case, "yPlus", "yPlus.dat").ok()?).ok()?;
    text.lines().rev().find_map(|l| {
        let mut w = l.split_whitespace();
        (w.nth(1)? == "wall").then_some(())?;
        let v: Vec<f64> = w.filter_map(|x| x.parse().ok()).collect();
        <[f64; 3]>::try_from(v).ok()
    })
}

/// größte Geschwindigkeit [m/s]
pub fn u_max(case: &Path) -> Option<f64> {
    let text = std::fs::read_to_string(data_file(case, "grenzen", "fieldMinMax.dat").ok()?).ok()?;
    u_max_from(&text)
}

fn u_max_from(text: &str) -> Option<f64> {
    // „77  mag(U)  0.0  (x y z)  5.23  (x y z)“; Ortsangaben überspringen, der größte übrige Wert ist das Maximum
    let line = text.lines().rev().find_map(|l| l.split_once("mag(U)"))?.1;
    let mut depth = 0;
    let plain: String = line
        .chars()
        .filter(|c| {
            depth += (*c == '(') as i32 - (*c == ')') as i32;
            depth == 0 && *c != ')'
        })
        .collect();
    plain.split_whitespace().filter_map(|x| x.parse::<f64>().ok()).reduce(f64::max)
}

/// letzter Zeitordner (größte Iteration)
pub fn latest(case: &Path) -> Result<PathBuf> {
    times(case).pop().map(|x| x.1).ok_or_else(|| CfdError::Foam(format!("{}: kein Ergebnis vorhanden", case.display())))
}

/// Zellwerte eines Feldes (ASCII); Skalare als Vektor mit einer Komponente
pub fn field(file: &Path) -> Result<Vec<Vec<f64>>> {
    let text = std::fs::read_to_string(file).map_err(io_err(file))?;
    parse_field(&text).ok_or_else(|| CfdError::Foam(format!("{}: Feld nicht lesbar", file.display())))
}

fn parse_field(text: &str) -> Option<Vec<Vec<f64>>> {
    let body = text.split_once("internalField")?.1.trim_start().strip_prefix("nonuniform")?;
    let mut lines = body.lines().skip(1).map(str::trim).filter(|l| !l.is_empty());
    let n: usize = lines.next()?.parse().ok()?;
    (lines.next()? == "(").then_some(())?;
    let v: Option<Vec<Vec<f64>>> =
        lines.take(n).map(|l| l.trim_matches(['(', ')']).split_whitespace().map(|x| x.parse().ok()).collect()).collect();
    v.filter(|v| v.len() == n)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MeshCheck {
    pub cells: usize,
    /// [mm³]
    pub volume: f64,
    /// Netzvolumen durch CAD-Volumen
    pub volume_ratio: f64,
    pub max_non_ortho: f64,
    pub max_skewness: f64,
    /// Zahl der nicht bestandenen Prüfungen
    pub failed: usize,
}

pub fn mesh_check(log: &str) -> MeshCheck {
    let mut m = MeshCheck::default();
    let after = |l: &str, key: &str| -> Option<f64> {
        let rest = l.split_once(key)?.1.trim_start();
        let n: String = rest.chars().take_while(|c| c.is_ascii_digit() || "+-.eE".contains(*c)).collect();
        n.trim_end_matches('.').parse().ok()
    };
    for l in log.lines() {
        if let (true, Some(n)) = (l.trim_start().starts_with("cells:"), after(l, "cells:")) {
            m.cells = n as usize;
        } else if let Some(v) = after(l, "Total volume = ") {
            m.volume = v * 1e9;
        } else if let Some(v) = after(l, "Mesh non-orthogonality Max: ") {
            m.max_non_ortho = v;
        } else if let Some(v) = after(l, "Max skewness = ") {
            m.max_skewness = v;
        } else if let Some(v) = after(l, "Failed ") {
            m.failed = v as usize;
        }
    }
    m
}

/// Zahl der Flächen je Rand aus `constant/polyMesh/boundary`
pub fn patch_faces(case: &Path) -> Result<Vec<(String, usize)>> {
    let p = case.join("constant/polyMesh/boundary");
    let text = std::fs::read_to_string(&p).map_err(io_err(&p))?;
    let (mut out, mut prev, mut name) = (Vec::new(), "", "");
    for l in text.lines().map(str::trim) {
        if l == "{" {
            name = prev;
        } else if let Some(n) = l.strip_prefix("nFaces").and_then(|n| n.trim().trim_end_matches(';').parse().ok()) {
            out.push((name.to_string(), n));
        }
        prev = l;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groesste_geschwindigkeit() {
        let t = "# Time field min location(min) max location(max)\n77 mag(U) 0.0e+00 (4.9e-03 1.0e+02 3.8e-03) 5.23e+00 (2.9e-01 4.0e+01 4.0e-02)\n77 p 0 (0 0 0) 162 (0 0 0)";
        assert_eq!(u_max_from(t), Some(5.23));
    }

    #[test]
    fn felder() {
        let v = parse_field("internalField   nonuniform List<vector> \n2\n(\n(1 2 3)\n(4 5 -6e-1)\n)\n;\nboundaryField").unwrap();
        assert_eq!(v, [[1.0, 2.0, 3.0], [4.0, 5.0, -0.6]]);
        assert_eq!(parse_field("internalField nonuniform List<scalar>\n1\n(\n7\n)\n;").unwrap(), [[7.0]]);
        assert!(parse_field("internalField nonuniform List<scalar>\n3\n(\n7\n)\n;").is_none());
    }

    #[test]
    fn netzpruefung() {
        let m = mesh_check(
            "    cells:            8000\n    Min volume = 9.9e-07. Max volume = 1.0e-06.  Total volume = 0.008.  Cell volumes OK.\n\
             \x20   Mesh non-orthogonality Max: 24.509 average: 3.05\n    Max skewness = 0.2423 OK.\nFailed 1 mesh checks.",
        );
        assert_eq!((m.cells, m.failed), (8000, 1));
        assert!((m.volume - 8e6).abs() < 1.0 && (m.max_non_ortho - 24.509).abs() < 1e-9 && (m.max_skewness - 0.2423).abs() < 1e-9);
    }
}
