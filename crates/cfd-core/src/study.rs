//! Netzstudie: dieselbe Rechnung auf drei Netzen. Zeigt, wie stark das Ergebnis noch vom Netz abhängt.

use std::path::Path;

use serde::Serialize;

use crate::foam::{write, Foam};
use crate::run::{clean_dir, lengthen, solve, FlowResult, Watch};
use crate::{io_err, CfdError, FlowCase, Progress, Result};

/// Zellgröße von Netz zu Netz (die Zellzahl steigt je Stufe auf etwa das 2,7-fache)
pub const STEP: f64 = 1.4;

/// Geschätzte Unsicherheit einer Größe
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Estimate {
    /// Wert auf dem feinsten Netz
    pub value: f64,
    /// ± Unsicherheit durch das Netz, dazu die Schwankung der Rechnung
    pub uncertainty: f64,
    /// Werte nähern sich gleichmäßig einem Endwert; sonst ist die Unsicherheit nur aus der Streuung geschätzt
    pub monotonic: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Study {
    /// grob, mittel, fein mit Zellgröße [mm]
    pub runs: Vec<(f64, FlowResult)>,
    pub dp_static: Estimate,
    pub dp_total: Estimate,
    /// Widerstand [N] bei Umströmung
    pub drag: Option<Estimate>,
}

/// Verfahren nach Roache (Grid Convergence Index, Sicherheitsfaktor 1,25 oder 3). `v` = grob, mittel, fein; `swing` = Schwankung
/// der drei Rechnungen selbst.
pub fn estimate(v: [f64; 3], swing: [f64; 3], step: f64) -> Estimate {
    let (d_coarse, d_fine) = (v[1] - v[0], v[2] - v[1]);
    let noise = swing.iter().fold(0.0f64, |a, &b| a.max(b));
    let ratio = d_fine / d_coarse;
    // Schwanken die Rechnungen stärker als der Unterschied der Netze, sagt der Verlauf nichts aus
    let monotonic = ratio > 0.0 && ratio < 1.0 && d_coarse.abs() > 2.0 * noise;
    let grid = if monotonic {
        // beobachtete Ordnung; mehr als 2 kann das Verfahren nicht, unter 0,5 wäre die Hochrechnung Zufall
        let seen = -ratio.ln() / step.ln();
        let p = seen.clamp(0.5, 2.0);
        // außerhalb der erwarteten Ordnung 1 bis 2 ist die Annäherung (auch eine schnelle) teils Zufall
        let safety = if (0.9..=2.2).contains(&seen) { 1.25 } else { 3.0 };
        safety * d_fine.abs() / (step.powf(p) - 1.0)
    } else {
        let (lo, hi) = (v[0].min(v[1]).min(v[2]), v[0].max(v[1]).max(v[2]));
        1.25 * (hi - lo)
    };
    Estimate { value: v[2], uncertainty: grid + swing[2], monotonic }
}

/// Drei Netze rechnen. Strömt am groben Netz etwas zum Auslass zurück, wird er verlängert und neu begonnen; `changed`
/// erfährt den geänderten Fall.
pub fn study(foam: &Foam, case: &mut FlowCase, step: &Path, dir: &Path, progress: &Progress, watch: Watch, changed: &dyn Fn(&FlowCase) -> Result<()>) -> Result<Study> {
    // erst alle drei Netze prüfen, damit ein zu feines nicht erst nach einer Stunde auffällt
    let plan = |case: &FlowCase| -> Result<Vec<_>> {
        let middle = case.prepare(&case.load(step, None, progress)?)?.size;
        [("grob", middle * STEP), ("mittel", middle), ("fein", middle / STEP)]
            .into_iter()
            .map(|(name, size)| {
                let surf = case.load(step, Some(size), progress)?;
                let mut c = case.clone();
                c.mesh.size = Some(size);
                let setup = c.prepare(&surf).map_err(|e| CfdError::Input(format!("Netz „{name}“: {e}")))?;
                Ok((name, size, surf, setup))
            })
            .collect()
    };
    let mut todo = plan(case)?;
    clean_dir(dir)?;
    std::fs::write(dir.join(write::MARKER), "").map_err(io_err(dir))?;
    let mut runs = Vec::new();
    let mut auto = Vec::new();
    while runs.len() < todo.len() {
        let i = runs.len();
        let (name, size, surf, setup) = &todo[i];
        let part = progress.part(&format!("Netz {} von 3 ({name}): ", i + 1), i as f64 / 3.0, 1.0 / 3.0);
        let r = solve(foam, setup, surf, &dir.join(name), &part, watch)?;
        let mut next = case.clone();
        if i == 0 && lengthen(&mut next, &r, &mut auto) {
            if let Ok(p) = plan(&next) {
                todo = p;
                *case = next;
                changed(case)?;
                continue;
            }
        }
        runs.push((*size, r));
    }
    let col = |f: &dyn Fn(&FlowResult) -> f64| [f(&runs[0].1), f(&runs[1].1), f(&runs[2].1)];
    let swing = col(&|r| if r.log.converged { 0.0 } else { r.dp_swing });
    let drag = |r: &FlowResult| r.forces.as_ref().map_or(0.0, |f| f.drag);
    let drag_swing = col(&|r| if r.log.converged { 0.0 } else { r.forces.as_ref().map_or(0.0, |f| f.swing) });
    let s = Study {
        dp_static: estimate(col(&|r| r.dp_static), swing, STEP),
        dp_total: estimate(col(&|r| r.dp_total), swing, STEP),
        drag: runs[0].1.forces.is_some().then(|| estimate(col(&drag), drag_swing, STEP)),
        runs,
    };
    let out = dir.join("netzstudie.json");
    let json = serde_json::to_string_pretty(&s).map_err(|e| CfdError::Input(e.to_string()))?;
    std::fs::write(&out, json).map_err(io_err(&out))?;
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsicherheit() {
        // Ordnung 2 mit Endwert 10: 10 + h²
        let h = [STEP * STEP, STEP, 1.0];
        let e = estimate(h.map(|h| 10.0 + h * h), [0.0; 3], STEP);
        assert!(e.monotonic && (e.uncertainty - 1.25).abs() < 1e-9, "{e:?}");
        // scheinbar perfekt: vorsichtiger rechnen
        let e = estimate([25.34, 24.59, 24.53], [0.0; 3], STEP);
        assert!(e.monotonic && (0.15..0.25).contains(&e.uncertainty), "{e:?}");
        // springt hin und her: Streuung statt Hochrechnung
        let e = estimate([10.0, 12.0, 11.0], [0.0; 3], STEP);
        assert!(!e.monotonic && (e.uncertainty - 2.5).abs() < 1e-9);
        // Unterschiede kleiner als die Schwankung der Rechnung
        assert!(!estimate([10.0, 10.2, 10.3], [0.5; 3], STEP).monotonic);
        // alle gleich
        assert_eq!(estimate([5.0; 3], [0.0; 3], STEP).uncertainty, 0.0);
    }
}
