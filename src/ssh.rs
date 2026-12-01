//! Le durcissement SSH (étape 21, D142, Q9): `ssh.hardened` dans dotbox.yml, appliqué par
//! dotbox sync. Un seul fichier, /etc/ssh/sshd_config.d/00-dotbox.conf, vérifié par sshd -t puis
//! sshd -T, et SSH relu (reload: les sessions ouvertes restent). Un filet, comme netplan try:
//! un minuteur systemd de 5 minutes remet SSH comme avant, sauf si `sudo dotbox ssh confirm` est
//! tapé depuis une nouvelle connexion, qui prouve que la clé entre. Dot Box ne crée aucune clé.

use std::path::PathBuf;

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
/// Le moment du dernier changement appliqué, en secondes depuis le démarrage du serveur: une
/// connexion ouverte avant lui ne prouve rien (N36).
const CHANGED: &str = "/opt/dotbox/ssh/changed";
/// Le fichier que le filet a défait: diff et doctor ne parlent de ce retour que si c'est encore
/// lui qui est voulu, pas pour un nouveau changement (J392).
const UNDONE: &str = "/opt/dotbox/ssh/undone";
const UNIT: &str = "dotbox-ssh-revert";
pub const MINUTES: u64 = 5;
pub const DEFAULT_HARDENED: bool = false;
pub const DEFAULT_FORWARDING: bool = true;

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
            hardened: DEFAULT_HARDENED,
            forwarding: DEFAULT_FORWARDING,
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

/// Le fichier voulu est-il celui que le filet a défait?
fn was_undone(wanted: Option<&str>, undone: Option<&str>) -> bool {
    wanted.is_some() && wanted == undone
}

/// Le plan de diff et sync pour SSH.
pub fn gaps(s: &Settings) -> Vec<(String, String, bool)> {
    let wanted = s.wanted();
    plan(
        wanted.as_deref(),
        read(FILE).as_deref(),
        waiting(),
        was_undone(wanted.as_deref(), read(UNDONE).as_deref()),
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

/// Les fichiers du durcissement, remplacés par un dossier à part dans les tests.
struct Files {
    conf: PathBuf,
    previous: PathBuf,
    changed: PathBuf,
    undone: PathBuf,
}

impl Files {
    fn real() -> Files {
        Files {
            conf: FILE.into(),
            previous: PREVIOUS.into(),
            changed: CHANGED.into(),
            undone: UNDONE.into(),
        }
    }
}

/// Ce que le durcissement demande au système, remplacé dans les tests pour simuler les pannes.
trait Server {
    /// sshd -t, puis sshd -T avec le durcissement
    fn verify(&self, hardened: bool) -> Result<(), String>;
    fn reload(&self) -> Result<(), String>;
    fn start_net(&self) -> Result<(), String>;
    fn stop_net(&self);
    /// les secondes depuis le démarrage du serveur
    fn uptime(&self) -> Result<f64, String>;
}

struct Real;

impl Server for Real {
    /// Le fichier est valable et gagne bien (rien d'autre ne remet le mot de passe ou root).
    fn verify(&self, hardened: bool) -> Result<(), String> {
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

    fn reload(&self) -> Result<(), String> {
        system::run("systemctl", &["reload", "ssh"]).map(|_| ())
    }

    /// Le filet: un minuteur systemd qui lance dotbox ssh revert.
    fn start_net(&self) -> Result<(), String> {
        self.stop_net();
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

    fn stop_net(&self) {
        let _ = system::run("systemctl", &["stop", &format!("{UNIT}.timer")]);
        let _ = system::run("systemctl", &["reset-failed", &format!("{UNIT}.service")]);
    }

    fn uptime(&self) -> Result<f64, String> {
        read("/proc/uptime")
            .and_then(|t| t.split_whitespace().next()?.parse().ok())
            .ok_or_else(|| "cannot read /proc/uptime".into())
    }
}

fn remove(path: &std::path::Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("cannot remove {}: {e}", path.display()))
        }
        _ => Ok(()),
    }
}

/// Écrit le fichier de SSH, ou le retire (None).
fn put(f: &Files, text: Option<&str>) -> Result<(), String> {
    match text {
        Some(t) => system::write_if_changed(&f.conf.to_string_lossy(), t, 0o644).map(|_| ()),
        None => remove(&f.conf),
    }
}

/// Remet le dernier état confirmé. previous.conf, qui le garde, ne part qu'une fois SSH relu:
/// en cas d'échec, le filet (ou le démarrage du service) peut encore le remettre. Rend false
/// s'il n'y avait rien à remettre.
fn restore(f: &Files, sys: &dyn Server) -> Result<bool, String> {
    let Ok(old) = std::fs::read_to_string(&f.previous) else {
        return Ok(false);
    };
    put(f, (!old.is_empty()).then_some(old.as_str()))?;
    sys.verify(false)?;
    sys.reload()?;
    remove(&f.previous)?;
    let _ = remove(&f.changed);
    sys.stop_net();
    Ok(true)
}

/// Change le fichier de SSH (None: le retire). Le filet est armé avant d'écrire. Un échec, à
/// n'importe quelle étape, ramène au dernier état confirmé: pas à un premier changement qui
/// attend encore sa confirmation, et qui resterait alors sans filet (N36).
fn change(f: &Files, sys: &dyn Server, wanted: Option<&str>) -> Result<(), String> {
    if !f.previous.exists() {
        let now = std::fs::read_to_string(&f.conf).unwrap_or_default();
        system::write_if_changed(&f.previous.to_string_lossy(), &now, 0o600)?;
    }
    let done = (|| {
        if wanted.is_some() {
            sys.start_net()
                .map_err(|e| format!("the safety net did not start ({e})"))?;
        }
        put(f, wanted)?;
        sys.verify(wanted.is_some())?;
        sys.reload()?;
        system::write_if_changed(
            &f.changed.to_string_lossy(),
            &format!("{}\n", sys.uptime()?),
            0o600,
        )
        .map(|_| ())
    })();
    if let Err(e) = done {
        return Err(match restore(f, sys) {
            Ok(_) => format!("{e}: SSH is back to its last confirmed settings"),
            Err(e2) => format!(
                "{e}\nand SSH could not be put back ({e2}): keep this session open, and check sudo sshd -t"
            ),
        });
    }
    let _ = remove(&f.undone);
    if wanted.is_none() {
        // plus de durcissement: rien à confirmer
        sys.stop_net();
        remove(&f.previous)?;
        remove(&f.changed)?;
    }
    Ok(())
}

/// dotbox sync: écrit ou retire le fichier, vérifie, relit SSH, avec le filet pour un
/// durcissement. Rend le résumé de l'étape.
pub fn apply(s: &Settings, user: &str) -> Result<String, String> {
    let wanted = s.wanted();
    if wanted == read(FILE) {
        return Ok("nothing to change".into());
    }
    if wanted.is_some() {
        preflight(user)?;
    }
    std::fs::create_dir_all(DIR).map_err(|e| format!("cannot create {DIR}: {e}"))?;
    std::fs::set_permissions(DIR, std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .map_err(|e| format!("cannot set the permissions of {DIR}: {e}"))?;
    change(&Files::real(), &Real, wanted.as_deref())?;
    if wanted.is_none() {
        say("remove", FILE);
        say("reload", "ssh");
        return Ok("hardening removed, SSH reloaded".into());
    }
    say("write", FILE);
    say("reload", "ssh (open sessions stay open)");
    say(
        "next",
        &format!(
            "open a NEW SSH connection and run sudo dotbox ssh confirm there, within {MINUTES} minutes"
        ),
    );
    Ok(format!("hardened, {MINUTES} minutes to confirm it"))
}

/// Ce qu'il reste à faire après dotbox sync, la commande en entier sur sa ligne: celle de
/// l'étape est coupée à 80 colonnes (D196).
pub fn print_confirm() {
    if crate::out::quiet() {
        return;
    }
    eprintln!();
    eprintln!(
        "  {} Within {MINUTES} minutes, from a NEW SSH connection, or SSH goes back as it was:",
        console::style("→").cyan()
    );
    eprintln!("    {}", console::style("sudo dotbox ssh confirm").bold());
}

/// /proc/<pid>/stat: le début du processus, en tops d'horloge depuis le démarrage (champ 22).
pub fn stat_start(text: &str) -> Option<u64> {
    let rest = &text[text.rfind(')')? + 1..];
    rest.split_whitespace().nth(19)?.parse().ok()
}

/// Le moment où la connexion SSH en cours a été ouverte: le processus sshd le plus proche
/// parmi les parents (sshd-session sur Debian 13), en secondes depuis le démarrage du serveur,
/// comme /proc/uptime: l'heure du serveur peut changer, pas ce compte.
fn session_started() -> Option<f64> {
    let ticks: f64 = system::run("getconf", &["CLK_TCK"])
        .ok()
        .and_then(|t| t.parse().ok())
        .unwrap_or(100.0);
    let mut pid = std::process::id();
    for _ in 0..16 {
        pid = crate::trust::parent(pid).filter(|p| *p > 1)?;
        let comm = read(&format!("/proc/{pid}/comm")).unwrap_or_default();
        if comm.trim().starts_with("sshd") {
            let start = stat_start(&read(&format!("/proc/{pid}/stat"))?)?;
            return Some(start as f64 / ticks);
        }
    }
    None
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

/// La connexion prouve-t-elle que la clé entre avec les réglages en place? Seulement si elle a
/// été ouverte après le dernier changement, une seconde de marge en plus: sshd relit sa
/// configuration juste après le reload. Sans la date du changement: non.
fn proves(started: Option<f64>, changed: Option<f64>) -> Result<(), String> {
    let Some(started) = started else {
        return Err("run it from an SSH connection: a new one proves your key gets in".into());
    };
    if changed.is_some_and(|c| started > c + 1.0) {
        Ok(())
    } else {
        Err("this connection was opened before the last change: open a new SSH connection and run it there, it proves your key gets in".into())
    }
}

fn confirm() -> Result<(), String> {
    if !waiting() {
        return Err("nothing to confirm: no SSH change is waiting".into());
    }
    let changed = read(CHANGED).and_then(|t| t.trim().parse().ok());
    proves(session_started(), changed)?;
    let f = Files::real();
    remove(&f.previous)?;
    let _ = remove(&f.changed);
    Real.stop_net();
    say(
        "ok",
        "SSH hardening kept: this connection came in with your key",
    );
    say("ok", &format!("the safety net is off, {FILE} stays"));
    Ok(())
}

/// Le filet: remet le dernier état confirmé, et le note pour diff et doctor. Rend false s'il
/// n'y avait rien à remettre.
pub fn revert() -> Result<bool, String> {
    if !undo(&Files::real(), &Real)? {
        return Ok(false);
    }
    say(
        "undone",
        &format!("no sudo dotbox ssh confirm within {MINUTES} minutes: SSH is back as it was"),
    );
    Ok(true)
}

/// Le dernier état confirmé revient, et ce qui a été défait est gardé. Noté avant le retour: si
/// SSH n'est pas relu, un second essai ne trouve plus que l'ancien fichier, et ne l'écrase pas.
fn undo(f: &Files, sys: &dyn Server) -> Result<bool, String> {
    let Ok(confirmed) = std::fs::read_to_string(&f.previous) else {
        return Ok(false);
    };
    let tried = std::fs::read_to_string(&f.conf).unwrap_or_default();
    if tried != confirmed {
        system::write_if_changed(&f.undone.to_string_lossy(), &tried, 0o600)?;
    }
    restore(f, sys)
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

    /// Un serveur simulé: `fail` nomme l'étape en panne, `net` dit si le filet est armé.
    #[derive(Default)]
    struct Fake {
        fail: std::cell::RefCell<Vec<&'static str>>,
        net: std::cell::Cell<bool>,
        now: std::cell::Cell<f64>,
    }

    impl Fake {
        fn step(&self, name: &str) -> Result<(), String> {
            let mut fail = self.fail.borrow_mut();
            match fail.iter().position(|f| *f == name) {
                // une panne ne sert qu'une fois: la suivante (le retour) passe
                Some(i) => {
                    fail.remove(i);
                    Err(format!("{name} failed"))
                }
                None => Ok(()),
            }
        }
    }

    impl Server for Fake {
        fn verify(&self, _: bool) -> Result<(), String> {
            self.step("verify")
        }
        fn reload(&self) -> Result<(), String> {
            self.step("reload")
        }
        fn start_net(&self) -> Result<(), String> {
            // comme le vrai: l'ancien minuteur est arrêté avant de lancer le nouveau
            self.net.set(false);
            self.step("net")?;
            self.net.set(true);
            Ok(())
        }
        fn stop_net(&self) {
            self.net.set(false);
        }
        fn uptime(&self) -> Result<f64, String> {
            self.step("uptime").map(|_| self.now.get())
        }
    }

    fn files(name: &str) -> Files {
        let dir = std::env::temp_dir().join(format!("dotbox-ssh-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Files {
            conf: dir.join("00-dotbox.conf"),
            previous: dir.join("previous.conf"),
            changed: dir.join("changed"),
            undone: dir.join("undone"),
        }
    }

    fn text(p: &std::path::Path) -> Option<String> {
        std::fs::read_to_string(p).ok()
    }

    #[test]
    fn a_change_waits_then_goes_back() {
        let (f, sys) = (files("back"), Fake::default());
        change(&f, &sys, Some("one")).unwrap();
        assert_eq!(text(&f.conf).as_deref(), Some("one"));
        assert!(sys.net.get() && f.previous.exists() && f.changed.exists());
        // un second changement garde le premier état, celui d'avant tout changement
        change(&f, &sys, Some("two")).unwrap();
        assert_eq!(text(&f.previous).as_deref(), Some(""));
        assert!(restore(&f, &sys).unwrap());
        assert!(!f.conf.exists() && !f.previous.exists() && !f.changed.exists());
        assert!(!sys.net.get());
        assert!(!restore(&f, &sys).unwrap());
    }

    /// J392: le retour du filet n'est dit que pour le réglage défait, pas pour un nouveau.
    #[test]
    fn only_the_same_change_is_said_undone() {
        let (f, sys) = (files("undone"), Fake::default());
        let (open, closed) = (conf(true), conf(false));
        put(&f, Some(&open)).unwrap();
        assert!(!undo(&f, &sys).unwrap());
        assert!(!f.undone.exists());
        // ssh.forwarding false, jamais confirmé. SSH n'est pas relu au premier retour: un second.
        change(&f, &sys, Some(&closed)).unwrap();
        sys.fail.borrow_mut().push("reload");
        assert!(undo(&f, &sys).is_err());
        assert!(undo(&f, &sys).unwrap());
        assert_eq!(text(&f.conf), Some(open.clone()));
        let marker = text(&f.undone);
        assert_eq!(marker.as_deref(), Some(closed.as_str()));
        assert!(was_undone(Some(&closed), marker.as_deref()));
        // un autre réglage, plus de durcissement, ou l'ancien marqueur (une date): rien à en dire
        assert!(!was_undone(Some(&open), marker.as_deref()));
        assert!(!was_undone(None, marker.as_deref()));
        assert!(!was_undone(None, None));
        assert!(!was_undone(Some(&closed), Some("1796012620\n")));
        // le même réglage appliqué de nouveau: plus de marqueur
        change(&f, &sys, Some(&closed)).unwrap();
        assert!(!f.undone.exists());
    }

    /// N36: le second changement échoue avant la confirmation du premier. Le premier ne doit
    /// pas rester en place sans filet: retour au dernier état confirmé.
    #[test]
    fn a_failed_second_change_never_keeps_the_first_unconfirmed() {
        for step in ["net", "verify", "reload", "uptime"] {
            for confirmed in [None, Some("confirmed")] {
                let (f, sys) = (
                    files(&format!("second-{step}-{confirmed:?}")),
                    Fake::default(),
                );
                put(&f, confirmed).unwrap();
                change(&f, &sys, Some("one")).unwrap();
                sys.fail.borrow_mut().push(step);
                let e = change(&f, &sys, Some("two")).unwrap_err();
                assert!(e.contains("last confirmed"), "{step}: {e}");
                assert_eq!(text(&f.conf).as_deref(), confirmed, "{step}");
                assert!(!f.previous.exists() && !sys.net.get(), "{step}");
            }
        }
    }

    /// Si même le retour échoue, l'état confirmé reste gardé et le filet armé.
    #[test]
    fn a_failed_way_back_keeps_the_net() {
        for step in ["verify", "reload"] {
            let (f, sys) = (files(&format!("stuck-{step}")), Fake::default());
            change(&f, &sys, Some("one")).unwrap();
            sys.fail.borrow_mut().extend([step, step]);
            let e = change(&f, &sys, Some("two")).unwrap_err();
            assert!(e.contains("could not be put back"), "{e}");
            assert_eq!(text(&f.previous).as_deref(), Some(""));
            assert!(sys.net.get());
            // le filet y arrive ensuite
            assert!(restore(&f, &sys).unwrap());
            assert!(!f.conf.exists());
        }
    }

    #[test]
    fn removing_the_hardening() {
        let (f, sys) = (files("remove"), Fake::default());
        put(&f, Some("confirmed")).unwrap();
        change(&f, &sys, None).unwrap();
        assert!(!f.conf.exists() && !f.previous.exists() && !sys.net.get());
        // en panne: le durcissement confirmé revient
        put(&f, Some("confirmed")).unwrap();
        sys.fail.borrow_mut().push("reload");
        change(&f, &sys, None).unwrap_err();
        assert_eq!(text(&f.conf).as_deref(), Some("confirmed"));
    }

    /// N36: une connexion ouverte entre deux changements ne confirme pas le second.
    #[test]
    fn only_a_connection_after_the_last_change_confirms() {
        let (f, sys) = (files("confirm"), Fake::default());
        let changed = |f: &Files| text(&f.changed).and_then(|t| t.trim().parse().ok());
        sys.now.set(100.0);
        change(&f, &sys, Some("one")).unwrap();
        assert!(proves(Some(150.0), changed(&f)).is_ok());
        sys.now.set(200.5);
        change(&f, &sys, Some("two")).unwrap();
        assert!(proves(Some(150.0), changed(&f)).is_err());
        // la seconde du reload ne compte pas
        assert!(proves(Some(201.0), changed(&f)).is_err());
        assert!(proves(Some(202.0), changed(&f)).is_ok());
        assert!(proves(None, changed(&f)).is_err());
        assert!(proves(Some(1e9), None).is_err());
    }
}
