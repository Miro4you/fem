//! Protokoll des Lösers mitlesen: Iteration, Residuen, Ende.

use std::collections::BTreeMap;

use serde::Serialize;

#[derive(Debug, Clone, Default, Serialize)]
pub struct SolverLog {
    pub iteration: usize,
    /// Residuen je Größe und Iteration (Ux, Uy, Uz, p, k, omega)
    pub residuals: BTreeMap<String, Vec<f64>>,
    /// Abbruchkriterium erreicht
    pub converged: bool,
    /// Zahlen sind entgleist (NaN, unendlich)
    pub diverged: bool,
    #[serde(skip)]
    seen: Vec<String>,
}

impl SolverLog {
    /// verarbeitet eine Zeile; wahr, wenn eine neue Iteration beginnt
    pub fn line(&mut self, l: &str) -> bool {
        if let Some(n) = l.strip_prefix("Time = ").and_then(|t| t.trim().trim_end_matches('s').parse().ok()) {
            self.iteration = n;
            self.seen.clear();
            return true;
        }
        if l.contains("SIMPLE solution converged") {
            self.converged = true;
        }
        // „smoothSolver:  Solving for Ux, Initial residual = 0.1, Final residual = …“
        if let Some(rest) = l.split_once("Solving for ").map(|x| x.1) {
            if let Some((name, r)) = rest.split_once(", Initial residual = ") {
                let v: f64 = r.split(',').next().and_then(|v| v.trim().parse().ok()).unwrap_or(f64::NAN);
                self.diverged |= !v.is_finite();
                // je Iteration zählt nur die erste Lösung (p wird mehrfach gelöst)
                if !self.seen.iter().any(|s| s == name) {
                    self.seen.push(name.to_string());
                    self.residuals.entry(name.to_string()).or_default().push(v);
                }
            }
        }
        false
    }

    /// auf die ersten `n` Iterationen kürzen (Fortsetzen ab einem gesicherten Stand)
    pub fn truncate(&mut self, n: usize) {
        self.residuals.values_mut().for_each(|v| v.truncate(n));
        self.iteration = n;
        self.converged = false;
        self.diverged = false;
    }

    pub fn last(&self, name: &str) -> Option<f64> {
        self.residuals.get(name)?.last().copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn residuen() {
        let mut s = SolverLog::default();
        for l in "Time = 7\nsmoothSolver:  Solving for Ux, Initial residual = 0.5, Final residual = 0.01, No Iterations 2\n\
                  GAMG:  Solving for p, Initial residual = 0.02, Final residual = 1e-4, No Iterations 3\n\
                  GAMG:  Solving for p, Initial residual = 0.003, Final residual = 1e-5, No Iterations 3\n\
                  SIMPLE solution converged in 7 iterations"
            .lines()
        {
            s.line(l);
        }
        assert_eq!((s.iteration, s.converged, s.diverged), (7, true, false));
        assert_eq!((s.last("p"), s.last("Ux")), (Some(0.02), Some(0.5)));
        s.line("GAMG:  Solving for k, Initial residual = nan, Final residual = nan");
        assert!(s.diverged);
    }
}
