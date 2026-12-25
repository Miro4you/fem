//! Druck und Wandreibung aus einer Strömungsrechnung auf das FEM-Netz übertragen.
//!
//! Beide Netze liegen auf derselben Bauteiloberfläche, haben aber nichts miteinander zu tun. Jeder Integrationspunkt des
//! FEM-Netzes bekommt die Last der nächstgelegenen Wandfläche der Strömung. Zählen darf nur eine Wandfläche, die auf
//! derselben Seite des Materials liegt: bei dünnen Wänden ist die Rückseite sonst genauso nah. Danach werden die
//! Gesamtkräfte beider Seiten verglichen.

use std::collections::HashMap;

use nalgebra::Vector3;
use rayon::prelude::*;
use serde::Serialize;

use crate::element::tri_integration_points;
use crate::{Face, Mesh};

type P = [f64; 3];
type V = Vector3<f64>;

/// Wandfläche der Strömung: ebenes Vieleck mit der Last, die dort auf das Bauteil wirkt
#[derive(Debug, Clone)]
pub struct Patch {
    /// Ecken, Umlaufsinn so, dass die Normale ins Bauteil zeigt
    pub corners: Vec<P>,
    /// Kraft auf das Bauteil je Fläche: Druck und Reibung [N/mm²]
    pub traction: P,
}

/// Belastete Wand einer Strömungsrechnung
#[derive(Debug, Clone, Default)]
pub struct FlowSurface {
    patches: Vec<Info>,
    index: Index,
    /// größte Kantenlänge der Wandflächen (Wurzel der Fläche)
    reach: f64,
}

#[derive(Debug, Clone)]
struct Info {
    center: V,
    /// Außennormale des Bauteils, zeigt in die Strömung
    normal: V,
    area: f64,
    size: f64,
    traction: V,
}

/// Dreiecke in einem Raster, für die Suche nach dem nächsten
#[derive(Debug, Clone, Default)]
struct Index {
    cell: f64,
    tris: Vec<([V; 3], V, u32)>,
    grid: HashMap<[i64; 3], Vec<u32>>,
}

/// Kraftvergleich zwischen Strömung und FEM
#[derive(Debug, Clone, Serialize)]
pub struct Check {
    /// Gesamtkraft der Strömung auf die Wandflächen, die am Bauteil anliegen [N]
    pub force_flow: P,
    /// im FEM angekommene Gesamtkraft [N]
    pub force: P,
    /// Summe der Beträge aller Teilkräfte [N]; bei Innendruck heben sich die Kräfte sonst gegenseitig auf
    pub gross_flow: f64,
    pub gross: f64,
    /// Anteil der Wandfläche der Strömung, der am Bauteil anliegt
    pub share: f64,
    /// belastete Oberfläche des Bauteils [mm²]
    pub area: f64,
    /// Kraftangriffspunkt, gewichtet mit dem Betrag der Last
    pub center: P,
    /// kleinster und größter Druck auf dem Bauteil [N/mm²]
    pub pressure: [f64; 2],
}

impl Check {
    /// Abweichung der Kräfte: Gesamtkraft und Summe der Beträge, die schlechtere zählt. Bei fast ausgeglichenen Lasten
    /// (gerades Rohr unter Innendruck) wäre die Gesamtkraft ein sinnloser Maßstab, dann zählt ein Zehntel der Beträge.
    pub fn deviation(&self) -> f64 {
        let d = (V::from(self.force) - V::from(self.force_flow)).norm();
        let scale = V::from(self.force_flow).norm().max(0.1 * self.gross_flow);
        if scale <= 0.0 {
            return 0.0;
        }
        (d / scale).max((self.gross - self.gross_flow).abs() / self.gross_flow)
    }
}

/// nächster Punkt eines Dreiecks (Ericson, Real-Time Collision Detection, 5.1.5)
fn closest(p: V, [a, b, c]: [V; 3]) -> V {
    let (ab, ac, ap) = (b - a, c - a, p - a);
    let (d1, d2) = (ab.dot(&ap), ac.dot(&ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = p - b;
    let (d3, d4) = (ab.dot(&bp), ac.dot(&bp));
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        return a + ab * (d1 / (d1 - d3));
    }
    let cp = p - c;
    let (d5, d6) = (ab.dot(&cp), ac.dot(&cp));
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        return a + ac * (d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        return b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)));
    }
    let s = va + vb + vc;
    a + ab * (vb / s) + ac * (vc / s)
}

impl Index {
    fn new(cell: f64, tris: Vec<([V; 3], V, u32)>) -> Index {
        let mut me = Index { cell, tris, grid: HashMap::new() };
        for (i, (t, _, _)) in me.tris.iter().enumerate() {
            let lo = t[0].inf(&t[1]).inf(&t[2]);
            let hi = t[0].sup(&t[1]).sup(&t[2]);
            for k in cells(lo, hi, cell) {
                me.grid.entry(k).or_default().push(i as u32);
            }
        }
        me
    }

    /// nächstes Dreieck auf derselben Seite des Materials: (Fläche, Abstand)
    fn nearest(&self, p: V, normal: V, reach: f64) -> Option<(usize, f64)> {
        // meist liegt die Fläche genau dort, dann genügen wenige Rasterzellen
        self.within(p, normal, 0.05 * reach).or_else(|| self.within(p, normal, reach))
    }

    fn within(&self, p: V, normal: V, reach: f64) -> Option<(usize, f64)> {
        let r = V::repeat(reach);
        let mut best: Option<(usize, f64)> = None;
        for k in cells(p - r, p + r, self.cell) {
            for i in self.grid.get(&k).into_iter().flatten() {
                let (t, n, owner) = &self.tris[*i as usize];
                // bis 60°: gerundete und vom Vernetzer abgeschrägte Kanten sollen noch passen
                if n.dot(&normal) < 0.5 {
                    continue;
                }
                let d = (closest(p, *t) - p).norm();
                if d <= best.map_or(reach, |b| b.1) {
                    best = Some((*owner as usize, d));
                }
            }
        }
        best
    }
}

fn cells(lo: V, hi: V, size: f64) -> impl Iterator<Item = [i64; 3]> {
    let k = |v: V| [0, 1, 2].map(|i| (v[i] / size).floor() as i64);
    let (a, b) = (k(lo), k(hi));
    (a[0]..=b[0]).flat_map(move |x| (a[1]..=b[1]).flat_map(move |y| (a[2]..=b[2]).map(move |z| [x, y, z])))
}

impl FlowSurface {
    pub fn new(patches: &[Patch]) -> FlowSurface {
        let mut info = Vec::with_capacity(patches.len());
        let mut tris = Vec::with_capacity(2 * patches.len());
        for p in patches {
            let c: Vec<V> = p.corners.iter().map(|x| V::from(*x)).collect();
            if c.len() < 3 {
                continue;
            }
            let m = c.iter().sum::<V>() / c.len() as f64;
            let around = |i: usize| [m, c[i], c[(i + 1) % c.len()]];
            let vector = |t: [V; 3]| 0.5 * (t[1] - t[0]).cross(&(t[2] - t[0]));
            let a: V = (0..c.len()).map(|i| vector(around(i))).sum();
            let area = a.norm();
            if !(area > 0.0) {
                continue;
            }
            let normal = -a / area;
            let center = (0..c.len()).map(|i| around(i).iter().sum::<V>() / 3.0 * vector(around(i)).norm()).sum::<V>()
                / (0..c.len()).map(|i| vector(around(i)).norm()).sum::<f64>();
            let id = info.len() as u32;
            if c.len() == 3 {
                tris.push(([c[0], c[1], c[2]], normal, id));
            } else {
                tris.extend((0..c.len()).map(|i| (around(i), normal, id)));
            }
            info.push(Info { center, normal, area, size: area.sqrt(), traction: V::from(p.traction) });
        }
        let reach = info.iter().map(|i| i.size).fold(0.0, f64::max);
        FlowSurface { index: Index::new(reach.max(1e-12), tris), patches: info, reach }
    }

    pub fn is_empty(&self) -> bool {
        self.patches.is_empty()
    }

    /// Gesamtkraft auf alle Wandflächen [N]
    pub fn force(&self) -> P {
        self.patches.iter().map(|p| p.traction * p.area).sum::<V>().into()
    }
}

/// Übertragene Last
pub struct Transfer {
    /// Kräfte an den Knoten [N], je belasteter Randfläche ihre Knoten
    pub nodal: Vec<(usize, P)>,
    /// belastete Randflächen mit der Fläche, auf der die Strömung wirkt [mm²]
    pub faces: Vec<(usize, f64)>,
    pub check: Check,
}

/// Last der Strömung auf die Randflächen `ids` übertragen
pub fn transfer(mesh: &Mesh, faces: &[Face], ids: &[usize], s: &FlowSurface) -> Transfer {
    let coords = |i: usize| -> Vec<P> { faces[i].nodes.iter().map(|n| mesh.nodes[*n]).collect() };
    // Oberfläche des Bauteils; gekrümmte Dreiecke in vier geteilt
    let tris: Vec<([V; 3], V, u32)> = ids
        .iter()
        .flat_map(|&i| {
            let c: Vec<V> = coords(i).into_iter().map(V::from).collect();
            let parts: &[[usize; 3]] = if c.len() == 6 { &[[0, 3, 5], [3, 1, 4], [5, 4, 2], [3, 4, 5]] } else { &[[0, 1, 2]] };
            parts.iter().map(move |q| q.map(|k| c[k])).collect::<Vec<_>>()
        })
        .map(|t| (t, (t[1] - t[0]).cross(&(t[2] - t[0])).normalize(), 0))
        .collect();
    let part = Index::new(s.reach.max(1e-12), tris);
    // Abstand jeder Wandfläche zum Bauteil; ohne: sie gehört nicht zu diesem Teil
    let gap: Vec<Option<f64>> = s.patches.par_iter().map(|p| part.nearest(p.center, p.normal, p.size).map(|x| x.1)).collect();

    struct Sum {
        nodal: Vec<(usize, P)>,
        force: V,
        gross: f64,
        area: f64,
        moment: V,
        pressure: [f64; 2],
    }
    let sums: Vec<Sum> = ids
        .par_iter()
        .map(|&i| {
            let c = coords(i);
            let long = (0..3).map(|k| (V::from(c[k]) - V::from(c[(k + 1) % 3])).norm()).fold(0.0, f64::max);
            // mindestens so fein abtasten, wie die Strömung aufgelöst ist
            let sub = local_size(s, &c).map_or(1, |h| ((long / h).ceil() as usize).clamp(1, 16));
            let mut sum = Sum { nodal: vec![], force: V::zeros(), gross: 0.0, area: 0.0, moment: V::zeros(), pressure: [f64::INFINITY, f64::NEG_INFINITY] };
            let mut at = vec![V::zeros(); c.len()];
            for q in tri_integration_points(&c, sub) {
                let da = q.nda.norm();
                let n = q.nda / da;
                let Some((w, d)) = s.index.nearest(q.x, n, s.reach) else { continue };
                let p = &s.patches[w];
                // Bohrungen und Rippen dicht hinter der Wand: dort liegt schon eine andere Fläche näher an der Strömung
                if gap[w].is_none_or(|g| d > g + 0.5 * p.size) {
                    continue;
                }
                let f = p.traction * da;
                q.n.iter().zip(&mut at).for_each(|(n, a)| *a += f * *n);
                sum.force += f;
                sum.gross += f.norm();
                sum.moment += q.x * f.norm();
                sum.area += da;
                let on = -p.traction.dot(&p.normal);
                sum.pressure = [sum.pressure[0].min(on), sum.pressure[1].max(on)];
            }
            if sum.area > 0.0 {
                sum.nodal = faces[i].nodes.iter().copied().zip(at.into_iter().map(P::from)).collect();
            }
            sum
        })
        .collect();

    let near = || s.patches.iter().zip(&gap).filter(|(_, g)| g.is_some()).map(|(p, _)| p);
    let gross: f64 = sums.iter().map(|x| x.gross).sum();
    let area: f64 = sums.iter().map(|x| x.area).sum();
    let check = Check {
        force_flow: near().map(|p| p.traction * p.area).sum::<V>().into(),
        force: sums.iter().map(|x| x.force).sum::<V>().into(),
        gross_flow: near().map(|p| p.traction.norm() * p.area).sum(),
        gross,
        share: near().map(|p| p.area).sum::<f64>() / s.patches.iter().map(|p| p.area).sum::<f64>().max(1e-300),
        area,
        center: if gross > 0.0 { (sums.iter().map(|x| x.moment).sum::<V>() / gross).into() } else { [0.0; 3] },
        pressure: if area > 0.0 { sums.iter().fold([f64::INFINITY, f64::NEG_INFINITY], |a, x| [a[0].min(x.pressure[0]), a[1].max(x.pressure[1])]) } else { [0.0; 2] },
    };
    let wet = ids.iter().zip(&sums).filter(|(_, x)| x.area > 0.0).map(|(i, x)| (*i, x.area)).collect();
    Transfer { faces: wet, nodal: sums.into_iter().flat_map(|x| x.nodal).collect(), check }
}

/// Größe der Wandflächen in der Nähe eines Dreiecks
fn local_size(s: &FlowSurface, c: &[P]) -> Option<f64> {
    let v: Vec<V> = c[..3].iter().map(|x| V::from(*x)).collect();
    let n = (v[1] - v[0]).cross(&(v[2] - v[0])).normalize();
    let m = (v[0] + v[1] + v[2]) / 3.0;
    [m, v[0], v[1], v[2]].into_iter().filter_map(|p| s.index.nearest(p, n, s.reach)).map(|(w, _)| s.patches[w].size).reduce(f64::min)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generate::box_mesh;
    use crate::Order;

    /// Wand eines Quaders `lo`–`hi` in n × n Vierecken je Seite; `inward`: Normale zeigt in den Quader (umströmt)
    fn walls(lo: P, hi: P, n: usize, inward: bool, traction: impl Fn(V, V) -> V) -> Vec<Patch> {
        let mut out = Vec::new();
        for axis in 0..3 {
            let (a, b) = ((axis + 1) % 3, (axis + 2) % 3);
            for high in [false, true] {
                for i in 0..n {
                    for j in 0..n {
                        let at = |i: usize, j: usize| {
                            let mut p = [0.0; 3];
                            p[axis] = if high { hi[axis] } else { lo[axis] };
                            p[a] = lo[a] + (hi[a] - lo[a]) * i as f64 / n as f64;
                            p[b] = lo[b] + (hi[b] - lo[b]) * j as f64 / n as f64;
                            p
                        };
                        // gegen den Uhrzeigersinn um +axis
                        let mut c = vec![at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)];
                        if high == inward {
                            c.reverse();
                        }
                        let m = c.iter().map(|p| V::from(*p)).sum::<V>() / 4.0;
                        let mut into = V::zeros();
                        into[axis] = if high == inward { -1.0 } else { 1.0 };
                        out.push(Patch { corners: c, traction: traction(m, into).into() });
                    }
                }
            }
        }
        out
    }

    fn all(mesh: &Mesh) -> (Vec<Face>, Vec<usize>) {
        let f = mesh.boundary_faces();
        let n = f.len();
        (f, (0..n).collect())
    }

    #[test]
    fn auftrieb_im_wasser() {
        // Wasserdruck p = c·(H − z) auf einen Quader: Auftrieb = c · Volumen, seitlich nichts
        let c = 1e-3;
        let load = walls([0.0; 3], [40.0, 30.0, 20.0], 23, true, |m, into| into * c * (50.0 - m.z));
        let s = FlowSurface::new(&load);
        assert!((s.force()[2] - c * 24_000.0).abs() < 1e-9, "{:?}", s.force());
        for (cells, order) in [([4, 3, 2], Order::Quadratic), ([20, 15, 10], Order::Linear)] {
            let mesh = box_mesh([40.0, 30.0, 20.0], cells, order).unwrap();
            let (f, ids) = all(&mesh);
            let Transfer { nodal, check: k, .. } = transfer(&mesh, &f, &ids, &s);
            assert!(k.deviation() < 0.01 && k.share > 0.999, "{k:?}");
            assert!((k.area - 5200.0).abs() < 1e-6, "{k:?}");
            let sum = nodal.iter().map(|x| V::from(x.1)).sum::<V>();
            assert!((sum - V::from(k.force)).norm() < 1e-9);
            assert!((sum - V::new(0.0, 0.0, 24.0)).norm() < 0.3, "{sum:?}");
        }
    }

    #[test]
    fn duenne_platte_nimmt_die_richtige_seite() {
        // 1 mm dick, Wandflächen der Strömung 5 mm groß: oben Sog, unten Druck
        let load = walls([0.0; 3], [100.0, 100.0, 1.0], 20, true, |_, into| if into.z.abs() < 0.5 { V::zeros() } else { V::new(0.0, 0.0, if into.z > 0.0 { 0.03 } else { 0.01 }) });
        let s = FlowSurface::new(&load);
        let mesh = box_mesh([100.0, 100.0, 1.0], [10, 10, 1], Order::Quadratic).unwrap();
        let (f, ids) = all(&mesh);
        let k = transfer(&mesh, &f, &ids, &s).check;
        assert!((k.force[2] - 400.0).abs() < 0.5, "{k:?}");
        assert!((k.pressure[0] + 0.01).abs() < 1e-12 && (k.pressure[1] - 0.03).abs() < 1e-12, "{k:?}");
    }

    #[test]
    fn nur_was_am_teil_anliegt() {
        // Luftraum 100³ mit Innendruck; das FEM-Teil ist eine Wandplatte darunter, ihre Unterseite bleibt frei
        let load = walls([0.0, 0.0, 2.0], [100.0, 100.0, 102.0], 10, false, |_, into| into * 0.02);
        let s = FlowSurface::new(&load);
        let mesh = box_mesh([100.0, 100.0, 2.0], [8, 8, 1], Order::Quadratic).unwrap();
        let (f, ids) = all(&mesh);
        let k = transfer(&mesh, &f, &ids, &s).check;
        assert!((V::from(k.force) - V::new(0.0, 0.0, -200.0)).norm() < 1e-6, "{k:?}");
        assert!((k.share - 1.0 / 6.0).abs() < 1e-9 && (k.area - 10_000.0).abs() < 1e-6, "{k:?}");
        // liegt das Teil woanders, kommt nichts an
        let far = walls([500.0; 3], [600.0; 3], 4, true, |_, n| n);
        let Transfer { nodal, check: k, .. } = transfer(&mesh, &f, &ids, &FlowSurface::new(&far));
        assert!(nodal.is_empty() && k.share == 0.0 && k.deviation() == 0.0);
    }
}
