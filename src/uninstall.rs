//! `sudo dotbox uninstall` (Journal, Q127, R8 de Walkthrough): défait ce que `dotbox init` et
//! `dotbox install` ont fait, dans l'ordre inverse, pour retrouver le serveur d'avant DOTBOX.
//! En root, sans le service (il est arrêté en chemin). Chaque action ne se fait que si la chose
//! existe: la commande marche aussi après une installation partielle, et se relance sans risque.
//! Gardés: /data (les médias), /backups (les archives), l'utilisateur et ses groupes, les paquets
//! sudo et ipset, et Docker sauf avec --docker.

use std::path::Path;

use crate::config::{self, Config};
use crate::out::say;
use crate::{
    apps, authelia, backup, crowdsec, docker, log, motd, prompt, serve, shortcut, ssh, system,
    traefik, ui, upgrade,
};

/// Le log va ici: /opt/dotbox, où vivent les autres, est effacé.
const LOG_DIR: &str = "/var/log";
const OPT_DOTBOX: &str = "/opt/dotbox";
const RCLONE: &str = "/opt/dotbox/catalog/core/rclone.yml";
const BOUNCER_LOG: &str = "/var/log/crowdsec-firewall-bouncer.log";
const SSH_NET: &str = "dotbox-ssh-revert";

/// Les règles d'une chaîne (iptables -S) qui sautent vers `target`, à retirer: « -A » devient
/// « -D », le reste de la règle (commentaire compris) est gardé tel quel.
pub fn jumps_to_delete(rules: &str, target: &str) -> Vec<Vec<String>> {
    let jump = format!("-j {target}");
    rules
        .lines()
        .filter(|l| l.starts_with("-A ") && l.trim_end().ends_with(&jump))
        .map(|l| {
            let mut words = split_rule(l);
            words[0] = "-D".into();
            words
        })
        .collect()
}

/// Une règle d'iptables -S en mots, les guillemets d'un commentaire gardés ensemble.
fn split_rule(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in line.chars() {
        match c {
            '"' => quoted = !quoted,
            ' ' if !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Ce qui est enlevé, et ce qui est gardé, montré avant la confirmation.
pub fn plan(apps: &[String], user: Option<&str>, with_docker: bool, others: usize) -> Vec<String> {
    let mut out = vec!["Removed".to_string()];
    if !apps.is_empty() {
        out.push(format!(
            "  the apps, their containers, images and /opt/<app>: {}",
            apps.join(", ")
        ));
    }
    out.push(
        "  Traefik, Authelia, CrowdSec and its firewall bouncer, with their /opt folders".into(),
    );
    out.push(
        "  the Dotbox service, the backup, app update and night doctor timers, the dotbox network"
            .into(),
    );
    out.push(
        "  the MOTD (Debian's is put back) and the SSH hardening file, if there is one".into(),
    );
    out.push("  /opt/dotbox: dotbox.yml, the catalog, the secrets and the backup key".into());
    out.push("  the dotbox group, the db shortcut and the dotbox command".into());
    if with_docker {
        out.push(format!(
            "  Docker: its packages, its repository, /var/lib/docker{}",
            if others > 0 {
                format!(", and {others} container(s) that are not Dotbox's")
            } else {
                String::new()
            }
        ));
    }
    out.push("Kept".into());
    out.push("  /data (the media) and /backups (unreadable without the backup key)".into());
    if let Some(u) = user {
        out.push(format!(
            "  the user {u} and its groups, the sudo and ipset packages"
        ));
    } else {
        out.push("  the users and their groups, the sudo and ipset packages".into());
    }
    if !with_docker {
        out.push("  Docker (--docker removes it too)".into());
    }
    out
}

fn exists(p: &str) -> bool {
    Path::new(p).exists()
}

fn remove_file(p: &str) -> Result<(), String> {
    if Path::new(p).symlink_metadata().is_ok() {
        std::fs::remove_file(p).map_err(|e| format!("cannot delete {p}: {e}"))?;
        say("delete", p);
    }
    Ok(())
}

fn remove_dir(p: &str) -> Result<(), String> {
    if exists(p) {
        std::fs::remove_dir_all(p).map_err(|e| format!("cannot delete {p}: {e}"))?;
        say("delete", p);
    }
    Ok(())
}

/// Un dossier vide seulement (/etc/crowdsec, /etc/docker): ce qui y reste n'est pas à nous.
fn remove_empty_dir(p: &str) {
    if std::fs::remove_dir(p).is_ok() {
        say("delete", p);
    }
}

/// Arrête un service ou un minuteur systemd et retire son fichier.
fn remove_unit(name: &str, path: &str) -> Result<(), String> {
    if exists(path) {
        let _ = system::run("systemctl", &["disable", "--now", name]);
        say("stop", name);
        remove_file(path)?;
    }
    Ok(())
}

/// Un compose de DOTBOX: ses containers, ses volumes et ses images.
fn compose_down(compose: &str) {
    if exists(compose) {
        let _ = system::run(
            "docker",
            &[
                "compose",
                "-f",
                compose,
                "down",
                "--volumes",
                "--rmi",
                "all",
                "--remove-orphans",
            ],
        );
        say("down", compose);
    }
}

fn docker_present() -> bool {
    system::run("docker", &["version", "--format", "{{.Server.Version}}"]).is_ok()
}

/// Les containers qui ne sont pas à DOTBOX (ceux qui restent une fois tout le reste arrêté).
fn other_containers(ours: &[String]) -> Vec<String> {
    system::run("docker", &["ps", "-a", "--format", "{{.Names}}"])
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .filter(|n| {
            !n.is_empty()
                && !ours
                    .iter()
                    .any(|o| n == o || n.starts_with(&format!("{o}-")))
        })
        .collect()
}

/// Les règles du bouncer, s'il en reste une fois arrêté (il les retire en s'arrêtant).
fn firewall_leftovers() {
    for tool in ["iptables", "ip6tables"] {
        for chain in ["INPUT", "DOCKER-USER"] {
            let rules = system::run(tool, &["-S", chain]).unwrap_or_default();
            for rule in jumps_to_delete(&rules, crowdsec::CHAIN) {
                let args: Vec<&str> = rule.iter().map(String::as_str).collect();
                if system::run(tool, &args).is_ok() {
                    say(
                        "delete",
                        &format!("{tool} rule {chain} → {}", crowdsec::CHAIN),
                    );
                }
            }
        }
        if system::run(tool, &["-S", crowdsec::CHAIN]).is_ok() {
            let _ = system::run(tool, &["-F", crowdsec::CHAIN]);
            if system::run(tool, &["-X", crowdsec::CHAIN]).is_ok() {
                say("delete", &format!("{tool} chain {}", crowdsec::CHAIN));
            }
        }
    }
    let sets = system::run("ipset", &["list", "-n"]).unwrap_or_default();
    for set in sets.lines().filter(|s| s.starts_with("crowdsec")) {
        if system::run("ipset", &["destroy", set]).is_ok() {
            say("delete", &format!("ipset {set}"));
        }
    }
}

fn confirm(lines: &[String], yes: bool) -> Result<(), String> {
    eprintln!();
    for l in lines {
        if l.starts_with("  ") {
            eprintln!("  {l}");
        } else {
            eprintln!("  {}", console::style(l).bold());
        }
    }
    eprintln!();
    if yes {
        return Ok(());
    }
    if !prompt::is_terminal() {
        return Err(
            "dotbox uninstall asks for a confirmation: run it in a terminal, or add -y".into(),
        );
    }
    let answer = prompt::input(
        "Type uninstall to remove Dotbox from this server",
        "anything else cancels",
        None,
        |_| Ok(()),
    )?;
    if answer == "uninstall" {
        Ok(())
    } else {
        Err(apps::CANCELLED.into())
    }
}

pub fn run(with_docker: bool, yes: bool, verbose: bool) -> Result<(), String> {
    if system::effective_uid()? != 0 {
        return Err("dotbox uninstall is for root only: sudo dotbox uninstall".into());
    }
    let cfg = if exists(config::PATH) {
        Some(Config::load()?)
    } else {
        None
    };
    let mut app_names = cfg.as_ref().map(Config::app_names).unwrap_or_default();
    app_names.sort();
    let user = cfg.as_ref().and_then(|c| c.get("user"));
    let has_docker = docker_present();
    let mut ours: Vec<String> = app_names.clone();
    ours.extend(
        [
            "traefik",
            "socket-proxy",
            "authelia",
            "authelia-redis",
            "crowdsec",
            crowdsec::PROXY,
        ]
        .map(String::from),
    );
    let others = if has_docker {
        other_containers(&ours)
    } else {
        Vec::new()
    };
    match confirm(
        &plan(&app_names, user.as_deref(), with_docker, others.len()),
        yes,
    ) {
        Err(e) if e == apps::CANCELLED => {
            eprintln!("  {e}");
            return Err(String::new());
        }
        other => other?,
    }
    // l'image de rclone, lue avant que le catalogue s'en aille
    let rclone = std::fs::read_to_string(RCLONE).ok().and_then(|t| {
        t.lines().find_map(|l| {
            l.trim()
                .strip_prefix("rclone:")
                .map(|v| v.trim().to_string())
        })
    });

    let stamp = system::run("date", &["+%Y-%m-%d-%H%M"])?;
    let now = system::run("date", &["+%Y-%m-%d %H:%M:%S %Z"]).unwrap_or_default();
    let log_path = log::open_in(
        LOG_DIR,
        "dotbox-uninstall",
        &stamp,
        &format!(
            "dotbox uninstall {}, started {now}",
            env!("CARGO_PKG_VERSION")
        ),
    )?;
    let has_ssh = exists(ssh::FILE);
    let steps = 8 + usize::from(has_ssh);
    ui::start_steps(steps, verbose);
    let result = (|| {
        // 1. les apps
        ui::step("Apps", "containers, images, folders");
        for app in &app_names {
            if has_docker && exists(&crate::engine::compose_path(app)) {
                let _ = apps::compose(
                    app,
                    &["down", "--volumes", "--rmi", "all", "--remove-orphans"],
                );
                say("down", app);
            }
            remove_dir(&format!("/opt/{app}"))?;
            remove_file(&format!("/etc/modules-load.d/dotbox-{app}.conf"))?;
        }
        ui::done(&if app_names.is_empty() {
            "none installed".to_string()
        } else {
            format!("{} removed", app_names.len())
        });

        // 2. les minuteurs et le MOTD
        ui::step("Timers", "backup, app updates, night doctor, MOTD");
        remove_unit("dotbox-backup.timer", backup::TIMER)?;
        remove_file(backup::SERVICE)?;
        remove_unit("dotbox-update.timer", crate::autoupdate::TIMER)?;
        remove_file(crate::autoupdate::SERVICE)?;
        remove_unit("dotbox-doctor.timer", motd::TIMER)?;
        remove_file(motd::SERVICE)?;
        motd::restore_debian()?;
        let _ = system::run("systemctl", &["daemon-reload"]);
        ui::done("removed, Debian's MOTD back");

        // 3. le durcissement SSH: SSH revient à la configuration de Debian
        if has_ssh {
            ui::step("SSH", "the hardening file");
            let _ = system::run("systemctl", &["stop", &format!("{SSH_NET}.timer")]);
            remove_file(ssh::FILE)?;
            system::run("sshd", &["-t"]).map_err(|e| {
                format!(
                    "sshd -t refuses the configuration without {}: {e}",
                    ssh::FILE
                )
            })?;
            system::run("systemctl", &["reload", "ssh"])?;
            say("reload", "ssh");
            ui::done("removed, Debian's SSH settings");
        }

        // 4. le service
        ui::step("Service", "dotbox serve");
        remove_unit("dotbox", serve::UNIT_PATH)?;
        let _ = system::run("systemctl", &["daemon-reload"]);
        ui::done("stopped and removed");

        // 5. CrowdSec: le bouncer d'abord (il retire ses règles en s'arrêtant), puis l'agent
        ui::step("CrowdSec", "agent, firewall bouncer, rules");
        remove_unit(crowdsec::BOUNCER_SERVICE, crowdsec::BOUNCER_UNIT)?;
        let _ = system::run("systemctl", &["daemon-reload"]);
        firewall_leftovers();
        remove_file(crowdsec::BOUNCER_BIN)?;
        remove_file(crowdsec::BOUNCER_CFG)?;
        remove_file(BOUNCER_LOG)?;
        if let Some(dir) = Path::new(crowdsec::BOUNCER_CFG).parent() {
            remove_empty_dir(&dir.to_string_lossy());
            if let Some(etc) = dir.parent() {
                remove_empty_dir(&etc.to_string_lossy());
            }
        }
        if has_docker {
            compose_down(crowdsec::COMPOSE);
        }
        remove_dir(crowdsec::DIR)?;
        ui::done("removed, firewall rules gone");

        // 6. Authelia
        ui::step("Authelia", "portal, Redis, accounts");
        if has_docker {
            compose_down(authelia::COMPOSE);
        }
        remove_dir("/opt/authelia")?;
        ui::done("removed");

        // 7. Traefik
        ui::step("Traefik", "routing, certificates");
        if has_docker {
            compose_down(traefik::COMPOSE);
        }
        remove_dir("/opt/traefik")?;
        remove_file(traefik::LOGROTATE)?;
        ui::done("removed");

        // 8. Docker: le réseau et l'image de rclone, ou Docker en entier
        ui::step(
            "Docker",
            if with_docker {
                "packages, repository, data"
            } else {
                "dotbox network"
            },
        );
        let summary = if has_docker && !with_docker {
            if system::run("docker", &["network", "rm", docker::NETWORK]).is_ok() {
                say("delete", &format!("network {}", docker::NETWORK));
            }
            if let Some(img) = &rclone {
                if system::run("docker", &["image", "rm", img]).is_ok() {
                    say("delete", img);
                }
            }
            "network removed, Docker kept".to_string()
        } else if with_docker {
            for unit in ["docker.socket", "docker", "containerd"] {
                let _ = system::run("systemctl", &["disable", "--now", unit]);
            }
            say("stop", "docker and containerd");
            let installed: Vec<&str> = docker::PACKAGES
                .iter()
                .copied()
                .filter(|p| system::package_installed(p))
                .collect();
            let mut args = vec!["purge", "-y", "-q"];
            args.extend(installed.iter().copied());
            if !installed.is_empty() {
                system::command("apt-get")
                    .args(&args)
                    .env("DEBIAN_FRONTEND", "noninteractive")
                    .output()
                    .map_err(|e| format!("apt-get purge: {e}"))
                    .and_then(|o| {
                        if o.status.success() {
                            Ok(())
                        } else {
                            Err(format!(
                                "apt-get purge failed: {}",
                                String::from_utf8_lossy(&o.stderr).trim()
                            ))
                        }
                    })?;
                say("purge", &installed.join(" "));
            }
            remove_dir("/var/lib/docker")?;
            remove_dir("/var/lib/containerd")?;
            remove_file(docker::SOURCES)?;
            remove_file(docker::KEYRING)?;
            remove_file(docker::DAEMON_JSON)?;
            remove_empty_dir("/etc/docker");
            "removed".to_string()
        } else {
            "not installed".to_string()
        };
        ui::done(&summary);

        // 9. DOTBOX: /opt/dotbox, le groupe, le raccourci, la commande
        ui::step("Dotbox", "settings, secrets, command");
        remove_dir(OPT_DOTBOX)?;
        let _ = std::fs::remove_dir_all("/run/dotbox");
        if system::run("getent", &["group", serve::GROUP]).is_ok() {
            system::run("groupdel", &[serve::GROUP])?;
            say("delete", &format!("group {}", serve::GROUP));
        }
        if std::fs::read_link(shortcut::LINK).is_ok_and(|t| t == Path::new(upgrade::BIN)) {
            remove_file(shortcut::LINK)?;
        }
        for f in shortcut::completion_paths() {
            remove_file(&f)?;
        }
        remove_file(upgrade::PREVIOUS)?;
        // en dernier: le binaire qui tourne peut être effacé, Linux le garde jusqu'à la fin
        remove_file(upgrade::BIN)?;
        ui::done("removed");
        Ok(())
    })();
    apps::finish(result)?;
    eprintln!();
    eprintln!("  Dotbox is removed. Kept: /data, /backups, the users.");
    eprintln!("  {}", console::style(format!("log: {log_path}")).dim());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bouncer_jumps_are_deleted_as_written() {
        let rules = "-P INPUT ACCEPT\n-A INPUT -m comment --comment \"CrowdSec: input\" -j CROWDSEC_CHAIN\n-A INPUT -p tcp --dport 22 -j ACCEPT\n";
        let d = jumps_to_delete(rules, "CROWDSEC_CHAIN");
        assert_eq!(d.len(), 1);
        assert_eq!(
            d[0],
            [
                "-D",
                "INPUT",
                "-m",
                "comment",
                "--comment",
                "CrowdSec: input",
                "-j",
                "CROWDSEC_CHAIN"
            ]
        );
        assert!(jumps_to_delete("-P INPUT ACCEPT\n", "CROWDSEC_CHAIN").is_empty());
    }

    #[test]
    fn the_plan_says_what_is_kept() {
        let p = plan(&["radarr".into(), "sonarr".into()], Some("admin"), false, 0).join("\n");
        assert!(p.contains("radarr, sonarr"));
        assert!(p.contains("/data (the media) and /backups"));
        assert!(p.contains("the user admin"));
        assert!(p.contains("Docker (--docker removes it too)"));
        let p = plan(&[], None, true, 2).join("\n");
        assert!(p.contains("2 container(s) that are not Dotbox's"));
        assert!(!p.contains("--docker removes it too"));
    }
}
