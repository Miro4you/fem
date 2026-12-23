//! Programme starten: Ausgabe in eine Protokolldatei und Zeile für Zeile an den Aufrufer, Abbrechen beendet auch
//! alle Teilprozesse (parallele Rechnung).

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use super::Foam;
use crate::{io_err, CfdError, Progress, Result};

/// Startet `name` im Fallordner. Fehler enthalten die eigentliche Meldung aus dem Protokoll.
pub fn run(foam: &Foam, case: &Path, name: &str, args: &[&str], progress: &Progress, on_line: impl FnMut(&str)) -> Result<()> {
    // die Auswertung läuft mit demselben Programm, soll aber das Protokoll der Rechnung nicht überschreiben
    let log = if args.contains(&"-postProcess") { "auswertung" } else { name };
    let all: Vec<String> = std::iter::once(&name).chain(args).map(|a| a.to_string()).collect();
    exec(foam, all, case, name, log, progress, on_line)
}

/// wie `run`, auf mehreren Kernen
pub fn run_parallel(foam: &Foam, case: &Path, name: &str, cores: usize, progress: &Progress, on_line: impl FnMut(&str)) -> Result<()> {
    let mut all = vec!["mpirun".to_string(), "-np".into(), cores.to_string()];
    // mpirun stellt seine eigenen Ordner voran; liegt dort ein zweites OpenFOAM, liefen dessen Programme oder
    // Bibliotheken. Deshalb beide Pfade erst im gestarteten Prozess setzen.
    all.push("env".into());
    all.extend(["PATH", "LD_LIBRARY_PATH"].iter().filter_map(|k| Some(format!("{k}={}", foam.env.get(*k)?))));
    all.extend([name.to_string(), "-parallel".into()]);
    exec(foam, all, case, name, name, progress, on_line)
}

fn exec(foam: &Foam, args: Vec<String>, case: &Path, name: &str, log: &str, progress: &Progress, mut on_line: impl FnMut(&str)) -> Result<()> {
    // Rest eines gewaltsam beendeten Laufs (Absturz, Neustart): Der Container würde sonst weiter in den Ordner schreiben
    let note = case.join(".container");
    if let Ok(old) = std::fs::read_to_string(&note) {
        super::docker::kill(&old);
    }
    let (mut cmd, container) = foam.command(case, &args)?;
    progress.check().map_err(|_| CfdError::Cancelled)?;
    let log_path = case.join(format!("log.{log}"));
    let mut log = std::io::BufWriter::new(std::fs::File::create(&log_path).map_err(io_err(&log_path))?);
    #[cfg(unix)]
    {
        // eigene Prozessgruppe, damit Abbrechen auch die von mpirun gestarteten Prozesse trifft
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(target_os = "linux")]
    // SAFETY: prctl ist nach fork erlaubt. Stirbt Projekt-FEM unerwartet, endet auch die Rechnung
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    if let Some(c) = &container {
        std::fs::write(&note, c).map_err(io_err(&note))?;
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| CfdError::Foam(format!("{name} konnte nicht gestartet werden: {e}")))?;
    let (tx, rx) = mpsc::channel::<String>();
    let streams: [Option<Box<dyn Read + Send>>; 2] =
        [child.stdout.take().map(|s| Box::new(s) as _), child.stderr.take().map(|s| Box::new(s) as _)];
    for s in streams.into_iter().flatten() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut r = BufReader::new(s);
            let mut buf = Vec::new();
            while matches!(r.read_until(b'\n', &mut buf), Ok(n) if n > 0) {
                if tx.send(String::from_utf8_lossy(&buf).trim_end().to_string()).is_err() {
                    break;
                }
                buf.clear();
            }
        });
    }
    drop(tx);
    let mut fatal: Vec<String> = Vec::new();
    let mut in_fatal = false;
    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(line) => {
                let _ = writeln!(log, "{line}");
                in_fatal |= line.contains("FOAM FATAL");
                if in_fatal && fatal.len() < 12 && !line.trim().is_empty() {
                    fatal.push(line.clone());
                }
                on_line(&line);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if progress.cancelled() {
            stop(&mut child, container.as_deref());
            let _ = std::fs::remove_file(&note);
            return Err(CfdError::Cancelled);
        }
    }
    let _ = std::fs::remove_file(&note);
    let status = child.wait().map_err(|e| CfdError::Foam(format!("{name}: {e}")))?;
    let _ = log.flush();
    if status.success() && fatal.is_empty() {
        return Ok(());
    }
    let what = if fatal.is_empty() { format!("abgebrochen ({status})") } else { fatal.join("\n  ") };
    Err(CfdError::Foam(format!("{name}: {what}\nProtokoll: {}", log_path.display())))
}

fn stop(child: &mut Child, container: Option<&str>) {
    if let Some(c) = container {
        super::docker::kill(c);
    }
    #[cfg(unix)]
    // SAFETY: kill auf die eigene, gerade gestartete Prozessgruppe
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}
