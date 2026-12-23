//! Netzstudie: dieselbe Rechnung auf drei Netzen. Zeigt, wie stark das Ergebnis noch vom Netz abhängt.

use std::path::Path;

use serde::Serialize;

use crate::foam::{write, Foam};
use crate::run::{clean_dir, solve, FlowResult, Watch};
use crate::{io_err, CfdError, FlowCase, Progress, Result, Surface};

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

/// `surface` liefert die Oberfläche passend zur Zellgröße (gekrümmte Flächen werden feiner aufgelöst)
pub fn study(
    foam: &Foam,
    case: &FlowCase,
    surface: &mut dyn FnMut(f64) -> Result<Surface>,
    middle: f64,
    dir: &Path,
    progress: &Progress,
    watch: Watch,
) -> Result<Study> {
    // erst alle drei Netze prüfen, damit ein zu feines nicht erst nach einer Stunde auffällt
    let mut plan = Vec::new();
    for (name, size) in [("grob", middle * STEP), ("mittel", middle), ("fein", middle / STEP)] {
        let surf = surface(size)?;
        let mut c = case.clone();
        c.mesh.size = Some(size);
        let setup = c.prepare(&surf).map_err(|e| CfdError::Input(format!("Netz „{name}“: {e}")))?;
        plan.push((name, size, surf, setup));
    }
    clean_dir(dir)?;
    std::fs::write(dir.join(write::MARKER), "").map_err(io_err(dir))?;
    let mut runs = Vec::new();
    for (i, (name, size, surf, setup)) in plan.iter().enumerate() {
        let part = progress.part(&format!("Netz {} von 3 ({name}): ", i + 1), i as f64 / 3.0, 1.0 / 3.0);
        runs.push((*size, solve(foam, setup, surf, &dir.join(name), &part, watch)?));
    }
    let col = |f: &dyn Fn(&FlowResult) -> f64| [f(&runs[0].1), f(&runs[1].1), f(&runs[2].1)];
    let swing = col(&|r| if r.log.converged { 0.0 } else { r.dp_swing });
    let s = Study {
        dp_static: estimate(col(&|r| r.dp_static), swing, STEP),
        dp_total: estimate(col(&|r| r.dp_total), swing, STEP),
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
