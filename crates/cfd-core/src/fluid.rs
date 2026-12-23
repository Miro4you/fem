//! Medien und Kennzahlen (Reynolds-Zahl, Turbulenz am Einlass, Wandabstand y⁺).

use serde::{Deserialize, Serialize};

use crate::{CfdError, Result};

/// Medium: Vorlage über `name` (luft, wasser, oel) oder eigene Werte
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FluidDef {
    pub name: String,
    /// Dichte ρ [kg/m³]
    pub density: Option<f64>,
    /// dynamische Viskosität μ [Pa·s]
    pub viscosity: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Fluid {
    pub name: String,
    pub density: f64,
    pub viscosity: f64,
    /// Schallgeschwindigkeit [m/s], falls bekannt (Warnung ab Mach 0,3)
    pub sound_speed: Option<f64>,
}

impl Fluid {
    /// kinematische Viskosität ν = μ/ρ [m²/s]
    pub fn nu(&self) -> f64 {
        self.viscosity / self.density
    }

    pub fn from_def(d: &FluidDef) -> Result<Fluid> {
        // Richtwerte bei 20 °C und 1 bar; Öl: Hydrauliköl ISO VG 46 grob bei 40 °C
        let preset = match d.name.to_lowercase().as_str() {
            "luft" | "air" => Some(("Luft (20 °C)", 1.204, 1.825e-5, Some(343.0))),
            "wasser" | "water" => Some(("Wasser (20 °C)", 998.2, 1.002e-3, Some(1482.0))),
            "oel" | "öl" | "oil" => Some(("Hydrauliköl (ca. ISO VG 46, 40 °C)", 860.0, 0.040, None)),
            _ => None,
        };
        let f = match (preset, d.density, d.viscosity) {
            (Some((name, rho, mu, c)), None, None) => Fluid { name: name.into(), density: rho, viscosity: mu, sound_speed: c },
            (p, rho, mu) => {
                let missing = |what: &str| CfdError::Input(format!("Medium „{}“ ist keine Vorlage (luft, wasser, oel) – {what} fehlt", d.name));
                Fluid {
                    name: d.name.clone(),
                    density: rho.or(p.map(|p| p.1)).ok_or_else(|| missing("density [kg/m³]"))?,
                    viscosity: mu.or(p.map(|p| p.2)).ok_or_else(|| missing("viscosity [Pa·s]"))?,
                    sound_speed: p.and_then(|p| p.3),
                }
            }
        };
        if !(f.density.is_finite() && f.density > 0.0 && f.viscosity.is_finite() && f.viscosity > 0.0) {
            return Err(CfdError::Input("Dichte und Viskosität müssen größer als 0 sein".into()));
        }
        Ok(f)
    }
}

/// Reynolds-Zahl; `d` in mm
pub fn reynolds(fluid: &Fluid, v: f64, d_mm: f64) -> f64 {
    v * d_mm * 1e-3 / fluid.nu()
}

/// Turbulenzwerte am Einlass aus Turbulenzgrad (0…1) und Längenmaß [mm] → (k [m²/s²], ω [1/s])
pub fn inlet_turbulence(v: f64, intensity: f64, length_mm: f64) -> (f64, f64) {
    let k = 1.5 * (v * intensity).powi(2);
    (k, k.sqrt() / (0.09f64.powf(0.25) * length_mm * 1e-3))
}

/// Überschlag: y⁺ der ersten Wandzelle (Zellmitte) in einem Kanal mit hydraulischem Durchmesser `d_mm`
pub fn y_plus_estimate(fluid: &Fluid, v: f64, d_mm: f64, cell_mm: f64) -> f64 {
    let re = reynolds(fluid, v, d_mm).max(1.0);
    // Darcy-Reibungszahl: laminar 64/Re, turbulent nach Blasius
    let f = if re < 2300.0 { 64.0 / re } else { 0.3164 / re.powf(0.25) };
    v * (f / 8.0).sqrt() * 0.5 * cell_mm * 1e-3 / fluid.nu()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kennzahlen_duct() {
        let luft = Fluid::from_def(&FluidDef { name: "luft".into(), density: None, viscosity: None }).unwrap();
        // Duct: 5 m/s, 100 mm → Re ≈ 33 000
        assert!((reynolds(&luft, 5.0, 100.0) - 33_000.0).abs() < 200.0);
        let (k, w) = inlet_turbulence(5.0, 0.05, 10.0);
        assert!((k - 0.09375).abs() < 1e-9 && (w - 55.9).abs() < 0.1, "{k} {w}");
        assert!((y_plus_estimate(&luft, 5.0, 100.0, 10.0) - 89.0).abs() < 3.0);
    }

    #[test]
    fn eigenes_medium_braucht_werte() {
        let d = |rho, mu| FluidDef { name: "Glykol".into(), density: rho, viscosity: mu };
        assert!(Fluid::from_def(&d(None, None)).is_err());
        assert!(Fluid::from_def(&d(Some(1110.0), Some(0.0))).is_err());
        assert!((Fluid::from_def(&d(Some(1110.0), Some(0.016))).unwrap().nu() - 1.441e-5).abs() < 1e-7);
    }
}
