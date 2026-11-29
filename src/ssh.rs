//! Le durcissement SSH (étape 21, D142, Q9): `ssh.hardened` dans dotbox.yml, appliqué par
//! dotbox sync. Un seul fichier, /etc/ssh/sshd_config.d/00-dotbox.conf, vérifié par sshd -t puis
//! sshd -T, et SSH relu (reload: les sessions ouvertes restent). Un filet, comme netplan try:
//! un minuteur systemd de 5 minutes remet SSH comme avant, sauf si `sudo dotbox ssh confirm` est
//! tapé depuis une nouvelle connexion, qui prouve que la clé entre. Dot Box ne crée aucune clé.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::Config;
use crate::out::say;
use crate::system;

/// Le fichier de Dot Box. 00: sshd garde la première valeur lue, et les VPS ont souvent un
/// 50-cloud-init.conf qui remet PasswordAuthentication yes.
pub const FILE: &str = "/etc/ssh/sshd_config.d/00-dotbox.conf";
const MAIN: &str = "/etc/ssh/sshd_config";
const DIR: &str = "/opt/dotbox/ssh";
/// Ce qu'il y avait avant le dernier changement, tant qu'il n'est pas confirmé (vide: pas de
/// fichier). Sa présence veut dire: un changement attend sudo dotbox ssh confirm.
const PREVIOUS: &str = "/opt/dotbox/ssh/previous.conf";
/// Écrit par le filet quand il a remis SSH comme avant.
const UNDONE: &str = "/opt/dotbox/ssh/undone";
const UNIT: &str = "dotbox-ssh-revert";
pub const MINUTES: u64 = 5;

#[derive(clap::Subcommand)]
pub enum Action {
    /// Keep the SSH hardening dotbox sync just applied, from a new SSH connection
    Confirm,
    /// Put SSH back as it was (run by the safety net after 5 minutes)
    #[command(hide = true)]
    Revert,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub hardened: bool,
    /// false: les tunnels (ssh -L) aussi fermés
    pub forwarding: bool,
}

impl Settings {
    pub fn of(cfg: &Config) -> Result<Settings, String> {
        let mut s = Settings {
            hardened: false,
            forwarding: true,
        };
        let Some(m) = cfg.section("ssh") else {
            return Ok(s);
        };
        if let Some(v) = m.get("hardened") {
            s.hardened = v.as_bool().ok_or("ssh.hardened: true or false")?;
        }
        if let Some(v) = m.get("forwarding") {
            s.forwarding = v.as_bool().ok_or("ssh.forwarding: true or false")?;
        }
        Ok(s)
    }

    /// Le fichier voulu, None sans durcissement.
    pub fn wanted(&self) -> Option<String> {
        self.hardened.then(|| conf(self.forwarding))
    }
}

pub fn conf(forwarding: bool) -> String {
    let mut t = String::from(
        "# Écrit par Dot Box (ssh.hardened dans /opt/dotbox/dotbox.yml, D142): dotbox sync le réécrit.
# Revenir en arrière: sudo dotbox config set ssh.hardened false, puis dotbox sync.
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin no
MaxAuthTries 3
LoginGraceTime 30
ClientAliveInterval 300
ClientAliveCountMax 2
X11Forwarding no
AllowAgentForwarding no
LogLevel VERBOSE
",
    );
    if !forwarding {
        t.push_str("AllowTcpForwarding no\n");
    }
    t
}

/// Les lignes du plan: (ce qui ne va pas, ce que sync en fera, pour mémoire seulement).
pub fn plan(
    wanted: Option<&str>,
    now: Option<&str>,
    waiting: bool,
    undone: bool,
) -> Vec<(String, String, bool)> {
    let again = format!("written, then {MINUTES} minutes to confirm");
    match (wanted, now) {
        (Some(w), Some(n)) if w == n => {
            if waiting {
                vec![(
                    format!(
                        "waiting for sudo dotbox ssh confirm from a new SSH connection, or SSH goes back as it was within {MINUTES} minutes"
                    ),
                    String::new(),
                    true,
                )]
            } else {
                Vec::new()
            }
        }
        (Some(_), _) if undone => vec![(
            format!(
                "the last SSH change was undone: no sudo dotbox ssh confirm within {MINUTES} minutes"
            ),
            again,
            false,
        )],
        (Some(_), None) => vec![(format!("{FILE} missing, ssh.hardened is on"), again, false)],
        (Some(_), Some(_)) => vec![(
            format!("{FILE} out of date (ssh.forwarding, or changed by hand)"),
            again,
            false,
        )],
        (None, Some(_)) => vec![(
            format!("{FILE} there, ssh.hardened is off"),
            "removed".into(),
            false,
        )],
        (None, None) => Vec::new(),
    }
}

fn read(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// Un changement attend sudo dotbox ssh confirm.
pub fn waiting() -> bool {
    std::path::Path::new(PREVIOUS).exists()
}

pub fn undone() -> bool {
    std::path::Path::new(UNDONE).exists()
}

/// Le plan de diff et sync pour SSH.
pub fn gaps(s: &Settings) -> Vec<(String, String, bool)> {
    plan(
        s.wanted().as_deref(),
        read(FILE).as_deref(),
        waiting(),
        undone(),
    )
}

/// Les lignes d'une clé dans authorized_keys (ni vides ni commentaires).
pub fn count_keys(text: &str) -> usize {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter(|l| {
            l.split_whitespace()
                .any(|w| w.starts_with("ssh-") || w.starts_with("ecdsa-") || w.starts_with("sk-"))
        })
        .count()
}

/// sshd_config lit-il le dossier sshd_config.d?
pub fn includes_dir(text: &str) -> bool {
    text.lines().any(|l| {
        let l = l.trim();
        l.get(..8)
            .is_some_and(|k| k.eq_ignore_ascii_case("include "))
            && l.contains("/etc/ssh/sshd_config.d/")
    })
}

fn home(user: &str) -> Result<String, String> {
    system::run("getent", &["passwd", user])?
        .split(':')
        .nth(5)
        .map(String::from)
        .filter(|h| !h.is_empty())
        .ok_or_else(|| format!("no home folder for {user}"))
}

/// Avant d'écrire quoi que ce soit: une clé pour l'utilisateur, l'utilisateur dans sudo (sans
/// connexion root, c'est le seul chemin vers root), et le dossier sshd_config.d lu par SSH.
fn preflight(user: &str) -> Result<(), String> {
    let keys = format!("{}/.ssh/authorized_keys", home(user)?);
    if count_keys(&read(&keys).unwrap_or_default()) == 0 {
        return Err(format!(
            "no SSH key for {user} in {keys}: from your computer, ssh-copy-id {user}@<server>, then try it, see Secure SSH in Post-installation"
        ));
    }
    if !system::user_groups(user)?.iter().any(|g| g == "sudo") {
        return Err(format!(
            "{user} is not in the sudo group: without root login, it is the only way to become root. sudo usermod -aG sudo {user}"
        ));
    }
    if !includes_dir(&read(MAIN).unwrap_or_default()) {
        return Err(format!(
            "{MAIN} does not read /etc/ssh/sshd_config.d/: {FILE} would change nothing"
        ));
    }
    Ok(())
}

/// Remet le fichier tel qu'il était (None: pas de fichier).
fn put_back(old: Option<&str>) -> Result<(), String> {
    match old {
        Some(t) => {
            system::write_if_changed(FILE, t, 0o644)?;
        }
        None => {
            if std::path::Path::new(FILE).exists() {
                std::fs::remove_file(FILE).map_err(|e| format!("cannot remove {FILE}: {e}"))?;
            }
        }
    }
    Ok(())
}

/// sshd -t puis sshd -T: le fichier est valable et gagne bien (rien d'autre ne remet le mot de
/// passe ou root).
fn verify(hardened: bool) -> Result<(), String> {
    system::run("sshd", &["-t"]).map_err(|e| format!("sshd -t refused it: {e}"))?;
    if hardened {
        let (password, root) = crate::doctor::parse_sshd(&system::run("sshd", &["-T"])?);
        if password || root {
            return Err(format!(
                "another file of /etc/ssh/sshd_config.d or {MAIN} wins over {FILE} (sshd -T still says {})",
                if password {
                    "passwordauthentication yes"
                } else {
                    "permitrootlogin yes"
                }
            ));
        }
    }
    Ok(())
}

fn reload() -> Result<(), String> {
    system::run("systemctl", &["reload", "ssh"]).map(|_| ())
}

fn stop_net() {
    let _ = system::run("systemctl", &["stop", &format!("{UNIT}.timer")]);
    let _ = system::run("systemctl", &["reset-failed", &format!("{UNIT}.service")]);
}

/// Le filet: un minuteur systemd qui lance dotbox ssh revert.
fn start_net() -> Result<(), String> {
    stop_net();
    let bin = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "/usr/local/bin/dotbox".into());
    system::run(
        "systemd-run",
        &[
            &format!("--unit={UNIT}"),
            &format!("--on-active={}", MINUTES * 60),
            "--timer-property=AccuracySec=1s",
            &bin,
            "ssh",
            "revert",
        ],
    )
    .map(|_| ())
}

/// dotbox sync: écrit ou retire le fichier, vérifie, relit SSH. Un durcissement écrit arme le
/// filet. Rend le résumé de l'étape.
pub fn apply(s: &Settings, user: &str) -> Result<String, String> {
    let wanted = s.wanted();
    let now = read(FILE);
    if wanted == now {
        return Ok("nothing to change".into());
    }
    if wanted.is_some() {
        preflight(user)?;
    }
    // ce qui était là avant: gardé jusqu'à la confirmation (pas écrasé par un second changement)
    if !waiting() {
        system::write_if_changed(PREVIOUS, now.as_deref().unwrap_or_default(), 0o600)?;
        let _ = std::fs::set_permissions(DIR, std::os::unix::fs::PermissionsExt::from_mode(0o700));
    }
    put_back(wanted.as_deref())?;
    if let Err(e) = verify(wanted.is_some()).and_then(|_| reload()) {
        put_back(now.as_deref())?;
        let _ = std::fs::remove_file(PREVIOUS);
        let _ = reload();
        return Err(format!("{e}: SSH is back as it was"));
    }
    let _ = std::fs::remove_file(UNDONE);
    match wanted {
        Some(_) => {
            say("write", FILE);
            say("reload", "ssh (open sessions stay open)");
            if let Err(e) = start_net() {
                // sans filet, on ne garde pas le changement
                put_back(now.as_deref())?;
                let _ = reload();
                let _ = std::fs::remove_file(PREVIOUS);
                return Err(format!(
                    "the safety net did not start ({e}): SSH is back as it was"
                ));
            }
            say(
                "next",
                &format!(
                    "open a NEW SSH connection and run sudo dotbox ssh confirm there, within {MINUTES} minutes"
                ),
            );
            Ok(format!(
                "hardened, {MINUTES} minutes to run sudo dotbox ssh confirm from a new connection"
            ))
        }
        None => {
            stop_net();
            let _ = std::fs::remove_file(PREVIOUS);
            say("remove", FILE);
            say("reload", "ssh");
            Ok("hardening removed, SSH reloaded".into())
        }
    }
}

/// /proc/<pid>/stat: le début du processus, en tops d'horloge depuis le démarrage (champ 22).
pub fn stat_start(text: &str) -> Option<u64> {
    let rest = &text[text.rfind(')')? + 1..];
    rest.split_whitespace().nth(19)?.parse().ok()
}

fn boot_time() -> Option<u64> {
    read("/proc/stat")?
        .lines()
        .find_map(|l| l.strip_prefix("btime "))
        .and_then(|t| t.trim().parse().ok())
}

/// Le moment où la connexion SSH en cours a été ouverte: le processus sshd le plus proche
/// parmi les parents (sshd-session sur Debian 13), en secondes depuis 1970.
fn session_started() -> Option<u64> {
    let ticks: u64 = system::run("getconf", &["CLK_TCK"])
        .ok()
        .and_then(|t| t.parse().ok())
        .unwrap_or(100);
    let mut pid = std::process::id();
    for _ in 0..16 {
        pid = crate::trust::parent(pid).filter(|p| *p > 1)?;
        let comm = read(&format!("/proc/{pid}/comm")).unwrap_or_default();
        if comm.trim().starts_with("sshd") {
            let start = stat_start(&read(&format!("/proc/{pid}/stat"))?)?;
            return Some(boot_time()? + start / ticks);
        }
    }
    None
}

fn modified(path: &str) -> Option<u64> {
    std::fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

pub fn run(action: &Action) -> Result<(), String> {
    if system::effective_uid()? != 0 {
        return Err("the SSH hardening changes with sudo only: sudo dotbox ssh confirm".into());
    }
    match action {
        Action::Confirm => confirm(),
        Action::Revert => revert().map(|_| ()),
    }
}

fn confirm() -> Result<(), String> {
    if !waiting() {
        return Err("nothing to confirm: no SSH change is waiting".into());
    }
    let changed = modified(PREVIOUS).unwrap_or(u64::MAX);
    match session_started() {
        None => {
            return Err(
                "run it from an SSH connection: a new one proves your key gets in".into(),
            )
        }
        Some(t) if t < changed => {
            return Err(
                "this connection was opened before the change: open a new SSH connection and run it there, it proves your key gets in".into(),
            )
        }
        Some(_) => {}
    }
    stop_net();
    std::fs::remove_file(PREVIOUS).map_err(|e| format!("cannot remove {PREVIOUS}: {e}"))?;
    say(
        "ok",
        "SSH hardening kept: this connection came in with your key",
    );
    say("ok", &format!("the safety net is off, {FILE} stays"));
    Ok(())
}

/// Le filet: remet ce qu'il y avait avant le changement, et le note pour diff et doctor.
/// Rend false s'il n'y avait rien à remettre.
pub fn revert() -> Result<bool, String> {
    let Some(old) = read(PREVIOUS) else {
        return Ok(false);
    };
    put_back((!old.is_empty()).then_some(old.as_str()))?;
    system::run("sshd", &["-t"])?;
    reload()?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    system::write_if_changed(UNDONE, &format!("{now}\n"), 0o600)?;
    let _ = std::fs::remove_file(PREVIOUS);
    stop_net();
    say(
        "undone",
        &format!("no sudo dotbox ssh confirm within {MINUTES} minutes: SSH is back as it was"),
    );
    Ok(true)
}

/// Au démarrage du service: un changement jamais confirmé (le serveur a redémarré pendant les 5
/// minutes, le minuteur est perdu) est défait, comme l'aurait fait le filet.
pub fn at_boot() {
    if waiting()
        && system::run("systemctl", &["is-active", &format!("{UNIT}.timer")]).as_deref()
            != Ok("active")
    {
        if let Err(e) = revert() {
            eprintln!("the SSH safety net could not put SSH back: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file() {
        let t = conf(true);
        assert!(t.contains("\nPasswordAuthentication no\n"));
        assert!(t.contains("\nPermitRootLogin no\n"));
        assert!(t.contains("\nClientAliveCountMax 2\n"));
        assert!(!t.contains("AllowTcpForwarding"));
        assert!(conf(false).ends_with("AllowTcpForwarding no\n"));
    }

    #[test]
    fn settings() {
        let cfg = |t: &str| Config::parse(t).unwrap();
        assert_eq!(
            Settings::of(&cfg("domain: example.com\n")).unwrap(),
            Settings {
                hardened: false,
                forwarding: true
            }
        );
        let s = Settings::of(&cfg("ssh:\n  hardened: true\n  forwarding: false\n")).unwrap();
        assert_eq!(s.wanted(), Some(conf(false)));
        assert!(Settings::of(&cfg("ssh:\n  hardened: yes please\n")).is_err());
        assert_eq!(
            Settings::of(&cfg("ssh:\n  forwarding: false\n"))
                .unwrap()
                .wanted(),
            None
        );
    }

    #[test]
    fn the_plan() {
        let w = conf(true);
        assert!(plan(Some(&w), Some(&w), false, false).is_empty());
        let p = plan(Some(&w), Some(&w), true, false);
        assert!(p[0].2 && p[0].0.contains("ssh confirm"));
        let p = plan(Some(&w), None, false, true);
        assert!(p[0].0.contains("undone") && p[0].1.contains("5 minutes"));
        assert!(plan(Some(&w), None, false, false)[0].0.contains("missing"));
        assert!(
            plan(Some(&w), Some("x"), false, false)[0]
                .0
                .contains("out of date")
        );
        assert!(
            plan(Some(&w), Some("x"), false, true)[0]
                .0
                .contains("undone")
        );
        assert_eq!(plan(None, Some(&w), false, false)[0].1, "removed");
        assert!(plan(None, None, false, false).is_empty());
    }

    #[test]
    fn keys_and_include() {
        assert_eq!(count_keys(""), 0);
        assert_eq!(
            count_keys(
                "# a comment\n\nssh-ed25519 AAAA laptop\nfrom=\"10.0.0.1\" ssh-rsa AAAA x\necdsa-sha2-nistp256 AAAA y\n"
            ),
            3
        );
        assert!(includes_dir(
            "Include /etc/ssh/sshd_config.d/*.conf\nPort 22\n"
        ));
        assert!(!includes_dir("# Include /etc/ssh/sshd_config.d/*.conf\n"));
        assert!(!includes_dir("Port 22\n"));
    }

    #[test]
    fn process_start() {
        let stat =
            "1234 (sshd-session) S 1 1234 1234 0 -1 4194560 100 0 0 0 0 0 0 0 20 0 1 0 987654 0 0";
        assert_eq!(stat_start(stat), Some(987654));
        let odd = "9 (a b) c) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 4242 x";
        assert_eq!(stat_start(odd), Some(4242));
    }
}
