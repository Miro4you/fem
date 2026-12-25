//! Durchströmten Raum aus dem Bauteil ableiten: Öffnungen finden, Deckel einsetzen, Innenwand herauslösen, Lecks melden,
//! Auslass verlängern. Ergebnis ist eine geschlossene `Surface` des Raums, mit der alles Weitere arbeitet wie mit einem
//! fertig gezeichneten Luftvolumen.
//!
//! Eine Öffnung ist der innere Rand einer ebenen Fläche: das Loch im Stirnring eines Rohrs, die Mündung eines Kanals.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::Path;

use crate::case::{FlowCase, Setup, Space};
use crate::surface::{cross, dot, norm, polygon, sub, Surface};
use crate::{CfdError, Progress, Result};

type P = [f64; 3];
type Edge = (usize, usize);

/// Nummern der Deckel beginnen hier, weit über denen der CAD-Flächen
pub const LID: i32 = 1_000_000;
/// Wände von Auslass-Verlängerungen
pub const EXTENSION: i32 = 2_000_000;

fn key(a: usize, b: usize) -> Edge {
    (a.min(b), a.max(b))
}

/// Möglicher Deckel
struct Lid {
    tris: Vec<[usize; 3]>,
    /// alle Ränder: außen und um Inseln (z. B. eine Nabe in der Mündung)
    edges: Vec<Edge>,
    /// Gebiet auf der Seite des Rings und auf der Seite des Lochs
    rim: usize,
    hole: usize,
}

/// Bauteil mit allen möglichen Deckeln
pub struct Part<'a> {
    s: &'a Surface,
    lids: Vec<Lid>,
    /// Gebiet je Dreieck: Gebiete sind durch die Ränder der Öffnungen getrennt
    area: Vec<usize>,
}

struct Union(Vec<usize>);

impl Union {
    fn root(&mut self, mut i: usize) -> usize {
        while self.0[i] != i {
            self.0[i] = self.0[self.0[i]];
            i = self.0[i];
        }
        i
    }
    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.root(a), self.root(b));
        self.0[a.max(b)] = a.min(b);
    }
}

/// Zusammenhängende ebene Fläche, auch aus mehreren CAD-Flächen
struct Flat {
    normal: P,
    offset: f64,
    /// Ränder gegen den Uhrzeigersinn um die Normale; innere laufen im Uhrzeigersinn
    outer: Vec<Vec<usize>>,
    inner: Vec<Vec<usize>>,
    tag: i32,
}

/// Achsen in der Ebene, rechtshändig mit der Normalen
fn axes(n: P) -> (P, P) {
    let k = (0..3).min_by(|a, b| n[*a].abs().total_cmp(&n[*b].abs())).unwrap_or(0);
    let mut e = [0.0; 3];
    e[k] = 1.0;
    let u = cross(e, n);
    let u = u.map(|x| x / norm(u));
    (u, cross(n, u))
}

fn ring_area(q: &[[f64; 2]]) -> f64 {
    (0..q.len()).map(|i| (q[i], q[(i + 1) % q.len()])).map(|(a, b)| 0.5 * (a[0] * b[1] - a[1] * b[0])).sum()
}

fn within(p: [f64; 2], q: &[[f64; 2]]) -> bool {
    let mut odd = false;
    for i in 0..q.len() {
        let (a, b) = (q[i], q[(i + 1) % q.len()]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]) {
            odd = !odd;
        }
    }
    odd
}

impl<'a> Part<'a> {
    pub fn new(s: &'a Surface) -> Result<Part<'a>> {
        s.check_closed()?;
        let mut sides: HashMap<Edge, [usize; 2]> = HashMap::new();
        for (i, t) in s.tris.iter().enumerate() {
            for k in 0..3 {
                sides.entry(key(t[k], t[(k + 1) % 3])).and_modify(|e| e[1] = i).or_insert([i, i]);
            }
        }
        let other = |e: Edge, i: usize| {
            let [a, b] = sides[&e];
            if a == i { b } else { a }
        };

        // ebene Flächen, über CAD-Kanten hinweg zusammengefasst
        let (lo, hi) = s.bbox();
        let tol = 1e-5 * norm(sub(hi, lo));
        let mut plane: HashMap<i32, Option<P>> = s.faces().into_iter().map(|f| (f.tag, f.normal)).collect();
        for i in 0..s.tris.len() {
            let n = plane[&s.tag[i]];
            if let Some(n) = n {
                let c = s.corners(i);
                if c.iter().any(|p| dot(sub(*p, c[0]), n).abs() > tol) {
                    plane.insert(s.tag[i], None);
                }
            }
        }
        let mut flat_of = vec![usize::MAX; s.tris.len()];
        let mut flats: Vec<Flat> = Vec::new();
        for start in 0..s.tris.len() {
            let Some(n) = plane[&s.tag[start]].filter(|_| flat_of[start] == usize::MAX) else { continue };
            let id = flats.len();
            flat_of[start] = id;
            let mut group = vec![start];
            let mut at = 0;
            let mut next: HashMap<usize, Vec<usize>> = HashMap::new();
            while at < group.len() {
                let i = group[at];
                at += 1;
                for k in 0..3 {
                    let (a, b) = (s.tris[i][k], s.tris[i][(k + 1) % 3]);
                    let j = other(key(a, b), i);
                    let same = plane[&s.tag[j]].is_some_and(|m| dot(n, m) > 1.0 - 1e-8);
                    if !same {
                        next.entry(a).or_default().push(b);
                    } else if flat_of[j] == usize::MAX {
                        flat_of[j] = id;
                        group.push(j);
                    }
                }
            }
            let (u, v) = axes(n);
            let mut f = Flat { normal: n, offset: dot(n, s.points[s.tris[start][0]]), outer: vec![], inner: vec![], tag: group.iter().map(|i| s.tag[*i]).min().unwrap_or(0) };
            let mut starts: Vec<usize> = next.keys().copied().collect();
            starts.sort_unstable();
            for a in starts {
                while let Some(mut b) = next.get_mut(&a).and_then(Vec::pop) {
                    let mut ring = vec![a];
                    while b != a {
                        ring.push(b);
                        match next.get_mut(&b).and_then(Vec::pop) {
                            Some(c) => b = c,
                            None => return Err(CfdError::Geometry("die Oberfläche hat einen offenen Rand".into())),
                        }
                    }
                    let q: Vec<[f64; 2]> = ring.iter().map(|i| [dot(s.points[*i], u), dot(s.points[*i], v)]).collect();
                    if ring_area(&q) > 0.0 { f.outer.push(ring) } else { f.inner.push(ring) }
                }
            }
            flats.push(f);
        }

        // Deckel für jeden inneren Rand
        struct Raw {
            order: (i32, i32, [i64; 3]),
            tris: Vec<[usize; 3]>,
            edges: Vec<Edge>,
            rim: Vec<usize>,
            hole: Vec<usize>,
        }
        let mut raw: Vec<Raw> = Vec::new();
        for (id, f) in flats.iter().enumerate().filter(|(_, f)| !f.inner.is_empty()) {
            let (u, v) = axes(f.normal);
            let flat2 = |r: &[usize]| -> Vec<[f64; 2]> { r.iter().map(|i| [dot(s.points[*i], u), dot(s.points[*i], v)]).collect() };
            // Inseln in derselben Ebene
            let level: Vec<&Vec<usize>> = flats
                .iter()
                .enumerate()
                .filter(|(j, g)| *j != id && dot(g.normal, f.normal) > 1.0 - 1e-8 && (g.offset - f.offset).abs() < tol)
                .flat_map(|(_, g)| &g.outer)
                .collect();
            for ring in &f.inner {
                let mut border = ring.clone();
                border.reverse();
                let shape = flat2(&border);
                let inside: Vec<&Vec<usize>> = level.iter().copied().filter(|r| within(flat2(r)[0], &shape)).collect();
                // nur die direkt im Loch liegenden, nicht Inseln in Inseln
                let holes: Vec<Vec<usize>> = inside
                    .iter()
                    .filter(|r| !inside.iter().any(|o| !std::ptr::eq(*o, **r) && within(flat2(r)[0], &flat2(o))))
                    .map(|r| r.iter().rev().copied().collect())
                    .collect();
                let mut ids = border.clone();
                holes.iter().for_each(|h| ids.extend(h));
                let hole_shapes: Vec<Vec<[f64; 2]>> = holes.iter().map(|h| flat2(h)).collect();
                let Some(tris) = polygon(&shape, &hole_shapes) else { continue };
                let mut edges = Vec::new();
                let (mut rim, mut hole) = (vec![], vec![]);
                for r in std::iter::once(&border).chain(&holes) {
                    for i in 0..r.len() {
                        let e = key(r[i], r[(i + 1) % r.len()]);
                        let [a, b] = sides[&e];
                        // die Seite in der Ebene des Deckels ist der Ring
                        let in_plane = |t: usize| flat_of[t] != usize::MAX && dot(flats[flat_of[t]].normal, f.normal) > 1.0 - 1e-8;
                        let (a, b) = if in_plane(a) { (a, b) } else { (b, a) };
                        rim.push(a);
                        hole.push(b);
                        edges.push(e);
                    }
                }
                // Hinter einem Loch geht es ins Teil hinein. Geht es heraus, sitzt dort ein Zapfen oder Rohr auf
                let depth: f64 = hole.iter().flat_map(|t| s.corners(*t)).map(|p| dot(p, f.normal) - f.offset).sum();
                if depth >= 0.0 {
                    continue;
                }
                let c = ring.iter().fold([0.0; 3], |c, i| [0, 1, 2].map(|k| c[k] + s.points[*i][k] / ring.len() as f64));
                let near = hole.iter().map(|t| s.tag[*t]).min().unwrap_or(0);
                raw.push(Raw { order: (f.tag, near, c.map(|x| (x / (100.0 * tol)).round() as i64)), tris: tris.iter().map(|t| t.map(|i| ids[i])).collect(), edges, rim, hole });
            }
        }
        // Reihenfolge unabhängig von der Feinheit der Dreiecke: die Nummern gelten auch im feineren Netz
        raw.sort_by_key(|r| r.order);

        // Gebiete zwischen den Rändern; um ein Loch herum hängt die Luft zusammen
        let barrier: HashSet<Edge> = raw.iter().flat_map(|r| r.edges.iter().copied()).collect();
        let mut un = Union((0..s.tris.len()).collect());
        for (e, [a, b]) in &sides {
            if !barrier.contains(e) {
                un.join(*a, *b);
            }
        }
        for r in &raw {
            r.rim.windows(2).chain(r.hole.windows(2)).for_each(|w| un.join(w[0], w[1]));
        }
        let area: Vec<usize> = (0..s.tris.len()).map(|i| un.root(i)).collect();
        let lids: Vec<Lid> = raw.into_iter().map(|r| Lid { rim: area[r.rim[0]], hole: area[r.hole[0]], tris: r.tris, edges: r.edges }).collect();
        // Sacklöcher und Taschen führen nirgendwohin: ohne ihren Rand hängt ihr Inneres an nichts mehr
        let links: Vec<(usize, usize)> = lids.iter().map(|l| (l.rim, l.hole)).collect();
        let keep: Vec<bool> = (0..links.len()).map(|i| reach(&links, &[i], &[links[i].0]).contains(&links[i].1)).collect();
        // Die Ränder dieser Sacklöcher trennen dann nichts: ihre Gebiete vereinigen
        let mut join: HashMap<usize, usize> = HashMap::new();
        let mut un = Union((0..s.tris.len()).collect());
        for (l, _) in lids.iter().zip(&keep).filter(|(_, k)| !**k) {
            un.join(l.rim, l.hole);
        }
        for a in &area {
            join.entry(*a).or_insert_with(|| un.root(*a));
        }
        let area = area.iter().map(|a| join[a]).collect();
        let lids = lids.into_iter().zip(keep).filter(|(_, k)| *k).map(|(l, _)| Lid { rim: join[&l.rim], hole: join[&l.hole], ..l }).collect();
        Ok(Part { s, lids, area })
    }

    /// Bauteil samt allen Deckeln, zum Anzeigen und Anklicken. Keine geschlossene Oberfläche mehr.
    pub fn with_lids(&self) -> Surface {
        let mut s = self.s.clone();
        for (i, l) in self.lids.iter().enumerate() {
            s.tris.extend(&l.tris);
            s.tag.extend(l.tris.iter().map(|_| LID + i as i32));
        }
        s
    }

    pub fn lids(&self) -> usize {
        self.lids.len()
    }

    fn find(&self, tag: i32) -> Result<usize> {
        let i = tag - LID;
        if i >= 0 && (i as usize) < self.lids.len() {
            return Ok(i as usize);
        }
        Err(CfdError::Input(format!("Fläche {tag} ist keine Öffnung des Bauteils")))
    }

    /// Luftraum zwischen den Öffnungen `open`; `closed` wird verschlossen und zählt als Wand
    pub fn room(&self, open: &[i32], closed: &[i32]) -> Result<Surface> {
        let open = open.iter().map(|t| self.find(*t)).collect::<Result<Vec<_>>>()?;
        let mut used = open.clone();
        used.extend(closed.iter().map(|t| self.find(*t)).collect::<Result<Vec<_>>>()?);
        let Some(&first) = open.first() else {
            return Err(CfdError::Input("keine Öffnung gewählt".into()));
        };
        let links: Vec<(usize, usize)> = self.lids.iter().map(|l| (l.rim, l.hole)).collect();
        let sources: Vec<usize> = open.iter().map(|i| links[*i].1).collect();
        let sinks: Vec<usize> = open.iter().map(|i| links[*i].0).collect();
        let air = reach(&links, &used, &[links[first].1]);
        if sinks.iter().any(|s| air.contains(s)) {
            return Err(self.leak(&links, &used, &sources, &sinks));
        }
        if let Some(i) = sources.iter().position(|s| !air.contains(s)) {
            let c = self.center(open[i]);
            return Err(CfdError::Geometry(format!(
                "zwischen den Öffnungen gibt es keinen Weg: die bei ({:.1}, {:.1}, {:.1}) mm hängt nicht mit der ersten zusammen",
                c[0], c[1], c[2]
            )));
        }
        let mut raw: Vec<([usize; 3], i32)> = Vec::new();
        for (i, t) in self.s.tris.iter().enumerate().filter(|(i, _)| air.contains(&self.area[*i])) {
            raw.push((*t, self.s.tag[i]));
        }
        for (i, l) in self.lids.iter().enumerate().filter(|(i, _)| used.contains(i)) {
            // ein Deckel im Innern (Blende, Bohrung ins Leere) gehört nicht zum Rand des Raums
            if air.contains(&l.rim) && air.contains(&l.hole) {
                return Err(CfdError::Geometry(format!("die Öffnung {} liegt mitten im Luftraum", LID + i as i32)));
            }
            if air.contains(&l.hole) || air.contains(&l.rim) {
                raw.extend(l.tris.iter().map(|t| (*t, LID + i as i32)));
            }
        }
        let room = Surface::from_indexed(&self.s.points, &raw);
        room.check_closed()?;
        // frei im Kanal stehende Körper gehören als Wand dazu
        let mut islands: Vec<([usize; 3], i32)> = Vec::new();
        for g in self.s.groups() {
            let touches = g.iter().any(|i| air.contains(&self.area[*i]));
            if !touches && self.s.group_volume(&g) > 0.0 && room.inside(self.s.points[self.s.tris[g[0]][0]]) {
                islands.extend(g.iter().map(|i| (self.s.tris[*i], self.s.tag[*i])));
            }
        }
        if islands.is_empty() {
            return Ok(room);
        }
        raw.extend(islands);
        let room = Surface::from_indexed(&self.s.points, &raw);
        room.check_closed()?;
        Ok(room)
    }

    fn center(&self, lid: usize) -> P {
        let e = &self.lids[lid].edges;
        e.iter().fold([0.0; 3], |c, (a, b)| [0, 1, 2].map(|k| c[k] + (self.s.points[*a][k] + self.s.points[*b][k]) / (2 * e.len()) as f64))
    }

    /// Welche Öffnungen fehlen? Kleinster Satz, der innen von außen trennt, so nah am Außenraum wie möglich.
    fn leak(&self, links: &[(usize, usize)], used: &[usize], sources: &[usize], sinks: &[usize]) -> CfdError {
        // jede offene Öffnung lässt höchstens einen Weg durch (größter Fluss = kleinster Schnitt)
        let mut flow = vec![0i32; links.len()];
        let walk = |flow: &[i32], from: &[usize], back: bool| -> HashMap<usize, Option<usize>> {
            let mut seen: HashMap<usize, Option<usize>> = from.iter().map(|n| (*n, None)).collect();
            let mut todo: VecDeque<usize> = from.iter().copied().collect();
            while let Some(n) = todo.pop_front() {
                for (i, &(a, b)) in links.iter().enumerate().filter(|(i, _)| !used.contains(i)) {
                    let (to, along) = if a == n { (b, 1) } else if b == n { (a, -1) } else { continue };
                    if flow[i] * if back { -along } else { along } < 1 && !seen.contains_key(&to) {
                        seen.insert(to, Some(i));
                        todo.push_back(to);
                    }
                }
            }
            seen
        };
        if sources.iter().any(|s| sinks.contains(s)) {
            // Weg nach außen ohne ebenen Rand: über die Dreiecke suchen
            let p = self.way_out(used).unwrap_or([0.0; 3]);
            return CfdError::Leak {
                text: format!("das Bauteil ist undicht, der Weg nach außen führt etwa bei ({:.1}, {:.1}, {:.1}) mm vorbei. Dort gibt es keinen ebenen Rand für einen Deckel", p[0], p[1], p[2]),
                lids: vec![],
                at: Some(p),
            };
        }
        while let Some((end, seen)) = { let s = walk(&flow, sources, false); sinks.iter().find(|t| s.contains_key(t)).map(|t| (*t, s)) } {
            let mut n = end;
            while let Some(Some(i)) = seen.get(&n) {
                let (a, b) = links[*i];
                if b == n { flow[*i] += 1; n = a } else { flow[*i] -= 1; n = b }
            }
        }
        let out = walk(&flow, sinks, true);
        let lids: Vec<i32> = links
            .iter()
            .enumerate()
            .filter(|(i, (a, b))| !used.contains(i) && out.contains_key(a) != out.contains_key(b))
            .map(|(i, _)| LID + i as i32)
            .collect();
        let at = lids.first().map(|t| self.center((*t - LID) as usize));
        let p = at.unwrap_or([0.0; 3]);
        let n = lids.len();
        let what = if n == 1 { "eine weitere Öffnung ist noch offen".to_string() } else { format!("{n} weitere Öffnungen sind noch offen") };
        CfdError::Leak { text: format!("{what}, die Luft entweicht bei ({:.1}, {:.1}, {:.1}) mm. Als Ein- oder Auslass festlegen oder verschließen", p[0], p[1], p[2]), lids, at }
    }

    /// Mitte des kürzesten Wegs auf der Oberfläche von innen nach außen
    fn way_out(&self, used: &[usize]) -> Option<P> {
        let barrier: HashSet<Edge> = used.iter().flat_map(|i| self.lids[*i].edges.iter().copied()).collect();
        let mut sides: HashMap<Edge, Vec<usize>> = HashMap::new();
        for (i, t) in self.s.tris.iter().enumerate() {
            (0..3).for_each(|k| sides.entry(key(t[k], t[(k + 1) % 3])).or_default().push(i));
        }
        // Seiten des ersten Deckels: der Ring liegt in seiner Ebene
        let l = &self.lids[*used.first()?];
        let n = self.s.normal(l.tris[0]);
        let (rim, hole): (Vec<usize>, Vec<usize>) = l.edges.iter().flat_map(|e| sides[e].iter().copied()).partition(|t| dot(self.s.normal(self.s.tris[*t]), n) > 1.0 - 1e-6);
        let goal: HashSet<usize> = rim.into_iter().collect();
        let mut from: HashMap<usize, usize> = hole.iter().map(|t| (*t, *t)).collect();
        let mut todo: VecDeque<usize> = hole.into();
        while let Some(t) = todo.pop_front() {
            if goal.contains(&t) {
                let mut path = vec![t];
                while from[path.last()?] != *path.last()? {
                    path.push(from[path.last()?]);
                }
                let c = self.s.corners(path[path.len() / 2]);
                return Some([0, 1, 2].map(|k| (c[0][k] + c[1][k] + c[2][k]) / 3.0));
            }
            let q = self.s.tris[t];
            for e in (0..3).map(|k| key(q[k], q[(k + 1) % 3])).filter(|e| !barrier.contains(e)) {
                for &j in &sides[&e] {
                    if let std::collections::hash_map::Entry::Vacant(v) = from.entry(j) {
                        v.insert(t);
                        todo.push_back(j);
                    }
                }
            }
        }
        None
    }
}

/// Gebiete, die von `from` aus erreichbar sind, ohne die Öffnungen `shut` zu durchqueren
fn reach(links: &[(usize, usize)], shut: &[usize], from: &[usize]) -> BTreeSet<usize> {
    let mut seen: BTreeSet<usize> = from.iter().copied().collect();
    let mut next: HashMap<usize, Vec<usize>> = HashMap::new();
    for (_, &(a, b)) in links.iter().enumerate().filter(|(i, _)| !shut.contains(i)) {
        next.entry(a).or_default().push(b);
        next.entry(b).or_default().push(a);
    }
    let mut todo: Vec<usize> = from.to_vec();
    while let Some(n) = todo.pop() {
        for &m in next.get(&n).into_iter().flatten() {
            if seen.insert(m) {
                todo.push(m);
            }
        }
    }
    seen
}

/// Raum an einer ebenen Öffnung um `length` [mm] verlängern. Die Öffnung behält ihre Nummern, die neuen Wände bekommen
/// `tag`. Neben Symmetrieflächen (`mirror`) geht die Symmetrie weiter.
pub fn extend(s: &Surface, opening: &[i32], length: f64, tag: i32, mirror: &[i32]) -> Result<Surface> {
    let mine: Vec<usize> = (0..s.tris.len()).filter(|i| opening.contains(&s.tag[*i])).collect();
    let sum = mine.iter().fold([0.0; 3], |n, i| { let a = s.area_vec(*i); [0, 1, 2].map(|k| n[k] + a[k]) });
    let area: f64 = mine.iter().map(|i| norm(s.area_vec(*i))).sum();
    if mine.is_empty() || norm(sum) < 0.9999 * area {
        return Err(CfdError::Geometry("nur ebene Öffnungen lassen sich verlängern".into()));
    }
    let shift = sum.map(|x| x / norm(sum) * length);
    let mut points = s.points.clone();
    let mut moved: HashMap<usize, usize> = HashMap::new();
    let mut raw: Vec<([usize; 3], i32)> = (0..s.tris.len()).filter(|i| !opening.contains(&s.tag[*i])).map(|i| (s.tris[i], s.tag[i])).collect();
    let mut border: HashMap<Edge, (usize, usize, usize)> = HashMap::new();
    for i in &mine {
        let t = s.tris[*i].map(|p| {
            *moved.entry(p).or_insert_with(|| {
                points.push([0, 1, 2].map(|k| s.points[p][k] + shift[k]));
                points.len() - 1
            })
        });
        raw.push((t, s.tag[*i]));
        for k in 0..3 {
            let (a, b) = (s.tris[*i][k], s.tris[*i][(k + 1) % 3]);
            border.entry(key(a, b)).and_modify(|e| e.2 += 1).or_insert((a, b, 1));
        }
    }
    let mut border: Vec<(usize, usize, usize)> = border.into_values().filter(|e| e.2 == 1).collect();
    border.sort_unstable();
    let mirrored: HashMap<Edge, i32> = (0..s.tris.len())
        .filter(|i| mirror.contains(&s.tag[*i]))
        .flat_map(|i| (0..3).map(move |k| (key(s.tris[i][k], s.tris[i][(k + 1) % 3]), s.tag[i])))
        .collect();
    for &(a, b, _) in &border {
        // der neue Kanal darf nicht wieder in den Raum laufen
        for f in [0.02, 0.1, 0.3, 0.6, 1.0] {
            let p = [0, 1, 2].map(|k| 0.5 * (s.points[a][k] + s.points[b][k]) + f * shift[k]);
            if s.inside(p) {
                return Err(CfdError::Geometry("die Verlängerung des Auslasses würde das Teil selbst treffen – kürzer wählen oder abschalten".into()));
            }
        }
        let tag = mirrored.get(&key(a, b)).copied().unwrap_or(tag);
        raw.push(([a, b, moved[&b]], tag));
        raw.push(([a, moved[&b], moved[&a]], tag));
    }
    let r = Surface::from_indexed(&points, &raw);
    r.check_closed()?;
    Ok(r)
}

impl FlowCase {
    /// Oberfläche des Raums, in dem gerechnet wird, aus der Oberfläche der Datei. Bei Umströmung bleibt es das Bauteil.
    pub fn room(&self, file: &Surface) -> Result<Surface> {
        let mut room = match self.space {
            Space::Fluid if file.bodies > 1 => {
                return Err(CfdError::Geometry(format!("die STEP-Datei enthält {} Körper – bitte nur den durchströmten Raum als einen Körper exportieren", file.bodies)))
            }
            Space::Fluid => file.clone(),
            Space::Outside => return Ok(file.clone()),
            Space::Inside => {
                let part = Part::new(file)?;
                if part.lids() == 0 {
                    return Err(CfdError::Geometry("am Bauteil ist keine durchgehende Öffnung mit ebenem Rand zu finden".into()));
                }
                let mut open = Vec::new();
                for (tags, plane) in self.inlets.iter().map(|b| (&b.surfaces, &b.plane)).chain(self.outlets.iter().map(|b| (&b.surfaces, &b.plane))) {
                    match plane {
                        Some(p) if tags.is_empty() => open.extend(part.with_lids().in_plane(p.axis.index(), p.value).into_iter().filter(|t| *t >= LID)),
                        _ => open.extend(tags),
                    }
                }
                part.room(&open, &self.closed)?
            }
        };
        for (i, o) in self.outlets.iter().enumerate() {
            let times = o.extend.unwrap_or(0.0);
            if times == 0.0 {
                continue;
            }
            if !(times > 0.0 && times <= 50.0) {
                return Err(CfdError::Input(format!("Auslass „{}“: Verlängerung zwischen 0 und 50 Durchmessern angeben", o.name)));
            }
            let tags = match &o.plane {
                Some(p) if o.surfaces.is_empty() => room.in_plane(p.axis.index(), p.value),
                _ => o.surfaces.clone(),
            };
            let mirror: Vec<i32> = self.symmetries.iter().flat_map(|s| s.surfaces.iter().copied()).collect();
            let d_h = room.opening(&tags, &mirror).1;
            room = extend(&room, &tags, times * d_h, EXTENSION + i as i32, &mirror).map_err(|e| CfdError::Geometry(format!("Auslass „{}“: {e}", o.name)))?;
        }
        Ok(room)
    }

    /// Raum und geprüfter Fall aus der STEP-Datei; gekrümmte Flächen passend zur Zellgröße aufgelöst
    pub fn open(&self, step: &Path, progress: &Progress) -> Result<(Surface, Setup)> {
        let size = self.prepare(&self.load(step, None, progress)?)?.size;
        let surf = self.load(step, Some(size), progress)?;
        let setup = self.prepare(&surf)?;
        Ok((surf, setup))
    }

    /// STEP-Datei lesen und den Raum ableiten
    pub fn load(&self, step: &Path, size: Option<f64>, progress: &Progress) -> Result<Surface> {
        self.room(&Surface::from_step(step, size, progress)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rechteckrohr entlang x: außen 100×40×40, innen 30×30, wahlweise mit Loch in der Decke (Quader 10×10)
    fn tube(vent: bool) -> Surface {
        let mut raw: Vec<(i32, [P; 3])> = Vec::new();
        let mut quad = |tag: i32, q: [P; 4]| {
            raw.push((tag, [q[0], q[1], q[2]]));
            raw.push((tag, [q[0], q[2], q[3]]));
        };
        let sq = |r: f64| [[-r, -r], [r, -r], [r, r], [-r, r]];
        let (o, i) = (sq(20.0), sq(15.0));
        for k in 0..4 {
            let j = (k + 1) % 4;
            for (x, tag) in [(0.0, 1), (100.0, 2)] {
                quad(tag, [[x, o[k][0], o[k][1]], [x, o[j][0], o[j][1]], [x, i[j][0], i[j][1]], [x, i[k][0], i[k][1]]]);
            }
            for (r, tag) in [(&o, 3), (&i, 7)] {
                if vent && k == 2 {
                    // Decke mit Loch x 45…55, y −5…5
                    let z = r[0][1].abs();
                    let (a, b) = ([[0.0, -z], [100.0, -z], [100.0, z], [0.0, z]], [[45.0, -5.0], [55.0, -5.0], [55.0, 5.0], [45.0, 5.0]]);
                    for m in 0..4 {
                        let n = (m + 1) % 4;
                        quad(tag + 2, [[a[m][0], a[m][1], z], [a[n][0], a[n][1], z], [b[n][0], b[n][1], z], [b[m][0], b[m][1], z]]);
                    }
                } else {
                    quad(tag + k as i32, [[0.0, r[k][0], r[k][1]], [100.0, r[k][0], r[k][1]], [100.0, r[j][0], r[j][1]], [0.0, r[j][0], r[j][1]]]);
                }
            }
        }
        if vent {
            let b = [[45.0, -5.0], [55.0, -5.0], [55.0, 5.0], [45.0, 5.0]];
            for m in 0..4 {
                let n = (m + 1) % 4;
                quad(11 + m as i32, [[b[m][0], b[m][1], 15.0], [b[n][0], b[n][1], 15.0], [b[n][0], b[n][1], 20.0], [b[m][0], b[m][1], 20.0]]);
            }
        }
        Surface::weld(&raw)
    }

    #[test]
    fn rohr_wird_zum_luftraum() {
        let s = tube(false);
        assert!((s.volume() - 100.0 * (1600.0 - 900.0)).abs() < 1e-6, "{}", s.volume());
        let p = Part::new(&s).unwrap();
        assert_eq!(p.lids(), 2);
        let r = p.room(&[LID, LID + 1], &[]).unwrap();
        assert!((r.volume() - 90_000.0).abs() < 1e-6);
        assert_eq!(r.tags(), [7, 8, 9, 10, LID, LID + 1]);
        // Deckel zeigen nach außen
        assert_eq!(r.faces().iter().filter(|f| f.tag >= LID).map(|f| f.normal.unwrap()[0]).collect::<Vec<_>>(), [-1.0, 1.0]);
        assert!(p.room(&[3], &[]).unwrap_err().to_string().contains("keine Öffnung"));
    }

    #[test]
    fn leck_wird_gezeigt() {
        let s = tube(true);
        let p = Part::new(&s).unwrap();
        // zwei Enden, das Loch hat innen und außen einen Rand
        assert_eq!(p.lids(), 4);
        let CfdError::Leak { lids, at, .. } = p.room(&[LID, LID + 1], &[]).unwrap_err() else { panic!() };
        assert_eq!(lids.len(), 1);
        // gemeint ist der äußere Rand, den man sieht
        let at = at.unwrap();
        assert!((at[0] - 50.0).abs() < 1e-6 && (at[2] - 20.0).abs() < 1e-6, "{at:?}");
        let r = p.room(&[LID, LID + 1], &lids).unwrap();
        assert!((r.volume() - 90_500.0).abs() < 1e-6);
        // drei Öffnungen: das Loch ist selbst ein Auslass
        assert!((p.room(&[LID, LID + 1, lids[0]], &[]).unwrap().volume() - 90_500.0).abs() < 1e-6);
    }

    #[test]
    fn koerper_im_kanal_ist_wand() {
        let mut s = tube(false);
        let mut b = Surface::block([10.0, 10.0, 10.0]);
        b.points.iter_mut().for_each(|p| *p = [p[0] + 40.0, p[1] - 5.0, p[2] - 5.0]);
        let n = s.points.len();
        s.points.extend(&b.points);
        s.tris.extend(b.tris.iter().map(|t| t.map(|i| i + n)));
        s.tag.extend(b.tag.iter().map(|t| t + 20));
        let r = Part::new(&s).unwrap().room(&[LID, LID + 1], &[]).unwrap();
        assert!((r.volume() - 89_000.0).abs() < 1e-6, "{}", r.volume());
        assert!(!r.inside([45.0, 0.0, 0.0]) && r.inside([20.0, 0.0, 0.0]));
    }

    #[test]
    fn auslass_verlaengern() {
        let s = Surface::block([40.0, 20.0, 10.0]);
        let r = extend(&s, &[2], 100.0, EXTENSION, &[]).unwrap();
        assert!((r.volume() - 28_000.0).abs() < 1e-6 && r.in_plane(0, 140.0) == [2]);
        assert_eq!(r.faces().iter().find(|f| f.tag == EXTENSION).map(|f| f.area.round()), Some(6000.0));
        // Haken: die Verlängerung des kurzen Arms (20 mm Luft davor) trifft die Säule gegenüber
        let u = [[0.0, 0.0], [50.0, 0.0], [50.0, 40.0], [40.0, 40.0], [40.0, 10.0], [10.0, 10.0], [10.0, 20.0], [20.0, 20.0], [20.0, 30.0], [0.0, 30.0]];
        let s = Surface::prism(&u, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10], 10.0, [11, 12]);
        assert!(extend(&s, &[8], 10.0, EXTENSION, &[]).is_ok());
        assert!(extend(&s, &[8], 25.0, EXTENSION, &[]).unwrap_err().to_string().contains("treffen"));
        // Symmetrie geht neben der Verlängerung weiter
        assert_eq!(extend(&s, &[8], 10.0, EXTENSION, &[11]).unwrap().tags(), [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, EXTENSION]);
    }
}
