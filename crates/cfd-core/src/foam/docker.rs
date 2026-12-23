//! OpenFOAM aus einem Docker-Image: für Rechner, auf denen es kein passendes Paket gibt (z. B. Arch, CachyOS).
//!
//! Es werden nur Images benutzt, die schon auf dem Rechner liegen; heruntergeladen wird nichts von selbst. Der
//! Container sieht nur den Fallordner, hat kein Netz und schreibt mit den Rechten des Benutzers.

use std::collections::HashMap;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Ort des Fallordners im Container (OpenFOAM verträgt keine Leerzeichen im Pfad, hier sind sie egal)
const CASE: &str = "/fall";

/// Images mit OpenFOAM: (Name, Version aus dem Namen), neueste zuerst
pub fn images() -> Result<Vec<String>, String> {
    let out = Command::new("docker")
        .args(["image", "ls", "--format", "{{.Repository}}:{{.Tag}}"])
        .stdin(Stdio::null())
        .output()
        .map_err(|_| "Docker ist nicht installiert".to_string())?;
    if !out.status.success() {
        let m = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Docker antwortet nicht: {}", m.lines().next().unwrap_or("").trim()));
    }
    Ok(pick(&String::from_utf8_lossy(&out.stdout)))
}

/// nur die Images des Herstellers (opencfd/openfoam-default, -run, -dev …)
fn pick(list: &str) -> Vec<String> {
    let mut v: Vec<(u32, String)> = list
        .lines()
        .map(str::trim)
        .filter(|l| l.trim_start_matches("docker.io/").starts_with("opencfd/openfoam") && !l.ends_with(":<none>"))
        .map(|l| {
            // „latest“ sagt nichts über die Version, kommt daher zuletzt
            let tag = l.rsplit(':').next().and_then(|t| t.trim_start_matches('v').parse().ok()).unwrap_or(0);
            (tag, l.to_string())
        })
        .collect();
    v.sort_by(|a, b| b.cmp(a));
    v.into_iter().map(|x| x.1).collect()
}

/// Umgebung von OpenFOAM im Image auslesen; `programs` müssen vorhanden sein
pub fn environment(image: &str, programs: &[&str]) -> Result<HashMap<String, String>, String> {
    // Startskript ohne Aufrufparameter laden (siehe `Foam::at`)
    let script = format!(
        "for f in /usr/lib/openfoam/*/etc/bashrc /opt/OpenFOAM/*/etc/bashrc /opt/openfoam*/etc/bashrc; do\n\
         [ -f \"$f\" ] && source \"$f\" >/dev/null 2>&1 && break\ndone\n\
         for p in {}; do command -v $p >/dev/null || printf 'FEHLT=%s\\0' $p; done\nenv -0",
        programs.join(" ")
    );
    let out = base(None)
        .args(["--entrypoint", "bash", image, "--noprofile", "--norc", "-c", &script])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("docker: {e}"))?;
    if !out.status.success() {
        return Err(format!("Container startet nicht: {}", String::from_utf8_lossy(&out.stderr).lines().next().unwrap_or("").trim()));
    }
    let env: HashMap<String, String> = String::from_utf8_lossy(&out.stdout)
        .split('\0')
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    match env.get("FEHLT") {
        Some(p) => Err(format!("Programm {p} fehlt im Image")),
        None => Ok(env),
    }
}

fn base(name: Option<&str>) -> Command {
    let mut c = Command::new("docker");
    c.args(["run", "--pull", "never", "--rm", "--init", "--network", "none", "-e", "HOME=/tmp"]);
    #[cfg(unix)]
    {
        // SAFETY: beide Aufrufe lesen nur die eigene Kennung
        let (u, g) = unsafe { (libc::getuid(), libc::getgid()) };
        c.args(["-u", &format!("{u}:{g}")]);
    }
    if let Some(n) = name {
        c.args(["--name", n]);
    }
    c
}

/// Befehl im Container; liefert zusätzlich dessen Namen, um ihn beenden zu können
pub fn command(image: &str, env: &HashMap<String, String>, case: &Path, args: &[String]) -> (Command, String) {
    static N: AtomicUsize = AtomicUsize::new(0);
    let name = format!("projekt-fem-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed));
    let mut c = base(Some(&name));
    // mpirun tauscht Daten über gemeinsamen Speicher aus; die 64 MB von Docker reichen dafür nicht
    c.args(["--shm-size", "1g", "--mount", &mount(case), "-w", CASE]);
    let mut keys: Vec<_> = env.keys().filter(|k| !["HOME", "PWD", "OLDPWD", "SHLVL", "_", "HOSTNAME"].contains(&k.as_str())).collect();
    keys.sort();
    for k in keys {
        c.arg("-e").arg(format!("{k}={}", env[k]));
    }
    // direkter Zugriff auf den Speicher anderer Prozesse ist im Container gesperrt
    c.args(["-e", "OMPI_MCA_btl_vader_single_copy_mechanism=none", "--entrypoint", "env", image]).args(args);
    (c, name)
}

/// `--mount` liest eine CSV-Zeile: Felder mit Komma oder Anführungszeichen müssen eingefasst werden
fn mount(case: &Path) -> String {
    format!("type=bind,\"src={}\",dst={CASE}", case.display().to_string().replace('"', "\"\""))
}

/// Der Container läuft weiter, wenn nur der Aufruf `docker run` beendet wird
pub fn kill(name: &str) {
    let _ = Command::new("docker").args(["kill", name]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passende_images() {
        let l = "nginx:latest\nopencfd/openfoam-default:latest\nopencfd/openfoam-run:2312\nopencfd/openfoam-default:2506\nfremd/openfoam:2512\nopencfd/openfoam-run:<none>";
        assert_eq!(pick(l), ["opencfd/openfoam-default:2506", "opencfd/openfoam-run:2312", "opencfd/openfoam-default:latest"]);
    }

    #[test]
    fn ordner_mit_sonderzeichen() {
        assert_eq!(mount(Path::new("/a b/c,d\"e")), "type=bind,\"src=/a b/c,d\"\"e\",dst=/fall");
    }
}
