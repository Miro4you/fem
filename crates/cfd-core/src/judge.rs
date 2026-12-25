//! Beurteilung: Kann man dem Ergebnis trauen?

use serde::Serialize;

use crate::case::{BoundaryKind, Setup};
use crate::run::FlowResult;
use crate::wind::Ground;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Ok,
    Hint,
    Bad,
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub level: Level,
    pub topic: &'static str,
    pub text: String,
}

pub fn judge(s: &Setup, r: &FlowResult) -> Vec<Finding> {
    let mut f = Vec::new();
    let mut add = |level, topic, text: String| f.push(Finding { level, topic, text });

    let (swing, what) = match &r.forces {
        Some(f) => (100.0 * f.swing / f.drag.abs().max(1e-12), "der Widerstand"),
        None => (100.0 * r.dp_swing / r.dp_static.abs().max(1e-12), "der Druckverlust"),
    };
    match (r.log.converged, swing) {
        (true, _) => add(Level::Ok, "Konvergenz", format!("erreicht nach {} Iterationen", r.log.iteration)),
        (false, x) if x < 1.0 => add(Level::Ok, "Konvergenz", format!("Residuen nicht ganz erreicht, {what} steht aber (±{x:.1} %)")),
        (false, x) if x < 5.0 => add(Level::Hint, "Konvergenz", format!("{what} schwankt um ±{x:.1} % – Mittelwert angegeben")),
        (false, x) => add(Level::Bad, "Konvergenz", format!("nicht erreicht, {what} schwankt um ±{x:.0} % – mehr Iterationen oder anderes Netz")),
    }

    let m = 100.0 * r.mass_error;
    let lv = if m < 0.1 { Level::Ok } else if m < 1.0 { Level::Hint } else { Level::Bad };
    add(lv, "Massenbilanz", format!("Abweichung {m:.2} %"));

    for o in r.openings.iter().filter(|o| o.backflow > 0.001) {
        let b = 100.0 * o.backflow;
        let lv = if b < 1.0 { Level::Hint } else { Level::Bad };
        add(lv, "Rückströmung", format!("an „{}“ strömen {b:.1} % zurück in den Raum – {}", o.label, if s.tunnel.is_some() { "der Nachlauf reicht bis ans Kanalende" } else { "Kanal dort verlängern" }));
    }
    if s.boundaries.iter().any(|b| matches!(b.kind, BoundaryKind::Slip)) {
        add(Level::Ok, "Auslass", "um ein reibungsfreies Stück verlängert, damit nichts zurückströmt. Der Druckverlust gilt bis zu dessen Ende".into());
    }
    if let Some(t) = &s.tunnel {
        let b = 100.0 * t.frontal / t.section();
        add(if b > 5.0 { Level::Hint } else { Level::Ok }, "Windkanal", format!("das Teil versperrt {b:.1} % des Querschnitts (bis 5 % üblich)"));
        if t.ground != Ground::None && t.gap > 0.0 && t.gap < 4.0 * s.size {
            add(Level::Hint, "Bodenabstand", format!("nur {:.1} Zellen zwischen Teil und Boden – dort feiner vernetzen", t.gap / s.size));
        }
        if t.ground != Ground::None && t.gap <= 0.0 {
            add(Level::Ok, "Auftrieb", "das Teil steht auf dem Boden, für seine Unterseite ist Umgebungsdruck angenommen".into());
        }
        if t.curved && s.turbulent && s.reynolds < 5e5 {
            add(Level::Hint, "Ablösung", format!("Re = {:.1e} am gerundeten Teil: Wirklich löst die Strömung oft früher ab, als das Modell rechnet. Der Widerstand kann höher liegen", s.reynolds));
        }
        if !s.turbulent && s.reynolds > 50.0 {
            add(Level::Hint, "Nachlauf", format!("bei Re = {:.0} pendelt der Nachlauf meist, gerechnet wird ein stehender Zustand", s.reynolds));
        }
    }

    if let (true, Some([_, max, mean])) = (s.turbulent, r.y_plus) {
        let t = format!("Mittel {mean:.0}, größter Wert {max:.0}");
        match mean {
            y if y > 300.0 => add(Level::Bad, "Wandabstand y⁺", format!("{t} – über 300, Zellen an der Wand verkleinern")),
            y if y >= 30.0 => add(Level::Ok, "Wandabstand y⁺", format!("{t} – passend für Wandfunktionen (30–300)")),
            y if y > 5.0 => add(Level::Hint, "Wandabstand y⁺", format!("{t} – Übergangsbereich 5–30, hier ist die Wandreibung am ungenauesten")),
            _ => add(Level::Ok, "Wandabstand y⁺", format!("{t} – Grenzschicht aufgelöst")),
        }
    }

    if let (true, Some(target), Some([_, _, mean])) = (s.turbulent, s.y_plus, r.y_plus) {
        if !(0.5..=2.0).contains(&(mean / target)) {
            let why = if s.layers.is_none() { "die Zellen sind schon feiner als nötig" } else { "Wandschichten nicht überall entstanden oder Strömung anders als geschätzt" };
            add(Level::Hint, "Ziel für y⁺", format!("gewünscht {target:.0}, erreicht {mean:.0} im Mittel – {why}"));
        }
    }

    let q = &r.mesh;
    let t = format!("{} Zellen, größte Schiefwinkligkeit {:.0}°, Verzerrung {:.1}", q.cells, q.max_non_ortho, q.max_skewness);
    add(if q.failed > 0 || q.max_non_ortho > 70.0 { Level::Hint } else { Level::Ok }, "Netz", t);

    if (q.volume_ratio - 1.0).abs() > 0.02 {
        add(Level::Hint, "Geometrie", format!("das Netz bildet {:.1} % des {} ab – kleinere Zellen treffen Rundungen und Kanten besser", 100.0 * q.volume_ratio, if s.tunnel.is_some() { "Teils" } else { "CAD-Raums" }));
    }

    // Grenzen für durchströmte Kanäle
    let duct = s.tunnel.is_none();
    if duct && (2300.0..4000.0).contains(&s.reynolds) {
        add(Level::Hint, "Übergangsbereich", format!("Re = {:.0} liegt zwischen laminar und turbulent – beide Modelle vergleichen", s.reynolds));
    }
    if s.turbulent && s.reynolds < if duct { 2300.0 } else { 300.0 } {
        add(Level::Hint, "Modell", format!("turbulent gerechnet, Re = {:.0} spricht für laminar", s.reynolds));
    }
    if !s.turbulent && s.reynolds >= if duct { 4000.0 } else { 1e4 } {
        add(Level::Bad, "Modell", format!("laminar gerechnet, Re = {:.0} spricht für turbulent", s.reynolds));
    }
    if let (Some(c), Some(u)) = (s.fluid.sound_speed, r.u_max) {
        if u > 0.3 * c {
            add(Level::Bad, "Gültigkeit", format!("{u:.0} m/s sind mehr als Mach 0,3 – die Dichte ist nicht mehr konstant, das Verfahren gilt hier nicht"));
        }
    }
    f
}
