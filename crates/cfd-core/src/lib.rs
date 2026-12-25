//! Strömung (CFD) für Projekt-FEM: stationär, inkompressibel, gerechnet mit OpenFOAM als externem Programm.
//!
//! Einheiten nach außen: Längen in mm (wie im CAD), Geschwindigkeit in m/s, Druck in Pa. OpenFOAM rechnet in Metern
//! und mit Druck geteilt durch Dichte – umgerechnet wird nur beim Schreiben (`foam::write`) und beim Lesen
//! (`foam::read`).

pub mod case;
pub mod field;
pub mod fluid;
pub mod foam;
pub mod jobs;
pub mod judge;
pub mod room;
pub mod run;
pub mod study;
pub mod surface;
pub mod validate;
pub mod wind;

pub use case::{FlowCase, Setup};
pub use fem_core::Progress;
pub use run::{solve, FlowResult};
pub use surface::Surface;

#[derive(Debug, thiserror::Error)]
pub enum CfdError {
    #[error("{0}")]
    Input(String),
    #[error("Geometrie: {0}")]
    Geometry(String),
    /// Bauteil undicht: Stelle [mm] und die Öffnungen, die noch fehlen
    #[error("Geometrie: {text}")]
    Leak { text: String, lids: Vec<i32>, at: Option<[f64; 3]> },
    #[error("OpenFOAM: {0}")]
    Foam(String),
    #[error("{path}: {msg}")]
    Io { path: String, msg: String },
    #[error("Abgebrochen")]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, CfdError>;

pub(crate) fn io_err(path: &std::path::Path) -> impl Fn(std::io::Error) -> CfdError + '_ {
    move |e| CfdError::Io { path: path.display().to_string(), msg: e.to_string() }
}
