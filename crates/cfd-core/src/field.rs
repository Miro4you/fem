//! Fertiges Strömungsfeld ansehen: Schnitte, Wand, Stromlinien, Rückströmgebiet, Werte entlang einer Linie.
//!
//! Gelesen werden Netz und Felder direkt aus dem Fallordner. So kostet ein neuer Schnitt keinen Start von OpenFOAM.
//! Jede Zelle ist ein beliebiges Vieleck-Polyeder. Zum Rechnen zerfällt sie in Tetraeder aus Zellmitte, Flächenmitte und
//! einer Kante; darin sind alle Werte linear, über Zellgrenzen hinweg stetig.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::OnceLock;

use serde::Serialize;

use fem_core::flow::FlowSurface;

use crate::fluid::Fluid;
use crate::{io_err, CfdError, Result};

type P = [f64; 3];

fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: P, b: P) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: P, b: P) -> P {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm(a: P) -> f64 {
    dot(a, a).sqrt()
}
fn along(a: P, d: P, t: f64) -> P {
    [a[0] + t * d[0], a[1] + t * d[1], a[2] + t * d[2]]
}

fn tet_volume(t: [P; 4]) -> f64 {
    dot(sub(t[1], t[0]), cross(sub(t[2], t[0]), sub(t[3], t[0]))).abs() / 6.0
}

/// Werte an einem Ort: Geschwindigkeit [m/s], Druck und Gesamtdruck [Pa], Turbulenzenergie [m²/s²]
const N: usize = 6;
type V = [f64; N];
const PRESSURE: usize = 3;
const TOTAL: usize = 4;
const TURB: usize = 5;

fn mix(parts: &[(f64, V)]) -> V {
    let mut v = [0.0; N];
    for (w, x) in parts {
        for k in 0..N {
            v[k] += w * x[k];
        }
    }
    v
}

fn speed(v: &V) -> f64 {
    norm([v[0], v[1], v[2]])
}

/// Zeilen eines Bereichs in einer flachen Liste
struct Lists {
    start: Vec<u32>,
    items: Vec<u32>,
}

impl Lists {
    fn get(&self, i: usize) -> &[u32] {
        &self.items[self.start[i] as usize..self.start[i + 1] as usize]
    }

    fn collect(n: usize, pairs: impl Iterator<Item = (usize, u32)> + Clone) -> Lists {
        let mut start = vec![0u32; n + 1];
        for (i, _) in pairs.clone() {
            start[i + 1] += 1;
        }
        for i in 0..n {
            start[i + 1] += start[i];
        }
        let mut at = start.clone();
        let mut items = vec![0; start[n] as usize];
        for (i, x) in pairs {
            items[at[i] as usize] = x;
            at[i] += 1;
        }
        Lists { start, items }
    }
}

struct Patch {
    name: String,
    start: usize,
    n: usize,
}

pub struct Field {
    /// [mm]
    points: Vec<P>,
    faces: Lists,
    face_center: Vec<P>,
    owner: Vec<u32>,
    neighbour: Vec<u32>,
    cells: Lists,
    center: Vec<P>,
    /// [mm³]
    volume: Vec<f64>,
    patches: Vec<Patch>,
    /// Zell- und Punktwerte
    cell: Vec<V>,
    point: Vec<V>,
    turbulent: bool,
    iteration: usize,
    /// größte Einlassgeschwindigkeit
    u_in: f64,
    bins: Bins,
    forward: OnceLock<Forward>,
}

/// Anteil der Geschwindigkeit in Durchströmungsrichtung, je Zelle und Punkt [m/s]
struct Forward {
    cell: Vec<f64>,
    point: Vec<f64>,
}

struct Bins {
    lo: P,
    size: P,
    n: [usize; 3],
    cells: Lists,
}

// --- Dateien ---------------------------------------------------------------------------------------

fn read(p: &Path) -> Result<String> {
    std::fs::read_to_string(p).map_err(io_err(p))
}

/// alle Zahlen eines Textes, Klammern sind nur Trenner
fn numbers(t: &str) -> impl Iterator<Item = f64> + '_ {
    t.split(|c: char| c.is_ascii_whitespace() || c == '(' || c == ')').filter(|w| !w.is_empty()).map_while(|w| w.parse().ok())
}

/// Liste „n ( … )“ hinter dem Dateikopf → (n, Text ab der Klammer)
fn list(t: &str) -> Option<(usize, &str)> {
    let body = match t.find("FoamFile") {
        Some(i) => &t[i + t[i..].find('}')? + 1..],
        None => t,
    };
    let open = body.find('(')?;
    let n = body[..open].lines().rev().find_map(|l| l.trim().parse().ok())?;
    Some((n, &body[open + 1..]))
}

fn labels(p: &Path) -> Result<Vec<u32>> {
    let t = read(p)?;
    let (n, body) = list(&t).ok_or_else(|| broken(p))?;
    let v: Vec<u32> = numbers(body).take(n).map(|x| x as u32).collect();
    if v.len() == n { Ok(v) } else { Err(broken(p)) }
}

fn broken(p: &Path) -> CfdError {
    CfdError::Foam(format!("{}: nicht lesbar", p.display()))
}

/// Werte eines Eintrags „uniform …;“ oder „nonuniform List<…> n (…)“, `m` Zahlen je Element
fn values(t: &str, m: usize, n: usize) -> Option<Vec<f64>> {
    let t = t.trim_start();
    if let Some(r) = t.strip_prefix("uniform") {
        let one: Vec<f64> = numbers(r.split(';').next()?).take(m).collect();
        return (one.len() == m).then(|| one.repeat(n));
    }
    let r = t.strip_prefix("nonuniform")?;
    let v: Vec<f64> = numbers(&r[r.find('(')? + 1..]).take(n * m).collect();
    (v.len() == n * m).then_some(v)
}

/// Zellwerte und Randwerte (je Rand, falls angegeben)
fn field(p: &Path, m: usize, cells: usize, patches: &[Patch]) -> Result<(Vec<f64>, Vec<Option<Vec<f64>>>)> {
    let t = read(p)?;
    let (inner, border) = t.split_once("boundaryField").ok_or_else(|| broken(p))?;
    let inner = inner.split_once("internalField").and_then(|x| values(x.1, m, cells)).ok_or_else(|| broken(p))?;
    let border = patches
        .iter()
        .map(|q| {
            let at = border.find(&format!("\n    {}\n", q.name))?;
            let block = &border[at..];
            let block = &block[..block.find("\n    }").unwrap_or(block.len())];
            block.split("\n        value ").nth(1).and_then(|v| values(v, m, q.n))
        })
        .collect();
    Ok((inner, border))
}

fn patches(p: &Path) -> Result<Vec<Patch>> {
    let t = read(p)?;
    let (_, body) = list(&t).ok_or_else(|| broken(p))?;
    let mut v = Vec::new();
    for block in body.split('}') {
        let Some((name, inner)) = block.split_once('{') else { continue };
        let get = |k: &str| inner.lines().find_map(|l| l.trim().strip_prefix(k)?.trim().trim_end_matches(';').parse::<usize>().ok());
        v.push(Patch { name: name.trim().to_string(), start: get("startFace").ok_or_else(|| broken(p))?, n: get("nFaces").ok_or_else(|| broken(p))? });
    }
    Ok(v)
}

impl Field {
    /// Endstand eines Fallordners; `density` [kg/m³]
    pub fn load(case: &Path, density: f64) -> Result<Field> {
        let time = crate::foam::read::latest(case)?;
        let iteration = time.file_name().and_then(|n| n.to_string_lossy().parse().ok()).unwrap_or(0);
        let mesh = case.join("constant/polyMesh");
        let at = |n: &str| mesh.join(n);

        let t = read(&at("points"))?;
        let (n, body) = list(&t).ok_or_else(|| broken(&at("points")))?;
        let c: Vec<f64> = numbers(body).take(3 * n).map(|x| x * 1000.0).collect();
        let points: Vec<P> = c.chunks_exact(3).map(|p| [p[0], p[1], p[2]]).collect();

        let t = read(&at("faces"))?;
        let (nf, body) = list(&t).ok_or_else(|| broken(&at("faces")))?;
        let mut faces = Lists { start: vec![0], items: Vec::with_capacity(4 * nf) };
        let mut nums = numbers(body);
        for _ in 0..nf {
            let k = nums.next().ok_or_else(|| broken(&at("faces")))? as usize;
            faces.items.extend(nums.by_ref().take(k).map(|x| x as u32));
            faces.start.push(faces.items.len() as u32);
        }
        let (owner, neighbour) = (labels(&at("owner"))?, labels(&at("neighbour"))?);
        let patches = patches(&at("boundary"))?;
        // die letzte Zelle muss keine Fläche besitzen, sie kann auch nur Nachbar sein
        let ncell = owner.iter().chain(&neighbour).max().map_or(0, |m| *m as usize + 1);
        if owner.len() != nf || neighbour.len() > nf || ncell == 0 || faces.items.iter().any(|p| *p as usize >= points.len()) || patches.iter().any(|p| p.start + p.n > nf) {
            return Err(CfdError::Foam(format!("{}: Netz passt nicht zusammen", mesh.display())));
        }

        // Felder. Ohne Turbulenzmodell gibt es kein k
        let turbulent = time.join("k").is_file();
        let (u, ub) = field(&time.join("U"), 3, ncell, &patches)?;
        let (p, pb) = field(&time.join("p"), 1, ncell, &patches)?;
        let (k, kb) = if turbulent { field(&time.join("k"), 1, ncell, &patches)? } else { (vec![0.0; ncell], patches.iter().map(|_| None).collect()) };
        let value = |u: &[f64], p: f64, k: f64| -> V {
            let pa = p * density;
            [u[0], u[1], u[2], pa, pa + density / 2.0 * (u[0] * u[0] + u[1] * u[1] + u[2] * u[2]), k]
        };
        let cell: Vec<V> = (0..ncell).map(|c| value(&u[3 * c..3 * c + 3], p[c], k[c])).collect();

        // Zellen: Flächen, Schwerpunkt (dort gilt der Zellwert)
        let all = owner.iter().enumerate().chain(neighbour.iter().enumerate()).map(|(f, c)| (*c as usize, f as u32));
        let cells = Lists::collect(ncell, all);
        let face_center: Vec<P> = (0..nf).map(|f| mean(faces.get(f).iter().map(|q| points[*q as usize]))).collect();
        let mut center: Vec<P> = (0..ncell).map(|c| mean(cells.get(c).iter().map(|f| face_center[*f as usize]))).collect();
        for c in 0..ncell {
            let (mut sum, mut vol) = ([0.0; 3], 0.0);
            for f in cells.get(c) {
                let (q, m) = (faces.get(*f as usize), face_center[*f as usize]);
                for i in 0..q.len() {
                    let (a, b) = (points[q[i] as usize], points[q[(i + 1) % q.len()] as usize]);
                    let v = tet_volume([center[c], m, a, b]);
                    sum = along(sum, mean([center[c], m, a, b].into_iter()), v);
                    vol += v;
                }
            }
            if vol > 0.0 {
                center[c] = sum.map(|x| x / vol);
            }
        }

        // Innere Punkte: Mittel der Zellen ringsum, nahe zählen mehr (wie OpenFOAM). Randpunkte: ebenso aus den
        // Randwerten, an der Wand steht die Strömung
        let mut sum = vec![([0.0; N], 0.0f64); points.len()];
        let mut edge = vec![([0.0; N], 0.0f64); points.len()];
        let mut wall = vec![false; points.len()];
        let add = |s: &mut (V, f64), v: &V, w: f64| {
            for i in 0..N {
                s.0[i] += w * v[i];
            }
            s.1 += w;
        };
        let near = |a: P, b: P| 1.0 / norm(sub(a, b)).max(1e-12);
        let mut around: Vec<u32> = Vec::new();
        for c in 0..ncell {
            around.clear();
            around.extend(cells.get(c).iter().flat_map(|f| faces.get(*f as usize)));
            around.sort_unstable();
            around.dedup();
            for q in &around {
                add(&mut sum[*q as usize], &cell[c], near(points[*q as usize], center[c]));
            }
        }
        let mut u_in = 0.0f64;
        for (i, q) in patches.iter().enumerate() {
            let solid = q.name == "wall";
            for j in 0..q.n {
                let f = q.start + j;
                let c = cell[owner[f] as usize];
                let u = match &ub[i] {
                    _ if solid => [0.0; 3],
                    Some(v) => [v[3 * j], v[3 * j + 1], v[3 * j + 2]],
                    None => [c[0], c[1], c[2]],
                };
                let one = |b: &Option<Vec<f64>>, inner: f64| b.as_ref().map_or(inner, |v| v[j]);
                let v = value(&u, one(&pb[i], c[PRESSURE] / density), if solid { 0.0 } else { one(&kb[i], c[TURB]) });
                if q.name.starts_with("inlet") {
                    u_in = u_in.max(speed(&v));
                }
                for q in faces.get(f) {
                    let q = *q as usize;
                    if solid && !wall[q] {
                        wall[q] = true;
                        edge[q] = ([0.0; N], 0.0);
                    }
                    if solid || !wall[q] {
                        add(&mut edge[q], &v, near(points[q], face_center[f]));
                    }
                }
            }
        }
        let point: Vec<V> = sum
            .iter()
            .zip(&edge)
            .map(|(s, e)| {
                let (v, n) = if e.1 > 0.0 { e } else { s };
                v.map(|x| x / n.max(1e-300))
            })
            .collect();


        let mut me = Field {
            bins: Bins { lo: [0.0; 3], size: [1.0; 3], n: [1; 3], cells: Lists { start: vec![0, 0], items: vec![] } },
            volume: vec![0.0; ncell],
            forward: OnceLock::new(),
            points, faces, face_center, owner, neighbour, cells, center, patches, cell, point, turbulent, iteration, u_in,
        };
        me.volume = (0..ncell).map(|c| me.tets(c).map(|(_, t)| tet_volume(t)).sum()).collect();
        me.bins = me.bins();
        Ok(me)
    }

    pub fn cells(&self) -> usize {
        self.cell.len()
    }

    fn bbox(&self) -> [P; 2] {
        self.points.iter().fold([[f64::INFINITY; 3], [f64::NEG_INFINITY; 3]], |[lo, hi], p| [std::array::from_fn(|k| lo[k].min(p[k])), std::array::from_fn(|k| hi[k].max(p[k]))])
    }

    fn faces_of<'a>(&'a self, pick: impl Fn(&str) -> bool + 'a) -> impl Iterator<Item = usize> + 'a {
        self.patches.iter().filter(move |q| pick(&q.name)).flat_map(|q| q.start..q.start + q.n)
    }

    /// Bauteil im Windkanal: (Hülle des Teils, Achse des Windes, Richtung ±1)
    fn body(&self) -> Option<([P; 2], usize, f64)> {
        self.patches.iter().find(|q| q.name == "tunnel")?;
        let mut b = [[f64::INFINITY; 3], [f64::NEG_INFINITY; 3]];
        for p in self.faces_of(|n| n == "wall").flat_map(|f| self.faces.get(f)).map(|q| self.points[*q as usize]) {
            b = [std::array::from_fn(|k| b[0][k].min(p[k])), std::array::from_fn(|k| b[1][k].max(p[k]))];
        }
        let v = self.faces_of(|n| n.starts_with("inlet")).fold([0.0; 3], |s, f| {
            let c = self.cell[self.owner[f] as usize];
            along(s, [c[0], c[1], c[2]], 1.0)
        });
        let k = (0..3).max_by(|a, b| v[*a].abs().total_cmp(&v[*b].abs()))?;
        Some((b, k, v[k].signum()))
    }

    /// Schnitt durch das Teil längs zum Wind: mit Boden von der Seite, sonst flach durch das Teil
    fn tunnel(&self) -> Option<TunnelView> {
        let (b, k, _) = self.body()?;
        let up = self.faces_of(|n| n == "ground").next().map(|f| {
            let q = self.faces.get(f);
            let at = |i: usize| self.points[q[i] as usize];
            let n = cross(sub(at(1), at(0)), sub(at(2), at(0)));
            (0..3).fold(0, |m, i| if n[i].abs() > n[m].abs() { i } else { m })
        });
        let axis = match up {
            Some(u) if u != k => 3 - u - k,
            _ => (0..3).filter(|i| *i != k).min_by(|i, j| (b[1][*i] - b[0][*i]).total_cmp(&(b[1][*j] - b[0][*j])))?,
        };
        Some(TunnelView { axis, center: std::array::from_fn(|i| 0.5 * (b[0][i] + b[1][i])) })
    }

    /// Ausschnitt, der von Interesse ist: im Windkanal das Teil mit seinem Nachlauf, sonst alles
    fn focus(&self) -> [P; 2] {
        let all = self.bbox();
        let Some((b, k, s)) = self.body() else { return all };
        let d = (0..3).filter(|i| *i != k).map(|i| b[1][i] - b[0][i]).fold((b[1][k] - b[0][k]) / 3.0, f64::max);
        let room = |i: usize, high: bool| d * if i != k { 0.6 } else if high == (s > 0.0) { 2.5 } else { 0.8 };
        [std::array::from_fn(|i| (b[0][i] - room(i, false)).max(all[0][i])), std::array::from_fn(|i| (b[1][i] + room(i, true)).min(all[1][i]))]
    }

    fn edges_of(&self, f: usize) -> impl Iterator<Item = (u32, u32)> + '_ {
        let q = self.faces.get(f);
        (0..q.len()).map(move |i| (q[i], q[(i + 1) % q.len()]))
    }

    /// Tetraeder einer Zelle: (Fläche, Punkt a, Punkt b), Ecken [Zellmitte, Flächenmitte, a, b]
    fn tets(&self, c: usize) -> impl Iterator<Item = ((usize, u32, u32), [P; 4])> + '_ {
        self.cells.get(c).iter().flat_map(move |f| {
            let f = *f as usize;
            self.edges_of(f).map(move |(a, b)| ((f, a, b), [self.center[c], self.face_center[f], self.points[a as usize], self.points[b as usize]]))
        })
    }

    // --- Ort finden --------------------------------------------------------------------------------

    fn bins(&self) -> Bins {
        let [lo, hi] = self.bbox();
        let d = sub(hi, lo).map(|x| x.max(1e-9));
        // im Mittel etwa eine Zelle je Kasten
        let h = (d[0] * d[1] * d[2] / self.cells() as f64).cbrt();
        let n = d.map(|x| ((x / h).ceil() as usize).clamp(1, 400));
        let mut b = Bins { lo, size: std::array::from_fn(|k| d[k] / n[k] as f64), n, cells: Lists { start: vec![], items: vec![] } };
        let mut pairs = Vec::new();
        for c in 0..self.cells() {
            let (mut a, mut z) = ([usize::MAX; 3], [0; 3]);
            for q in self.cells.get(c).iter().flat_map(|f| self.faces.get(*f as usize)) {
                let i = b.at(self.points[*q as usize]);
                a = std::array::from_fn(|k| a[k].min(i[k]));
                z = std::array::from_fn(|k| z[k].max(i[k]));
            }
            for x in a[0]..=z[0] {
                for y in a[1]..=z[1] {
                    pairs.extend((a[2]..=z[2]).map(|z| (b.index([x, y, z]), c as u32)));
                }
            }
        }
        b.cells = Lists::collect(n[0] * n[1] * n[2], pairs.iter().copied());
        b
    }

    /// Werte an einem Ort in dieser Zelle
    fn inside(&self, c: usize, p: P) -> Option<V> {
        for ((f, a, b), t) in self.tets(c) {
            let e = [sub(t[1], t[0]), sub(t[2], t[0]), sub(t[3], t[0])];
            let det = dot(e[0], cross(e[1], e[2]));
            if det.abs() < 1e-30 {
                continue;
            }
            let r = sub(p, t[0]);
            let w = [dot(r, cross(e[1], e[2])) / det, dot(e[0], cross(r, e[2])) / det, dot(e[0], cross(e[1], r)) / det];
            let w0 = 1.0 - w[0] - w[1] - w[2];
            if w0 >= -1e-9 && w.iter().all(|x| *x >= -1e-9) {
                let q = self.faces.get(f);
                let mut parts = vec![(w0, self.cell[c]), (w[1], self.point[a as usize]), (w[2], self.point[b as usize])];
                parts.extend(q.iter().map(|i| (w[0] / q.len() as f64, self.point[*i as usize])));
                return Some(mix(&parts));
            }
        }
        None
    }

    /// Zelle und Werte an einem Ort; `hint` = Zelle in der Nähe
    fn find(&self, p: P, hint: Option<usize>) -> Option<(usize, V)> {
        if let Some(h) = hint {
            if let Some(v) = self.inside(h, p) {
                return Some((h, v));
            }
            for f in self.cells.get(h) {
                let f = *f as usize;
                let Some(n) = self.neighbour.get(f) else { continue };
                let c = if self.owner[f] as usize == h { *n } else { self.owner[f] } as usize;
                if let Some(v) = self.inside(c, p) {
                    return Some((c, v));
                }
            }
        }
        let b = &self.bins;
        if (0..3).any(|k| p[k] < b.lo[k] - 1e-6 || p[k] > b.lo[k] + b.n[k] as f64 * b.size[k] + 1e-6) {
            return None;
        }
        b.cells.get(b.index(b.at(p))).iter().find_map(|c| Some((*c as usize, self.inside(*c as usize, p)?)))
    }

    // --- Durchströmungsrichtung ----------------------------------------------------------------------

    /// Richtung vom Einlass zum Auslass überall im Raum: Gefälle eines gedachten Potentials (1 am Einlass, 0 am Auslass,
    /// Wände dicht). Strömt es dagegen, ist das Rückströmung – auch hinter Knicken, wo keine Koordinatenachse passt.
    fn forward(&self) -> &Forward {
        self.forward.get_or_init(|| {
            let n = self.cells();
            let area = |f: usize| -> P {
                let mut s = [0.0; 3];
                for (a, b) in self.edges_of(f) {
                    s = along(s, cross(sub(self.points[a as usize], self.face_center[f]), sub(self.points[b as usize], self.face_center[f])), 0.5);
                }
                s
            };
            let areas: Vec<P> = (0..self.owner.len()).map(area).collect();
            // Leitwert je Fläche; Ränder mit festem Wert
            let g: Vec<f64> = (0..self.neighbour.len())
                .map(|f| norm(areas[f]) / norm(sub(self.center[self.owner[f] as usize], self.center[self.neighbour[f] as usize])).max(1e-12))
                .collect();
            let mut fixed: Vec<(usize, f64, f64)> = Vec::new();
            for q in &self.patches {
                let v = if q.name.starts_with("inlet") { 1.0 } else if q.name.starts_with("outlet") { 0.0 } else { continue };
                fixed.extend((q.start..q.start + q.n).map(|f| (f, v, norm(areas[f]) / norm(sub(self.center[self.owner[f] as usize], self.face_center[f])).max(1e-12))));
            }
            let mut diag = vec![0.0; n];
            let mut rhs = vec![0.0; n];
            for (f, g) in g.iter().enumerate() {
                diag[self.owner[f] as usize] += g;
                diag[self.neighbour[f] as usize] += g;
            }
            for &(f, v, g) in &fixed {
                diag[self.owner[f] as usize] += g;
                rhs[self.owner[f] as usize] += g * v;
            }
            let mul = |x: &[f64]| {
                let mut y: Vec<f64> = x.iter().zip(&diag).map(|(x, d)| x * d).collect();
                for (f, g) in g.iter().enumerate() {
                    let (o, m) = (self.owner[f] as usize, self.neighbour[f] as usize);
                    y[o] -= g * x[m];
                    y[m] -= g * x[o];
                }
                y
            };
            let ip = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
            // Konjugierte Gradienten. Nur die Richtung zählt, grob genügt
            let mut phi = vec![0.0; n];
            let mut r = rhs.clone();
            let mut z: Vec<f64> = r.iter().zip(&diag).map(|(r, d)| r / d.max(1e-300)).collect();
            let mut p = z.clone();
            let mut rz = ip(&r, &z);
            let stop = rz * 1e-10;
            for _ in 0..5000 {
                if rz <= stop {
                    break;
                }
                let q = mul(&p);
                let a = rz / ip(&p, &q);
                for i in 0..n {
                    phi[i] += a * p[i];
                    r[i] -= a * q[i];
                    z[i] = r[i] / diag[i].max(1e-300);
                }
                let new = ip(&r, &z);
                let b = new / rz;
                rz = new;
                for i in 0..n {
                    p[i] = z[i] + b * p[i];
                }
            }
            // Gefälle nach Gauß
            let mut grad = vec![[0.0; 3]; n];
            for (f, a) in areas.iter().enumerate() {
                let o = self.owner[f] as usize;
                match self.neighbour.get(f) {
                    Some(m) => {
                        let v = 0.5 * (phi[o] + phi[*m as usize]);
                        grad[o] = along(grad[o], *a, v);
                        grad[*m as usize] = along(grad[*m as usize], *a, -v);
                    }
                    None => grad[o] = along(grad[o], *a, phi[o]),
                }
            }
            for &(f, v, _) in &fixed {
                let o = self.owner[f] as usize;
                grad[o] = along(grad[o], areas[f], v - phi[o]);
            }
            let cell: Vec<f64> = grad.iter().zip(&self.cell).map(|(g, v)| -dot(*g, [v[0], v[1], v[2]]) / norm(*g).max(1e-300)).collect();
            let mut s = vec![(0.0, 0.0); self.points.len()];
            for f in 0..self.owner.len() {
                for c in std::iter::once(self.owner[f]).chain(self.neighbour.get(f).copied()) {
                    for q in self.faces.get(f) {
                        let w = 1.0 / norm(sub(self.points[*q as usize], self.center[c as usize])).max(1e-12);
                        s[*q as usize].0 += w * cell[c as usize];
                        s[*q as usize].1 += w;
                    }
                }
            }
            for q in self.patches.iter().filter(|q| q.name == "wall") {
                for f in q.start..q.start + q.n {
                    self.faces.get(f).iter().for_each(|q| s[*q as usize] = (0.0, 1.0));
                }
            }
            Forward { cell, point: s.into_iter().map(|(v, n)| v / f64::max(n, 1e-300)).collect() }
        })
    }

    // --- Schneiden -------------------------------------------------------------------------------------

    /// Fläche, auf der `phi` (je Punkt) null ist. Auf jeder Zellfläche entstehen Strecken, die beide Nachbarzellen teilen;
    /// zusammen mit ihrer Mitte schließen sie sich je Zelle zu Dreiecken.
    fn cut(&self, phi: &[f64]) -> Colored {
        let above = |q: u32| phi[q as usize] >= 0.0;
        let mut out = Colored::new(self.turbulent);
        let mut seen: HashMap<(u32, u32), u32> = HashMap::new();
        let mut vals: Vec<(P, V)> = Vec::new();
        let mut segs: Vec<(u32, u32)> = Vec::new();
        for c in 0..self.cells() {
            segs.clear();
            for f in self.cells.get(c) {
                let mut open: Option<u32> = None;
                for (a, b) in self.edges_of(*f as usize) {
                    if above(a) == above(b) {
                        continue;
                    }
                    let i = *seen.entry((a.min(b), a.max(b))).or_insert_with(|| {
                        let (pa, pb) = (phi[a as usize], phi[b as usize]);
                        let t = pa / (pa - pb);
                        let p = along(self.points[a as usize], sub(self.points[b as usize], self.points[a as usize]), t);
                        vals.push((p, mix(&[(1.0 - t, self.point[a as usize]), (t, self.point[b as usize])])));
                        vals.len() as u32 - 1
                    });
                    match open.take() {
                        Some(o) => segs.push((o, i)),
                        None => open = Some(i),
                    }
                }
            }
            if segs.len() < 3 {
                continue;
            }
            let w = 1.0 / (2 * segs.len()) as f64;
            let ends = || segs.iter().flat_map(|s| [s.0, s.1]);
            let p = mean(ends().map(|i| vals[i as usize].0));
            let v = mix(&ends().map(|i| (w, vals[i as usize].1)).collect::<Vec<_>>());
            // die Ecken allein glätten zu stark
            let m = vals.len() as u32;
            vals.push((p, self.inside(c, p).unwrap_or(v)));
            out.triangles.extend(segs.iter().flat_map(|s| [s.0, s.1, m]));
        }
        for (p, v) in &vals {
            out.push(*p, v);
        }
        out
    }

    /// Schnitt mit der Ebene n·x = offset [mm]
    pub fn slice(&self, normal: P, offset: f64) -> Result<Colored> {
        let l = norm(normal);
        if !(l.is_finite() && l > 0.0 && offset.is_finite()) {
            return Err(CfdError::Input("Schnittebene ohne Richtung".into()));
        }
        Ok(self.cut(&self.points.iter().map(|p| dot(*p, normal) / l - offset).collect::<Vec<_>>()))
    }

    /// Wand mit den Werten an der Oberfläche
    pub fn wall(&self) -> Colored {
        let mut out = Colored::new(self.turbulent);
        let mut new: HashMap<u32, u32> = HashMap::new();
        for q in self.patches.iter().filter(|q| q.name == "wall") {
            for f in q.start..q.start + q.n {
                let mut id = |q: u32, out: &mut Colored| *new.entry(q).or_insert_with(|| out.push(self.points[q as usize], &self.point[q as usize]));
                let ids: Vec<u32> = self.faces.get(f).iter().map(|q| id(*q, &mut out)).collect();
                // Vierecke in zwei Dreiecke, alles andere über die Mitte
                if ids.len() <= 4 {
                    (1..ids.len() - 1).for_each(|i| out.triangles.extend([ids[0], ids[i], ids[i + 1]]));
                } else {
                    let n = ids.len() as f64;
                    let v = mix(&self.faces.get(f).iter().map(|q| (1.0 / n, self.point[*q as usize])).collect::<Vec<_>>());
                    let m = out.push(self.face_center[f], &v);
                    (0..ids.len()).for_each(|i| out.triangles.extend([ids[i], ids[(i + 1) % ids.len()], m]));
                }
            }
        }
        out
    }

    /// Druck und Wandreibung auf der Bauteilwand, als Last für die Festigkeitsrechnung. Die Reibung folgt wie in
    /// OpenFOAM aus der wandnächsten Zelle und der Zähigkeit an der Wand (mit Wandfunktion: `nut` am Rand).
    pub fn wall_load(&self, case: &Path, fluid: &Fluid) -> Result<FlowSurface> {
        const MPA: f64 = 1e-6;
        let nut = crate::foam::read::latest(case)?.join("nut");
        let nut = if nut.is_file() { field(&nut, 1, self.cells(), &self.patches)?.1 } else { self.patches.iter().map(|_| None).collect() };
        let mut out = Vec::new();
        for (q, nut) in self.patches.iter().zip(&nut).filter(|(q, _)| q.name == "wall") {
            for j in 0..q.n {
                let f = q.start + j;
                let corners: Vec<P> = self.faces.get(f).iter().map(|q| self.points[*q as usize]).collect();
                let m = self.face_center[f];
                let a = (0..corners.len()).map(|i| cross(sub(corners[i], m), sub(corners[(i + 1) % corners.len()], m))).fold([0.0; 3], |s, c| along(s, c, 1.0));
                let l = norm(a);
                if !(l > 0.0) {
                    continue;
                }
                // zeigt aus der Strömung heraus, also ins Bauteil
                let n = a.map(|x| x / l);
                let c = self.owner[f] as usize;
                let v = &self.cell[c];
                let u = [v[0], v[1], v[2]];
                let slip = along(u, n, -dot(u, n));
                let y = dot(sub(m, self.center[c]), n).abs().max(1e-9) / 1000.0;
                let mu = fluid.viscosity + fluid.density * nut.as_ref().map_or(0.0, |v| v[j]);
                let traction = along(n.map(|x| x * v[PRESSURE] * MPA), slip, mu / y * MPA);
                out.push(fem_core::flow::Patch { corners, traction });
            }
        }
        if out.is_empty() {
            return Err(CfdError::Foam("Die Rechnung enthält keine Bauteilwand".into()));
        }
        Ok(FlowSurface::new(&out))
    }

    /// Schwelle, ab der eine Strömung gegen die Durchströmungsrichtung zählt [m/s]
    fn threshold(&self) -> f64 {
        0.02 * self.u_in
    }

    /// Hülle des Rückströmgebiets
    pub fn backflow(&self) -> Colored {
        let t = self.threshold();
        self.cut(&self.forward().point.iter().map(|v| v + t).collect::<Vec<_>>())
    }

    // --- Linien -------------------------------------------------------------------------------------------

    /// Stromlinien: vom Einlass bis zum Ende oder durch das Rückströmgebiet, dort in beide Richtungen
    pub fn streamlines(&self, from: Seeds, count: usize) -> Lines {
        let count = count.clamp(1, 400);
        let mut starts: Vec<P> = Vec::new();
        match from {
            Seeds::Inlet if self.body().is_some() => {
                // Rechen vor dem Teil, etwas größer als sein Schatten
                let (Some((b, k, s)), box_) = (self.body(), self.focus()) else { return Lines::default() };
                let (u, v) = ((k + 1) % 3, (k + 2) % 3);
                let n = (count as f64).sqrt().ceil() as usize;
                for i in 0..n * n {
                    let mut p = [0.0; 3];
                    p[k] = box_[usize::from(s < 0.0)][k];
                    for (axis, j) in [(u, i % n), (v, i / n)] {
                        let (c, h) = (0.5 * (b[0][axis] + b[1][axis]), 0.65 * (b[1][axis] - b[0][axis]));
                        // nicht genau in die Mitte: dort endet die Linie am Staupunkt
                        p[axis] = c + h * ((2 * j + 1) as f64 / n as f64 - 0.987);
                    }
                    starts.push(p);
                }
            }
            Seeds::Inlet => {
                for q in self.patches.iter().filter(|q| q.name.starts_with("inlet")) {
                    // etwas in den Raum hinein
                    starts.extend((q.start..q.start + q.n).map(|f| along(self.face_center[f], sub(self.center[self.owner[f] as usize], self.face_center[f]), 0.2)));
                }
            }
            Seeds::Backflow => {
                let t = -self.threshold();
                starts.extend(self.forward().cell.iter().zip(&self.center).filter(|(v, _)| **v < t).map(|(_, c)| *c));
            }
        }
        let mut out = Lines::default();
        for s in spread(&starts, count) {
            let mut line = Vec::new();
            if from == Seeds::Backflow {
                line = self.trace(s, -1.0);
                line.reverse();
                line.pop();
            }
            line.extend(self.trace(s, 1.0));
            if line.len() > 1 {
                out.start.push(out.speed.len() as u32);
                for (p, v) in line {
                    out.positions.extend(p.map(short));
                    out.speed.push(short(v));
                }
            }
        }
        out.start.push(out.speed.len() as u32);
        out
    }

    fn trace(&self, start: P, dir: f64) -> Vec<(P, f64)> {
        let Some((mut c, mut v)) = self.find(start, None) else { return vec![] };
        let mut p = start;
        let mut line = vec![(p, speed(&v))];
        for step in 0..6000 {
            let s = speed(&v);
            if s < 1e-3 * self.u_in.max(1e-9) {
                break;
            }
            // halbe Zelle je Schritt, Mittelpunktsregel
            let h = 0.5 * self.volume[c].cbrt();
            let d = |v: &V| [v[0], v[1], v[2]].map(|x| dir * x / speed(v).max(1e-12));
            let to = match self.find(along(p, d(&v), h / 2.0), Some(c)) {
                Some((_, m)) => d(&m),
                None => d(&v),
            };
            let q = along(p, to, h);
            let Some((nc, nv)) = self.find(q, Some(c)) else {
                // letzter Schritt bis dicht an den Rand
                let (mut lo, mut hi) = (0.0, h);
                for _ in 0..12 {
                    let t = 0.5 * (lo + hi);
                    if self.find(along(p, to, t), Some(c)).is_some() { lo = t } else { hi = t }
                }
                line.push((along(p, to, lo), s));
                break;
            };
            (p, c, v) = (q, nc, nv);
            if step % 2 == 1 {
                line.push((p, speed(&v)));
            }
        }
        line
    }

    /// Werte entlang der Strecke von a nach b; außerhalb des Raums leer
    pub fn sample(&self, a: P, b: P, n: usize) -> Samples {
        let n = n.clamp(2, 1000);
        let d = sub(b, a);
        let mut out = Samples { x: vec![], values: names(self.turbulent).map(|k| (k.to_string(), vec![])).collect() };
        let mut hint = None;
        for i in 0..n {
            let t = i as f64 / (n - 1) as f64;
            // genau auf dem Rand liegende Enden ein Hundertstel Promille hineinrücken
            let hit = self.find(along(a, d, t.clamp(1e-5, 1.0 - 1e-5)), hint);
            hint = hit.map(|h| h.0).or(hint);
            out.x.push(short(t * norm(d)));
            for (k, list) in &mut out.values {
                list.push(hit.map(|h| short(quantity(k, &h.1))));
            }
        }
        out
    }

    pub fn info(&self) -> Info {
        let mut ranges = BTreeMap::new();
        for k in names(self.turbulent) {
            // je Zelle; die äußersten 0,2 % sind einzelne Ausreißer an Kanten
            let mut v: Vec<f64> = self.cell.iter().map(|c| quantity(k, c)).collect();
            v.sort_by(f64::total_cmp);
            let at = |q: f64| short(v[((v.len() - 1) as f64 * q).round() as usize]);
            ranges.insert(k.to_string(), if k == "u" { [0.0, at(0.998)] } else { [at(0.002), at(0.998)] });
        }
        let f = self.forward();
        let t = -self.threshold();
        let total: f64 = self.volume.iter().sum();
        let back: f64 = f.cell.iter().zip(&self.volume).filter(|(v, _)| **v < t).map(|(_, w)| w).sum();
        Info {
            iteration: self.iteration,
            cells: self.cells(),
            bbox: self.focus().map(|p| p.map(|x| short(x) as f64)),
            tunnel: self.tunnel(),
            edges: self.outline(),
            ranges,
            // + 0, damit nie „-0“ herauskommt
            back_share: back / total + 0.0,
            back_volume: back + 0.0,
            back_speed: 0.0 - f.cell.iter().copied().fold(0.0, f64::min),
        }
    }

    /// Umriss: Knicke der Oberfläche und Ränder der Öffnungen, je zwei Punkte eine Strecke
    fn outline(&self) -> Vec<f32> {
        let mut seen: HashMap<(u32, u32), (P, usize, bool)> = HashMap::new();
        for (i, q) in self.patches.iter().enumerate() {
            for f in q.start..q.start + q.n {
                let c = self.face_center[f];
                let mut n = [0.0; 3];
                for (a, b) in self.edges_of(f) {
                    n = along(n, cross(sub(self.points[a as usize], c), sub(self.points[b as usize], c)), 1.0);
                }
                let l = norm(n).max(1e-300);
                let n = n.map(|x| x / l);
                for (a, b) in self.edges_of(f) {
                    seen.entry((a.min(b), a.max(b))).and_modify(|e| e.2 = e.1 != i || dot(e.0, n) < 0.8).or_insert((n, i, true));
                }
            }
        }
        let mut keys: Vec<_> = seen.into_iter().filter(|(_, e)| e.2).map(|(k, _)| k).collect();
        keys.sort_unstable();
        keys.into_iter().flat_map(|(a, b)| [a, b]).flat_map(|q| self.points[q as usize].map(short)).collect()
    }
}

impl Bins {
    fn at(&self, p: P) -> [usize; 3] {
        std::array::from_fn(|k| (((p[k] - self.lo[k]) / self.size[k]).max(0.0) as usize).min(self.n[k] - 1))
    }
    fn index(&self, i: [usize; 3]) -> usize {
        (i[0] * self.n[1] + i[1]) * self.n[2] + i[2]
    }
}

fn mean(it: impl Iterator<Item = P>) -> P {
    let (s, n) = it.fold(([0.0; 3], 0.0), |(s, n), p| (along(s, p, 1.0), n + 1.0));
    s.map(|x| x / f64::max(n, 1.0))
}

/// `n` möglichst gleichmäßig verteilte Punkte: immer den, der am weitesten von den schon gewählten liegt
fn spread(all: &[P], n: usize) -> Vec<P> {
    // so viele Kandidaten genügen
    let step = all.len().div_ceil(5000).max(1);
    let c: Vec<P> = all.iter().copied().step_by(step).collect();
    let mut dist = vec![f64::INFINITY; c.len()];
    let mut out: Vec<P> = Vec::new();
    while out.len() < n.min(c.len()) {
        let i = if out.is_empty() { 0 } else { (0..c.len()).max_by(|a, b| dist[*a].total_cmp(&dist[*b])).unwrap_or(0) };
        out.push(c[i]);
        for (d, p) in dist.iter_mut().zip(&c) {
            *d = d.min(norm(sub(*p, c[i])));
        }
    }
    out
}

/// auf fünf Stellen, hält die Antworten an die Oberfläche klein
fn short(v: f64) -> f32 {
    if v == 0.0 || !v.is_finite() {
        return 0.0;
    }
    let p = 10f64.powi(4 - v.abs().log10().floor() as i32);
    if p.is_finite() { ((v * p).round() / p) as f32 } else { 0.0 }
}

/// Größen für die Anzeige: Betrag der Geschwindigkeit, Druck, Gesamtdruck, Turbulenzenergie
fn names(turbulent: bool) -> impl Iterator<Item = &'static str> {
    ["u", "p", "p_total", "k"].into_iter().take(if turbulent { 4 } else { 3 })
}

fn quantity(k: &str, v: &V) -> f64 {
    match k {
        "u" => speed(v),
        "p" => v[PRESSURE],
        "p_total" => v[TOTAL],
        _ => v[TURB],
    }
}

// --- Ausgabe -----------------------------------------------------------------------------------------------

/// Dreiecke mit Werten an den Ecken
#[derive(Debug, Serialize)]
pub struct Colored {
    pub positions: Vec<f32>,
    pub triangles: Vec<u32>,
    pub values: BTreeMap<String, Vec<f32>>,
}

impl Colored {
    fn new(turbulent: bool) -> Colored {
        Colored { positions: vec![], triangles: vec![], values: names(turbulent).map(|k| (k.to_string(), vec![])).collect() }
    }

    fn push(&mut self, p: P, v: &V) -> u32 {
        self.positions.extend(p.map(short));
        for (k, list) in &mut self.values {
            list.push(short(quantity(k, v)));
        }
        self.positions.len() as u32 / 3 - 1
    }
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Seeds {
    Inlet,
    Backflow,
}

/// Linienzüge hintereinander; Linie i hat die Punkte start[i]..start[i+1]
#[derive(Debug, Default, Serialize)]
pub struct Lines {
    pub start: Vec<u32>,
    pub positions: Vec<f32>,
    pub speed: Vec<f32>,
}

#[derive(Debug, Serialize)]
pub struct Samples {
    /// Weg ab dem Anfang [mm]
    pub x: Vec<f32>,
    pub values: BTreeMap<String, Vec<Option<f32>>>,
}

/// Umströmtes Teil: Achse quer zum ersten Schnitt und Mitte des Teils [mm]
#[derive(Debug, Serialize)]
pub struct TunnelView {
    pub axis: usize,
    pub center: P,
}

#[derive(Debug, Serialize)]
pub struct Info {
    pub iteration: usize,
    pub cells: usize,
    /// Raum bzw. im Windkanal das Teil mit seinem Nachlauf [mm]
    pub bbox: [P; 2],
    pub tunnel: Option<TunnelView>,
    pub edges: Vec<f32>,
    /// kleinster und größter Wert ohne Ausreißer
    pub ranges: BTreeMap<String, [f32; 2]>,
    /// Anteil des Rückströmgebiets am Raum und größte Geschwindigkeit zurück [m/s]
    pub back_share: f64,
    /// [mm³]
    pub back_volume: f64,
    pub back_speed: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Kanal 40×10×10 mm aus 8×4×4 Würfeln mit bekanntem Feld: oben mit 2 m/s vorwärts, untere Hälfte mit 1 m/s rückwärts
    fn channel(dir: &Path) {
        let (nx, ny, nz) = (8usize, 4, 4);
        let id = |x: usize, y: usize, z: usize| (x * (ny + 1) + y) * (nz + 1) + z;
        let cell = |x: usize, y: usize, z: usize| (x * ny + y) * nz + z;
        let mut points = String::new();
        for x in 0..=nx {
            for y in 0..=ny {
                for z in 0..=nz {
                    points += &format!("({} {} {})\n", x as f64 * 0.005, y as f64 * 0.0025, z as f64 * 0.0025);
                }
            }
        }
        let mut inner: Vec<(usize, usize, [usize; 4])> = vec![];
        let mut border: [Vec<(usize, [usize; 4])>; 3] = Default::default();
        let quads = |x, y, z| {
            [
                [id(x, y, z), id(x, y, z + 1), id(x, y + 1, z + 1), id(x, y + 1, z)],
                [id(x, y, z), id(x + 1, y, z), id(x + 1, y, z + 1), id(x, y, z + 1)],
                [id(x, y, z), id(x, y + 1, z), id(x + 1, y + 1, z), id(x + 1, y, z)],
            ]
        };
        let turn = |q: [usize; 4]| [q[3], q[2], q[1], q[0]];
        for x in 0..nx {
            for y in 0..ny {
                for z in 0..nz {
                    let c = cell(x, y, z);
                    let low = quads(x, y, z);
                    if x + 1 < nx { inner.push((c, cell(x + 1, y, z), turn(quads(x + 1, y, z)[0]))) } else { border[1].push((c, turn(quads(x + 1, y, z)[0]))) }
                    if y + 1 < ny { inner.push((c, cell(x, y + 1, z), turn(quads(x, y + 1, z)[1]))) } else { border[2].push((c, turn(quads(x, y + 1, z)[1]))) }
                    if z + 1 < nz { inner.push((c, cell(x, y, z + 1), turn(quads(x, y, z + 1)[2]))) } else { border[2].push((c, turn(quads(x, y, z + 1)[2]))) }
                    if x == 0 { border[0].push((c, low[0])) }
                    if y == 0 { border[2].push((c, low[1])) }
                    if z == 0 { border[2].push((c, low[2])) }
                }
            }
        }
        let all: Vec<(usize, [usize; 4])> = inner.iter().map(|i| (i.0, i.2)).chain(border.iter().flatten().copied()).collect();
        let head = "FoamFile\n{\n    format ascii;\n}\n";
        let list = |v: Vec<String>| format!("{head}\n{}\n(\n{}\n)\n", v.len(), v.join("\n"));
        let mesh = dir.join("constant/polyMesh");
        std::fs::create_dir_all(&mesh).unwrap();
        std::fs::create_dir_all(dir.join("10")).unwrap();
        let put = |n: &str, t: String| std::fs::write(mesh.join(n), t).unwrap();
        put("points", list(points.lines().map(String::from).collect()));
        put("faces", list(all.iter().map(|f| format!("4({} {} {} {})", f.1[0], f.1[1], f.1[2], f.1[3])).collect()));
        put("owner", list(all.iter().map(|f| f.0.to_string()).collect()));
        put("neighbour", list(inner.iter().map(|f| f.1.to_string()).collect()));
        let mut at = inner.len();
        let mut b = format!("{head}3\n(\n");
        for (n, l) in ["inlet1", "outlet1", "wall"].iter().zip(&border) {
            b += &format!("    {n}\n    {{\n        type patch;\n        nFaces {};\n        startFace {at};\n    }}\n", l.len());
            at += l.len();
        }
        put("boundary", b + ")\n");
        let n = nx * ny * nz;
        let u: Vec<String> = (0..n).map(|c| if c % nz < 2 { "(-1 0 0)".into() } else { "(2 0 0)".to_string() }).collect();
        let p: Vec<String> = (0..n).map(|c| (10.0 - (c / (ny * nz)) as f64).to_string()).collect();
        let f = |kind: &str, v: Vec<String>, b: &str| format!("{head}internalField   nonuniform List<{kind}> \n{n}\n(\n{}\n)\n;\nboundaryField\n{{\n    inlet1\n    {{\n        value           {b};\n    }}\n    outlet1\n    {{\n        type zeroGradient;\n    }}\n}}\n", v.join("\n"));
        std::fs::write(dir.join("10/U"), f("vector", u, "uniform (2 0 0)")).unwrap();
        std::fs::write(dir.join("10/p"), f("scalar", p, "uniform 10.5")).unwrap();
    }

    #[test]
    fn wandlast_im_kanal() {
        let dir = std::env::temp_dir().join(format!("cfd-wandlast-{}", std::process::id()));
        channel(&dir);
        let fluid = Fluid { name: String::new(), density: 2.0, viscosity: 1e-3, sound_speed: None };
        let f = Field::load(&dir, fluid.density).unwrap().wall_load(&dir, &fluid).unwrap().force();
        std::fs::remove_dir_all(&dir).unwrap();
        // Druck hebt sich auf; Reibung μ·u/y·A: Boden −1, Decke 2, Seiten im Mittel je 0,5 m/s auf 40 × 10 mm, y = 1,25 mm
        assert!((f[0] - 1e-3 * 2.0 / 1.25e-3 * 4e-4).abs() < 1e-9, "{f:?}");
        assert!(f[1].abs() < 1e-9 && f[2].abs() < 1e-9, "{f:?}");
    }

    /// Übertragung auf ein FEM-Netz messen: `FEM_FALL=… cargo test --release -- --ignored --nocapture wandlast_messen`
    #[test]
    #[ignore]
    fn wandlast_messen() {
        let dir = std::path::PathBuf::from(std::env::var("FEM_FALL").unwrap());
        let fluid = Fluid { name: String::new(), density: 1.204, viscosity: 1.825e-5, sound_speed: None };
        let w = Field::load(&dir, fluid.density).unwrap().wall_load(&dir, &fluid).unwrap();
        println!("OpenFOAM {:?}\nWand     {:?}", crate::foam::read::forces(&dir).ok().and_then(|f| f.last().copied()), w.force());
        for n in [4, 7, 15, 40] {
            let t = std::time::Instant::now();
            let mesh = fem_core::generate::box_mesh([100.0; 3], [n; 3], fem_core::Order::Quadratic).unwrap();
            let faces = mesh.boundary_faces();
            let t1 = t.elapsed();
            let k = fem_core::flow::transfer(&mesh, &faces, &(0..faces.len()).collect::<Vec<_>>(), &w).check;
            println!("{n}: {:.2} % {k:?} {:.2?}", 100.0 * k.deviation(), t.elapsed() - t1);
        }
    }

    /// Zeiten und Größen an einem echten Fallordner: `FEM_FALL=… cargo test --release -- --ignored --nocapture feld_messen`
    #[test]
    #[ignore]
    fn feld_messen() {
        let dir = std::path::PathBuf::from(std::env::var("FEM_FALL").unwrap());
        let t = std::time::Instant::now();
        let f = Field::load(&dir, 1.204).unwrap();
        let mut last = t.elapsed();
        println!("laden {last:.2?}, {} Zellen", f.cells());
        let mut step = |n: &str, size: usize| {
            println!("{n} {:.2?}, {} kB", t.elapsed() - last, size / 1000);
            last = t.elapsed();
        };
        fn len(v: impl Serialize) -> usize {
            serde_json::to_vec(&v).unwrap().len()
        }
        let i = f.info();
        println!("{:?} {:?} Rückströmung {:.3} bis {:.3} m/s", i.bbox, i.ranges, i.back_share, i.back_speed);
        step("info", len(&i));
        let m: P = std::array::from_fn(|k| (i.bbox[0][k] + i.bbox[1][k]) / 2.0);
        for (k, n) in ["x", "y", "z"].iter().enumerate() {
            let s = f.slice(std::array::from_fn(|j| (j == k) as u8 as f64), m[k]).unwrap();
            step(n, len(&s));
        }
        step("Wand", len(f.wall()));
        step("Rückströmung", len(f.backflow()));
        let l = f.streamlines(Seeds::Inlet, 60);
        println!("{} Linien, {} Punkte", l.start.len() - 1, l.speed.len());
        step("Linien", len(&l));
        step("Linien Rückströmung", len(f.streamlines(Seeds::Backflow, 60)));
        step("Strecke", len(f.sample(i.bbox[0], i.bbox[1], 300)));
    }

    #[test]
    fn schnitt_linie_und_rueckstroemung() {
        let dir = std::env::temp_dir().join(format!("cfd-field-{}", std::process::id()));
        channel(&dir);
        let f = Field::load(&dir, 2.0).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!((f.cells(), f.iteration, f.turbulent), (128, 10, false));
        assert!((f.volume.iter().sum::<f64>() - 4000.0).abs() < 1e-6 && (f.u_in - 2.0).abs() < 1e-9);

        // Schnittfläche: 10×10 quer, 40×10 längs, schräg 10·√2 breit
        let area = |c: &Colored| -> f64 {
            let p = |i: u32| -> P { std::array::from_fn(|k| c.positions[3 * i as usize + k] as f64) };
            c.triangles.chunks_exact(3).map(|t| norm(cross(sub(p(t[1]), p(t[0])), sub(p(t[2]), p(t[0])))) / 2.0).sum()
        };
        assert!((area(&f.slice([1.0, 0.0, 0.0], 17.3).unwrap()) - 100.0).abs() < 1e-3);
        // genau durch Netzpunkte
        assert!((area(&f.slice([0.0, 2.0, 0.0], 5.0).unwrap()) - 400.0).abs() < 1e-3);
        assert!((area(&f.slice([0.0, -1.0, 1.0], 0.0).unwrap()) - 400.0 * 2f64.sqrt()).abs() < 1e-2);
        assert!(f.slice([1.0, 0.0, 0.0], 99.0).unwrap().triangles.is_empty() && f.slice([0.0; 3], 0.0).is_err());
        assert!((area(&f.wall()) - 1600.0).abs() < 1e-3);
        // zwölf Kanten des Quaders, in Stücken: Länge 4·(40+10+10)
        let e = f.outline();
        let len: f64 = e.chunks_exact(6).map(|s| norm([0, 1, 2].map(|k| (s[k] - s[k + 3]) as f64))).sum();
        assert!((len - 240.0).abs() < 1e-3, "{len}");

        // entlang der Achse: Druck fällt, Gesamtdruck liegt ρ/2·u² darüber, Anfang trifft den Einlasswert
        let s = f.sample([-5.0, 5.0, 7.5], [35.0, 5.0, 7.5], 41);
        assert!(s.values["p"][0].is_none() && s.x[40] == 40.0);
        let (p, t) = (s.values["p"][20].unwrap(), s.values["p_total"][20].unwrap());
        assert!((p - 2.0 * 7.5).abs() < 0.05 && (t - p - 4.0).abs() < 0.05, "{p} {t}");
        assert!((f.sample([0.0, 5.0, 7.5], [40.0, 5.0, 7.5], 5).values["p"][0].unwrap() - 21.0).abs() < 0.01);

        // Rückströmung: untere Hälfte des Raums
        let i = f.info();
        assert!((i.back_share - 0.5).abs() < 1e-9 && (i.back_speed - 1.0).abs() < 1e-3, "{} {}", i.back_share, i.back_speed);
        assert!(f.backflow().positions.chunks_exact(3).all(|p| p[2] < 5.0) && !f.backflow().triangles.is_empty());

        // Stromlinien laufen gerade bis zum Auslass
        let l = f.streamlines(Seeds::Inlet, 9);
        assert!(l.start.len() > 5);
        for w in l.start.windows(2) {
            let (a, z) = (3 * w[0] as usize, 3 * (w[1] as usize - 1));
            if l.positions[a + 2] > 6.0 {
                assert!(l.positions[z] > 39.9 && (l.positions[z + 2] - l.positions[a + 2]).abs() < 1e-3);
            }
        }
        assert!(f.streamlines(Seeds::Backflow, 5).start.len() == 6);
    }
}
