//! Oberfläche des durchströmten Raums als Dreiecke mit CAD-Flächennummern (mm).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;

use serde::Serialize;

use crate::{io_err, CfdError, Progress, Result};

type P = [f64; 3];

#[derive(Debug, Clone)]
pub struct Surface {
    pub points: Vec<P>,
    /// Dreiecke, Normale nach außen
    pub tris: Vec<[usize; 3]>,
    /// CAD-Fläche je Dreieck
    pub tag: Vec<i32>,
}

/// Übersicht einer CAD-Fläche (zum Auswählen auf der Kommandozeile)
#[derive(Debug, Clone, Serialize)]
pub struct FaceInfo {
    pub tag: i32,
    pub area: f64,
    pub center: P,
    /// Außennormale, falls eben
    pub normal: Option<P>,
}

fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: P, b: P) -> P {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn dot(a: P, b: P) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn norm(a: P) -> f64 {
    dot(a, a).sqrt()
}

impl Surface {
    /// STEP-Datei (mm) mit Gmsh in Dreiecke zerlegen. Die Flächennummern stimmen mit denen des FEM-Netzes überein
    /// (gleiche Reihenfolge der Schritte im Gmsh-Skript).
    pub fn from_step(step: &Path, size: Option<f64>, progress: &Progress) -> Result<Surface> {
        let gmsh = fem_core::gmsh::find_gmsh()
            .ok_or_else(|| CfdError::Geometry("Gmsh nicht gefunden – installieren (z. B. `uv tool install gmsh`) oder FEM_GMSH setzen".into()))?;
        let step = step.canonicalize().map_err(io_err(step))?;
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("projekt-cfd-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(io_err(&dir))?;
        let esc = |p: &Path| p.display().to_string().replace('\\', "/").replace('"', "\\\"");
        let (geo, stl) = (dir.join("flaeche.geo"), dir.join("flaeche.stl"));
        let size = match size {
            Some(h) => format!("Mesh.MeshSizeMax = {h};"),
            None => "bb() = BoundingBox Volume{v()};\n\
                     Mesh.MeshSizeMax = Sqrt((bb(3)-bb(0))^2 + (bb(4)-bb(1))^2 + (bb(5)-bb(2))^2) / 40;"
                .into(),
        };
        let script = format!(
            "SetFactory(\"OpenCASCADE\");\nGeometry.OCCTargetUnit = \"MM\";\nMerge \"{}\";\nCoherence;\nv() = Volume \"*\";\n\
             Printf(\"koerper %g\", #v());\n{size}\nMesh.MeshSizeMin = Mesh.MeshSizeMax / 40;\nMesh.MeshSizeFromCurvature = 48;\n\
             Mesh.StlOneSolidPerSurface = 1;\nMesh.SaveAll = 1;\nMesh.Binary = 0;\nMesh 2;\nSave \"{}\";\n",
            esc(&step),
            esc(&stl)
        );
        progress.report("Geometrie lesen", None);
        let run = std::fs::write(&geo, script)
            .and_then(|_| std::process::Command::new(&gmsh).arg(&geo).args(["-", "-nt", "1"]).output());
        let text = std::fs::read_to_string(&stl);
        let _ = std::fs::remove_dir_all(&dir);
        let out = run.map_err(|e| CfdError::Geometry(format!("Gmsh: {e}")))?;
        let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        // Gmsh beendet sich auch bei Fehlern erfolgreich → Fehlerzeilen selbst prüfen
        let errors: Vec<&str> = log.lines().filter(|l| l.trim_start().starts_with("Error")).collect();
        let bodies: Option<f64> = log.lines().find_map(|l| l.trim().strip_prefix("koerper ")).and_then(|n| n.trim().parse().ok());
        match bodies {
            Some(0.0) => return Err(CfdError::Geometry("die STEP-Datei enthält keinen geschlossenen Körper".into())),
            Some(n) if n > 1.0 => {
                return Err(CfdError::Geometry(format!("die STEP-Datei enthält {n} Körper – bitte nur den durchströmten Raum als einen Körper exportieren")))
            }
            _ => {}
        }
        match text {
            Ok(t) if errors.is_empty() => Surface::from_stl(&t),
            _ => Err(CfdError::Geometry(format!("Gmsh: {}", if errors.is_empty() { log } else { errors.join("\n") }))),
        }
    }

    /// STL-Text mit einem Block je CAD-Fläche („solid Gmsh Surface 12“)
    pub fn from_stl(text: &str) -> Result<Surface> {
        let err = |m: &str| CfdError::Geometry(format!("Oberfläche: {m}"));
        let mut raw: Vec<(i32, [P; 3])> = Vec::new();
        let mut tag = 0;
        let mut v: Vec<P> = Vec::with_capacity(3);
        for line in text.lines() {
            let line = line.trim();
            if let Some(name) = line.strip_prefix("solid") {
                tag = name.split_whitespace().last().and_then(|n| n.parse().ok()).ok_or_else(|| err("Flächennummer fehlt"))?;
            } else if let Some(c) = line.strip_prefix("vertex") {
                let c: Vec<f64> = c.split_whitespace().filter_map(|x| x.parse().ok()).collect();
                v.push(<P>::try_from(c).map_err(|_| err("Punkt nicht lesbar"))?);
                if v.len() == 3 {
                    raw.push((tag, [v[0], v[1], v[2]]));
                    v.clear();
                }
            }
        }
        if raw.is_empty() {
            return Err(err("keine Dreiecke"));
        }
        Ok(Surface::weld(&raw))
    }

    /// gleiche Punkte zusammenfassen und Normalen nach außen drehen
    fn weld(raw: &[(i32, [P; 3])]) -> Surface {
        let (lo, hi) = bounds(raw.iter().flat_map(|(_, t)| t.iter()));
        let tol = norm(sub(hi, lo)) * 1e-7;
        let mut index: HashMap<[i64; 3], usize> = HashMap::new();
        let mut s = Surface { points: vec![], tris: vec![], tag: vec![] };
        for (tag, t) in raw {
            let ids = t.map(|p| {
                let q = p.map(|x| (x / tol).round() as i64);
                // auch die Nachbarzellen des Rasters absuchen: gleiche Punkte können knapp auf verschiedenen Seiten liegen
                for dx in -1..=1 {
                    for dy in -1..=1 {
                        for dz in -1..=1 {
                            if let Some(&i) = index.get(&[q[0] + dx, q[1] + dy, q[2] + dz]) {
                                return i;
                            }
                        }
                    }
                }
                s.points.push(p);
                index.insert(q, s.points.len() - 1);
                s.points.len() - 1
            });
            if ids[0] != ids[1] && ids[1] != ids[2] && ids[2] != ids[0] {
                s.tris.push(ids);
                s.tag.push(*tag);
            }
        }
        s.orient();
        s
    }

    /// Umlaufsinn über gemeinsame Kanten vereinheitlichen (STL aus CAD-Flächen kann gemischt sein), dann nach außen
    fn orient(&mut self) {
        let mut edges: HashMap<(usize, usize), Vec<usize>> = HashMap::new();
        for (i, t) in self.tris.iter().enumerate() {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                edges.entry((a.min(b), a.max(b))).or_default().push(i);
            }
        }
        let has = |t: &[usize; 3], a: usize, b: usize| (0..3).any(|k| t[k] == a && t[(k + 1) % 3] == b);
        let mut done = vec![false; self.tris.len()];
        for start in 0..self.tris.len() {
            if done[start] {
                continue;
            }
            done[start] = true;
            let mut group = vec![start];
            let mut next = 0;
            while next < group.len() {
                let t = self.tris[group[next]];
                next += 1;
                for k in 0..3 {
                    let (a, b) = (t[k], t[(k + 1) % 3]);
                    for &n in &edges[&(a.min(b), a.max(b))] {
                        if !done[n] {
                            done[n] = true;
                            // Nachbar muss die gemeinsame Kante andersherum durchlaufen
                            if has(&self.tris[n], a, b) {
                                self.tris[n].swap(1, 2);
                            }
                            group.push(n);
                        }
                    }
                }
            }
        }
        if self.volume_signed() < 0.0 {
            self.tris.iter_mut().for_each(|t| t.swap(1, 2));
        }
    }

    /// Quader von (0,0,0) bis `size`; Flächen 1…6 = x−, x+, y−, y+, z−, z+ (Selbsttest)
    pub fn block(size: P) -> Surface {
        let c = |i: usize| [0, 1, 2].map(|k| if i >> k & 1 == 1 { size[k] } else { 0.0 });
        let quads = [[0, 2, 6, 4], [1, 3, 7, 5], [0, 1, 5, 4], [2, 3, 7, 6], [0, 1, 3, 2], [4, 5, 7, 6]];
        let mut raw = Vec::new();
        for (i, q) in quads.iter().enumerate() {
            let t = i as i32 + 1;
            raw.push((t, [c(q[0]), c(q[1]), c(q[2])]));
            raw.push((t, [c(q[0]), c(q[2]), c(q[3])]));
        }
        Surface::weld(&raw)
    }

    /// Vieleck (x, y; gegen den Uhrzeigersinn) um `depth` in z ausgezogen. Seite i bekommt die Nummer `sides[i]`,
    /// Boden und Deckel (z = 0 und `depth`) die Nummern `caps`.
    pub fn prism(poly: &[[f64; 2]], sides: &[i32], depth: f64, caps: [i32; 2]) -> Surface {
        let at = |i: usize, z: f64| [poly[i][0], poly[i][1], z];
        let n = poly.len();
        let mut raw = Vec::new();
        for i in 0..n {
            let j = (i + 1) % n;
            raw.push((sides[i], [at(i, 0.0), at(j, 0.0), at(j, depth)]));
            raw.push((sides[i], [at(i, 0.0), at(j, depth), at(i, depth)]));
        }
        for t in ears(poly) {
            raw.push((caps[0], t.map(|i| at(i, 0.0))));
            raw.push((caps[1], t.map(|i| at(i, depth))));
        }
        Surface::weld(&raw)
    }

    pub fn tags(&self) -> Vec<i32> {
        let mut t = self.tag.clone();
        t.sort_unstable();
        t.dedup();
        t
    }

    pub fn has(&self, tag: i32) -> bool {
        self.tag.contains(&tag)
    }

    pub fn bbox(&self) -> (P, P) {
        bounds(self.points.iter())
    }

    fn corners(&self, i: usize) -> [P; 3] {
        self.tris[i].map(|k| self.points[k])
    }

    /// Flächenvektor (Normale × Fläche)
    fn area_vec(&self, i: usize) -> P {
        let [a, b, c] = self.corners(i);
        cross(sub(b, a), sub(c, a)).map(|x| 0.5 * x)
    }

    fn volume_signed(&self) -> f64 {
        // Bezugspunkt nahe am Teil, sonst Auslöschung bei weit entfernten Teilen
        let o = self.points[0];
        (0..self.tris.len()).map(|i| dot(sub(self.corners(i)[0], o), self.area_vec(i)) / 3.0).sum()
    }

    /// eingeschlossenes Volumen [mm³]
    pub fn volume(&self) -> f64 {
        self.volume_signed().abs()
    }

    pub fn faces(&self) -> Vec<FaceInfo> {
        let mut m: BTreeMap<i32, (f64, P, P)> = BTreeMap::new();
        for i in 0..self.tris.len() {
            let (n, c) = (self.area_vec(i), self.corners(i));
            let a = norm(n);
            let e = m.entry(self.tag[i]).or_insert((0.0, [0.0; 3], [0.0; 3]));
            e.0 += a;
            for k in 0..3 {
                e.1[k] += a * (c[0][k] + c[1][k] + c[2][k]) / 3.0;
                e.2[k] += n[k];
            }
        }
        m.into_iter()
            .map(|(tag, (area, c, n))| FaceInfo {
                tag,
                area,
                center: c.map(|x| x / area),
                normal: (norm(n) > 0.9999 * area).then(|| n.map(|x| x / area)),
            })
            .collect()
    }

    /// CAD-Flächen, die ganz in der Ebene x/y/z = `value` liegen
    pub fn in_plane(&self, axis: usize, value: f64) -> Vec<i32> {
        let (lo, hi) = self.bbox();
        let tol = 1e-5 * norm(sub(hi, lo));
        let off: Vec<i32> = (0..self.tris.len())
            .filter(|&i| self.corners(i).iter().any(|p| (p[axis] - value).abs() > tol))
            .map(|i| self.tag[i])
            .collect();
        self.tags().into_iter().filter(|t| !off.contains(t)).collect()
    }

    /// Fläche [mm²] und hydraulischer Durchmesser 4·A/U [mm] einer Öffnung aus mehreren CAD-Flächen.
    /// Kanten zu Symmetrieflächen (`mirror`) zählen nicht zum Umfang: dort ist keine Wand, der Kanal geht weiter.
    pub fn opening(&self, tags: &[i32], mirror: &[i32]) -> (f64, f64) {
        let mut edges: HashMap<(usize, usize), usize> = HashMap::new();
        let mut area = 0.0;
        for i in (0..self.tris.len()).filter(|&i| tags.contains(&self.tag[i])) {
            area += norm(self.area_vec(i));
            let t = self.tris[i];
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                *edges.entry((a.min(b), a.max(b))).or_default() += 1;
            }
        }
        let mut on_mirror = HashSet::new();
        for t in (0..self.tris.len()).filter(|&i| mirror.contains(&self.tag[i])).map(|i| self.tris[i]) {
            on_mirror.extend((0..3).map(|k| (t[k].min(t[(k + 1) % 3]), t[k].max(t[(k + 1) % 3]))));
        }
        let (mut wet, mut all) = (0.0, 0.0);
        for (e, _) in edges.iter().filter(|(_, &n)| n == 1) {
            let l = norm(sub(self.points[e.0], self.points[e.1]));
            all += l;
            if !on_mirror.contains(e) {
                wet += l;
            }
        }
        (area, 4.0 * area / if wet > 0.0 { wet } else { all })
    }

    /// Dichtheit: jede Kante gehört zu genau zwei Dreiecken
    pub fn check_closed(&self) -> Result<()> {
        let mut edges: HashMap<(usize, usize), usize> = HashMap::new();
        for t in &self.tris {
            for k in 0..3 {
                let (a, b) = (t[k], t[(k + 1) % 3]);
                *edges.entry((a.min(b), a.max(b))).or_default() += 1;
            }
        }
        match edges.iter().find(|(_, &n)| n != 2) {
            None => Ok(()),
            Some((&(a, b), n)) => {
                let (p, q) = (self.points[a], self.points[b]);
                let at = [0, 1, 2].map(|k| 0.5 * (p[k] + q[k]));
                let what = if *n == 1 { "hat ein Loch" } else { "berührt sich selbst" };
                Err(CfdError::Geometry(format!("die Oberfläche {what} bei ({:.2}, {:.2}, {:.2}) mm", at[0], at[1], at[2])))
            }
        }
    }

    fn inside(&self, p: P) -> bool {
        // schräge Richtung, damit der Strahl keine Kanten achsparalleler Teile trifft
        let d = [0.5773, 0.2113, 0.7887];
        let mut hits = 0;
        for i in 0..self.tris.len() {
            let [a, b, c] = self.corners(i);
            let (e1, e2) = (sub(b, a), sub(c, a));
            let h = cross(d, e2);
            let det = dot(e1, h);
            if det == 0.0 {
                continue;
            }
            let s = sub(p, a);
            let u = dot(s, h) / det;
            let q = cross(s, e1);
            let v = dot(d, q) / det;
            if u >= 0.0 && v >= 0.0 && u + v <= 1.0 && dot(e2, q) / det > 0.0 {
                hits += 1;
            }
        }
        hits % 2 == 1
    }

    /// Punkt im durchströmten Raum mit möglichst viel Abstand zur Wand (für den Vernetzer)
    pub fn point_inside(&self) -> Result<P> {
        let (lo, hi) = self.bbox();
        for n in [9usize, 21, 45] {
            let mut best: Option<(f64, P)> = None;
            for i in 0..n * n * n {
                // krumme Lage im Raster: der Punkt darf auf keiner Zellfläche liegen
                let f = [(i % n, 0.4871), (i / n % n, 0.5137), (i / n / n, 0.4733)];
                let p = [0, 1, 2].map(|k| lo[k] + (hi[k] - lo[k]) * (f[k].0 as f64 + f[k].1) / n as f64);
                let dist = (0..self.tris.len()).map(|t| distance(p, self.corners(t))).fold(f64::INFINITY, f64::min);
                if best.is_none_or(|(d, _)| dist > d) && self.inside(p) {
                    best = Some((dist, p));
                }
            }
            if let Some((_, p)) = best {
                return Ok(p);
            }
        }
        Err(CfdError::Geometry("kein Punkt im Inneren gefunden – ist der Raum sehr dünn?".into()))
    }

    /// STL in Metern für die angegebenen CAD-Flächen
    pub fn stl_meters(&self, name: &str, tags: &[i32]) -> String {
        let mut s = format!("solid {name}\n");
        for i in (0..self.tris.len()).filter(|&i| tags.contains(&self.tag[i])) {
            let n = self.area_vec(i);
            let l = norm(n).max(f64::MIN_POSITIVE);
            let _ = writeln!(s, "facet normal {:.6e} {:.6e} {:.6e}\nouter loop", n[0] / l, n[1] / l, n[2] / l);
            for p in self.corners(i) {
                let _ = writeln!(s, "vertex {:.9e} {:.9e} {:.9e}", p[0] * 1e-3, p[1] * 1e-3, p[2] * 1e-3);
            }
            s.push_str("endloop\nendfacet\n");
        }
        let _ = writeln!(s, "endsolid {name}");
        s
    }
}

/// Vieleck in Dreiecke zerlegen (Ecken nacheinander abschneiden)
fn ears(poly: &[[f64; 2]]) -> Vec<[usize; 3]> {
    let turn = |a: usize, b: usize, c: usize| {
        let (a, b, c) = (poly[a], poly[b], poly[c]);
        (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
    };
    let mut rest: Vec<usize> = (0..poly.len()).collect();
    let mut out = Vec::new();
    while rest.len() > 3 {
        let n = rest.len();
        let ear = (0..n).find(|&k| {
            let (a, b, c) = (rest[(k + n - 1) % n], rest[k], rest[(k + 1) % n]);
            turn(a, b, c) > 0.0
                && !rest.iter().any(|&p| p != a && p != b && p != c && turn(a, b, p) >= 0.0 && turn(b, c, p) >= 0.0 && turn(c, a, p) >= 0.0)
        });
        let Some(k) = ear else { break };
        out.push([rest[(k + n - 1) % n], rest[k], rest[(k + 1) % n]]);
        rest.remove(k);
    }
    out.push([rest[0], rest[1], rest[2]]);
    out
}

/// Abstand eines Punkts von einem Dreieck
fn distance(p: P, [a, b, c]: [P; 3]) -> f64 {
    let n = cross(sub(b, a), sub(c, a));
    let inside = [(a, b), (b, c), (c, a)].iter().all(|&(u, v)| dot(cross(sub(v, u), sub(p, u)), n) >= 0.0);
    if inside && norm(n) > 0.0 {
        return dot(sub(p, a), n).abs() / norm(n);
    }
    let edge = |u: P, v: P| {
        let d = sub(v, u);
        let t = (dot(sub(p, u), d) / dot(d, d).max(f64::MIN_POSITIVE)).clamp(0.0, 1.0);
        norm(sub(p, [0, 1, 2].map(|k| u[k] + t * d[k])))
    };
    edge(a, b).min(edge(b, c)).min(edge(c, a))
}

fn bounds<'a>(pts: impl Iterator<Item = &'a P>) -> (P, P) {
    let mut b = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
    for p in pts {
        for k in 0..3 {
            b.0[k] = b.0[k].min(p[k]);
            b.1[k] = b.1[k].max(p[k]);
        }
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quader() {
        let s = Surface::block([40.0, 20.0, 10.0]);
        s.check_closed().unwrap();
        assert!((s.volume() - 8000.0).abs() < 1e-6);
        assert_eq!(s.in_plane(0, 40.0), [2]);
        // Außennormalen
        let n: Vec<P> = s.faces().iter().map(|f| f.normal.unwrap()).collect();
        assert_eq!((n[0][0], n[1][0], n[5][2]), (-1.0, 1.0, 1.0));
        // 20 × 10: d_h = 4·200/60
        let (a, d) = s.opening(&[1], &[]);
        assert!((a - 200.0).abs() < 1e-9 && (d - 800.0 / 60.0).abs() < 1e-9);
        let p = s.point_inside().unwrap();
        assert!(s.inside(p) && !s.inside([-1.0, 5.0, 5.0]) && !s.inside([41.0, 5.0, 5.0]));
    }

    #[test]
    fn winkel_ausgezogen() {
        let l = [[0.0, 0.0], [600.0, 0.0], [600.0, 100.0], [100.0, 100.0], [100.0, 300.0], [0.0, 300.0]];
        let s = Surface::prism(&l, &[1, 2, 3, 4, 5, 6], 100.0, [7, 8]);
        s.check_closed().unwrap();
        assert!((s.volume() - 8e6).abs() < 1.0);
        assert_eq!(s.in_plane(0, 600.0), [2]);
        // Punkt liegt mitten im Kanal, nicht an der Wand
        let p = s.point_inside().unwrap();
        assert!((0..s.tris.len()).all(|t| distance(p, s.corners(t)) > 30.0), "{p:?}");
    }

    #[test]
    fn loch_wird_gemeldet() {
        let mut s = Surface::block([40.0, 20.0, 10.0]);
        s.tris.pop();
        s.tag.pop();
        assert!(s.check_closed().unwrap_err().to_string().contains("Loch"));
    }
}
