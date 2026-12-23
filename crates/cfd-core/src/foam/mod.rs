//! Anbindung an OpenFOAM (Variante openfoam.com). Alle Programme laufen als eigene Prozesse.

pub mod docker;
pub mod find;
pub mod log;
pub mod proc;
pub mod read;
pub mod write;

pub use find::Foam;
