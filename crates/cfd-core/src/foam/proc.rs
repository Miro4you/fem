//! Programme starten: Ausgabe in eine Protokolldatei und Zeile für Zeile an den Aufrufer, Abbrechen beendet auch
//! alle Teilprozesse (parallele Rechnung).

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use super::Foam;
use crate::{io_err, CfdError, Progress, Result};

/// Startet `name` im Fallordner. Fehler enthalten die eigentliche Meldung aus dem Protokoll.
pub fn run(foam: &Foam, case: &Path, name: &str, args: &[&str], progress: &Progress, on_line: impl FnMut(&str)) -> Result<()> {
    let mut cmd = foam.command(name)?;
    cmd.args(args);
    // die Auswertung läuft mit demselben Programm, soll aber das Protokoll der Rechnung nicht überschreiben
    let log = if args.contains(&"-postProcess") { "auswertung" } else { name };
    exec(cmd, case, name, log, progress, on_line)
}

/// wie `run`, auf mehreren Kernen
pub fn run_parallel(foam: &Foam, case: &Path, name: &str, cores: usize, progress: &Progress, on_line: impl FnMut(&str)) -> Result<()> {
    let mut cmd = foam.command("mpirun")?;
    let exe = foam.program(name).ok_or_else(|| CfdError::Foam(format!("Programm {name} fehlt")))?;
    cmd.arg("-np").arg(cores.to_string());
    // mpirun stellt seinen eigenen Bibliotheksordner voran; liegt dort ein zweites OpenFOAM, würde dessen Bibliothek
    // geladen. Deshalb den Pfad erst im gestarteten Prozess setzen.
    if let Some(p) = foam.env.get("LD_LIBRARY_PATH") {
        cmd.arg("env").arg(format!("LD_LIBRARY_PATH={p}"));
    }
    cmd.arg(exe).arg("-parallel");
    exec(cmd, case, name, name, progress, on_line)
}

fn exec(mut cmd: Command, case: &Path, name: &str, log: &str, progress: &Progress, mut on_line: impl FnMut(&str)) -> Result<()> {
    progress.check().map_err(|_| CfdError::Cancelled)?;
    let log_path = case.join(format!("log.{log}"));
    let mut log = std::io::BufWriter::new(std::fs::File::create(&log_path).map_err(io_err(&log_path))?);
    #[cfg(unix)]
    {
        // eigene Prozessgruppe, damit Abbrechen auch die von mpirun gestarteten Prozesse trifft
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd
        .current_dir(case)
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
            stop(&mut child);
            return Err(CfdError::Cancelled);
        }
    }
    let status = child.wait().map_err(|e| CfdError::Foam(format!("{name}: {e}")))?;
    let _ = log.flush();
    if status.success() && fatal.is_empty() {
        return Ok(());
    }
    let what = if fatal.is_empty() { format!("abgebrochen ({status})") } else { fatal.join("\n  ") };
    Err(CfdError::Foam(format!("{name}: {what}\nProtokoll: {}", log_path.display())))
}

fn stop(child: &mut Child) {
    #[cfg(unix)]
    // SAFETY: kill auf die eigene, gerade gestartete Prozessgruppe
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}
