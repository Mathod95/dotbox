//! `sudo dotbox trust`: les réseaux de confiance (D111, D113, D184, étape 20 du Journal).
//! Depuis ces adresses, Authelia demande moins: `one_factor` (le mot de passe sans le code) ou
//! `bypass` (sans connexion, et l'interface web de DOTBOX reconnaît l'admin: Traefik pose
//! lui-même Remote-User et Remote-Groups pour ces adresses, D113).
//! Dans dotbox.yml, sous `trusted_networks`: une liste de { name, address, policy }.
//! Jamais l'adresse du réseau dotbox ni celle du serveur: tout ce qui passe par le proxy de
//! Docker ou par l'hôte y arrive avec elles (J355).

use std::net::IpAddr;
use std::time::Instant;

use serde_yaml_ng::{Mapping, Value};

use crate::config::{self, Config};
use crate::out::say;
use crate::{authelia, prompt, system, traefik};

pub const KEY: &str = "trusted_networks";
pub const POLICIES: &[&str] = &["one_factor", "bypass"];
/// bypass par défaut (D238): depuis un réseau de confiance (le VPN, l'adresse de la maison),
/// ni mot de passe ni code; one_factor seulement si on le choisit.
pub const DEFAULT_POLICY: &str = "bypass";
/// Le nom du réseau que dotbox init propose.
pub const HOME: &str = "home";
/// Les politiques, telles que trust add et dotbox init les proposent.
const POLICY_CHOICES: &[(&str, &str)] = &[
    ("bypass", "no login: every device of this network is admin"),
    ("one_factor", "the password, without the 6-digit code"),
];

/// Le log d'accès de Traefik, où l'on voit quand une adresse est passée (le fichier du jour et
/// celui d'avant, tournés par logrotate).
const ACCESS_LOGS: &[&str] = &[
    "/opt/traefik/logs/access.log",
    "/opt/traefik/logs/access.log.1",
];

#[derive(Clone, Debug, PartialEq)]
pub struct Network {
    pub name: String,
    pub address: String,
    pub policy: String,
}

#[derive(clap::Subcommand)]
pub enum Action {
    /// Trust a network: your SSH connection's address is proposed, which you can change
    Add {
        /// A name you choose: home, vpn
        name: Option<String>,
        /// An address (198.51.100.7) or a range (198.51.100.0/24)
        address: Option<String>,
        /// one_factor (the password, no code) or bypass (no login)
        #[arg(long)]
        policy: Option<String>,
    },
    /// The trusted networks, their policy and when their address was last seen
    List,
    /// Stop trusting a network
    Remove { name: String },
}

/// Un nom de réseau: lettres minuscules, chiffres et « - », 32 caractères au plus.
pub fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 32
        && !n.starts_with('-')
        && n.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Le début d'une plage: l'adresse sans ses bits d'hôte.
fn network(ip: IpAddr, len: u8) -> IpAddr {
    match ip {
        IpAddr::V4(v) => {
            let mask = if len == 0 { 0 } else { u32::MAX << (32 - len) };
            IpAddr::V4((u32::from(v) & mask).into())
        }
        IpAddr::V6(v) => {
            let mask = if len == 0 {
                0
            } else {
                u128::MAX << (128 - len)
            };
            IpAddr::V6((u128::from(v) & mask).into())
        }
    }
}

/// Une adresse ou une plage, sans rien vérifier d'autre que sa forme: (début, longueur).
fn parse_range(a: &str) -> Option<(IpAddr, u8)> {
    let (ip, len) = match a.trim().split_once('/') {
        Some((ip, len)) => (ip, Some(len)),
        None => (a.trim(), None),
    };
    let ip: IpAddr = ip.parse().ok()?;
    let max = if ip.is_ipv4() { 32 } else { 128 };
    let len = match len {
        Some(l) => l.parse::<u8>().ok().filter(|l| *l <= max)?,
        None => max,
    };
    Some((ip, len))
}

/// Une adresse ou une plage de confiance, vérifiée: une plage pas plus large qu'un /16 (/48 en
/// IPv6), écrite par son début, jamais une adresse d'où personne ne vient.
pub fn check_address(a: &str) -> Result<(IpAddr, u8), String> {
    let (ip, len) = parse_range(a).ok_or(format!(
        "{a}: not an address or a range (198.51.100.7, 198.51.100.0/24)"
    ))?;
    let (max, min) = if ip.is_ipv4() { (32, 16) } else { (128, 48) };
    if len < min {
        return Err(format!(
            "{a}: too wide, a trusted range is /{min} or narrower"
        ));
    }
    if ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() {
        return Err(format!("{a}: no visitor comes from this address"));
    }
    if len < max && network(ip, len) != ip {
        return Err(format!(
            "{a}: write the start of the range, {}/{len}",
            network(ip, len)
        ));
    }
    Ok((ip, len))
}

/// Deux plages se recouvrent-elles?
pub fn overlaps(a: (IpAddr, u8), b: (IpAddr, u8)) -> bool {
    a.0.is_ipv4() == b.0.is_ipv4() && {
        let len = a.1.min(b.1);
        network(a.0, len) == network(b.0, len)
    }
}

/// Une adresse est-elle dans la plage?
pub fn contains(range: &str, ip: IpAddr) -> bool {
    parse_range(range).is_some_and(|r| overlaps(r, (ip, if ip.is_ipv4() { 32 } else { 128 })))
}

pub fn check(net: &Network) -> Result<(), String> {
    if !valid_name(&net.name) {
        return Err(format!(
            "{:?}: a network's name is lowercase letters, digits and -",
            net.name
        ));
    }
    check_address(&net.address)?;
    if !POLICIES.contains(&net.policy.as_str()) {
        return Err(format!(
            "{}: the policy is one_factor or bypass, not {:?}",
            net.name, net.policy
        ));
    }
    Ok(())
}

/// Les réseaux de dotbox.yml, chacun vérifié. Une entrée fausse est une erreur: diff et sync la
/// montrent, rien n'est appliqué à moitié.
pub fn list(cfg: &Config) -> Result<Vec<Network>, String> {
    let seq = match cfg.value(KEY) {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Sequence(s)) => s,
        Some(_) => {
            return Err(format!(
                "{KEY} in {}: a list of networks (name, address, policy)",
                config::PATH
            ));
        }
    };
    let mut out: Vec<Network> = Vec::new();
    for item in seq {
        let m = item.as_mapping().ok_or(format!(
            "{KEY} in {}: each network has a name, an address and a policy",
            config::PATH
        ))?;
        let field = |k: &str| {
            m.get(k)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string()
        };
        let policy = field("policy");
        let net = Network {
            name: field("name"),
            address: field("address"),
            policy: if policy.is_empty() {
                DEFAULT_POLICY.into()
            } else {
                policy
            },
        };
        check(&net).map_err(|e| format!("{KEY} in {}: {e}", config::PATH))?;
        if out.iter().any(|n| n.name == net.name) {
            return Err(format!(
                "{KEY} in {}: two networks are called {}",
                config::PATH,
                net.name
            ));
        }
        out.push(net);
    }
    Ok(out)
}

pub fn set_list(cfg: &mut Config, nets: &[Network]) {
    if nets.is_empty() {
        cfg.remove(KEY);
        return;
    }
    let seq = nets
        .iter()
        .map(|n| {
            let mut m = Mapping::new();
            m.insert("name".into(), n.name.clone().into());
            m.insert("address".into(), n.address.clone().into());
            m.insert("policy".into(), n.policy.clone().into());
            Value::Mapping(m)
        })
        .collect();
    cfg.set_value(KEY, Value::Sequence(seq));
}

/// Les règles d'Authelia, avant toutes les autres: une par réseau. one_factor garde le groupe
/// admins, bypass n'a pas de sujet (Authelia ne sait pas qui est là).
pub fn authelia_rules(nets: &[Network], domain: &str) -> String {
    let mut out = String::new();
    for n in nets {
        out.push_str(&format!(
            "    # Le réseau de confiance {name} (D184)\n    - domain: '*.{domain}'\n      networks:\n        - '{addr}'\n",
            name = n.name,
            addr = n.address
        ));
        if n.policy == "one_factor" {
            out.push_str("      subject: 'group:admins'\n");
        }
        out.push_str(&format!("      policy: '{}'\n", n.policy));
    }
    out
}

/// Les adresses des réseaux en bypass: pour elles, Traefik ouvre l'interface web en admin.
pub fn bypass_addresses(nets: &[Network]) -> Vec<String> {
    nets.iter()
        .filter(|n| n.policy == "bypass")
        .map(|n| n.address.clone())
        .collect()
}

/// SSH_CONNECTION (« client port serveur port ») ou SSH_CLIENT: l'adresse du client.
pub fn ssh_client(environ: &str) -> Option<String> {
    environ
        .split('\0')
        .find_map(|v| {
            v.strip_prefix("SSH_CONNECTION=")
                .or_else(|| v.strip_prefix("SSH_CLIENT="))
        })
        .and_then(|v| v.split_whitespace().next())
        .filter(|ip| ip.parse::<IpAddr>().is_ok())
        .map(String::from)
}

pub fn parent(pid: u32) -> Option<u32> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    status
        .lines()
        .find_map(|l| l.strip_prefix("PPid:"))
        .and_then(|p| p.trim().parse().ok())
}

/// L'adresse de la connexion SSH en cours: sudo efface SSH_CONNECTION, on la lit donc chez les
/// processus parents (le shell de la session, ouvert par sshd).
pub fn ssh_address() -> Option<String> {
    let mut pid = std::process::id();
    for _ in 0..16 {
        if let Ok(env) = std::fs::read(format!("/proc/{pid}/environ")) {
            if let Some(ip) = ssh_client(&String::from_utf8_lossy(&env)) {
                return Some(ip);
            }
        }
        pid = parent(pid).filter(|p| *p > 1)?;
    }
    None
}

/// La dernière fois que Traefik a vu une adresse de la plage: la date du log (StartUTC).
pub fn last_seen(range: &str, logs: &[String]) -> Option<String> {
    let mut last: Option<String> = None;
    for text in logs {
        for line in text.lines() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            let (Some(host), Some(at)) = (
                v.get("ClientHost").and_then(|h| h.as_str()),
                v.get("StartUTC").and_then(|t| t.as_str()),
            ) else {
                continue;
            };
            if host.parse().is_ok_and(|ip| contains(range, ip))
                && last.as_deref().is_none_or(|l| at > l)
            {
                last = Some(at.to_string());
            }
        }
    }
    last.map(|t| t.chars().take(16).collect::<String>().replace('T', " "))
}

fn read_logs() -> Vec<String> {
    ACCESS_LOGS
        .iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .collect()
}

/// Les plages qu'on ne déclare jamais de confiance: le réseau dotbox (le proxy de Docker y fait
/// passer ce qui vient d'ailleurs, J355) et les adresses du serveur lui-même.
fn forbidden() -> Vec<((IpAddr, u8), String)> {
    let mut out = Vec::new();
    if let Some(r) = crate::docker::network_subnet()
        .ok()
        .and_then(|s| parse_range(&s))
    {
        out.push((r, "the dotbox network, which every container shares".into()));
    }
    if let Ok(text) = system::run("ip", &["-o", "-4", "addr", "show", "scope", "global"]) {
        for ip in traefik::parse_ipv4s(&text) {
            out.push(((ip, 32), "an address of this server".into()));
        }
    }
    out
}

fn check_allowed(address: &str) -> Result<(), String> {
    let r = check_address(address)?;
    for (bad, why) in forbidden() {
        if overlaps(r, bad) {
            return Err(format!("{address}: never trusted, it is {why}"));
        }
    }
    Ok(())
}

pub fn run(action: &Action, yes: bool) -> Result<(), String> {
    if system::effective_uid()? != 0 {
        return Err("trusted networks change with sudo only: sudo dotbox trust".into());
    }
    match action {
        Action::Add {
            name,
            address,
            policy,
        } => add(name.as_deref(), address.as_deref(), policy.as_deref(), yes),
        Action::List => show(),
        Action::Remove { name } => remove(name),
    }
}

fn server() -> Result<(Config, String), String> {
    let cfg = Config::load()?;
    let domain = cfg
        .get("domain")
        .ok_or("no domain in /opt/dotbox/dotbox.yml: run sudo dotbox init")?;
    Ok((cfg, domain))
}

fn add(
    name: Option<&str>,
    address: Option<&str>,
    policy: Option<&str>,
    yes: bool,
) -> Result<(), String> {
    let (mut cfg, domain) = server()?;
    let mut nets = list(&cfg)?;
    let ask = prompt::is_terminal() && !yes;
    let name = match name {
        Some(n) => n.to_string(),
        None if ask => prompt::input("Name of the network", "home, vpn", Some("home"), |s| {
            valid_name(s)
                .then_some(())
                .ok_or("lowercase letters, digits and -".into())
        })?,
        None => return Err("give the network a name: sudo dotbox trust add home".into()),
    };
    if !valid_name(&name) {
        return Err(format!("{name:?}: lowercase letters, digits and -"));
    }
    if nets.iter().any(|n| n.name == name) {
        return Err(format!(
            "{name} is already trusted: sudo dotbox trust remove {name} first"
        ));
    }
    let ssh = ssh_address();
    let address = match address {
        Some(a) => a.trim().to_string(),
        None if ask => {
            let seen = ssh
                .as_deref()
                .map(|a| match last_seen(a, &read_logs()) {
                    Some(at) => format!("your SSH connection, seen by Traefik at {at} UTC"),
                    None => "your SSH connection, not seen by Traefik yet".into(),
                })
                .unwrap_or_else(|| "an address or a range".into());
            prompt::input("Address", &seen, ssh.as_deref(), check_allowed)?
        }
        None => ssh.clone().ok_or(
            "no SSH connection to read the address from: give it, sudo dotbox trust add home 198.51.100.7",
        )?,
    };
    check_allowed(&address)?;
    let policy = match policy {
        Some(p) => p.to_string(),
        None if ask => prompt::select(
            "Policy",
            "what Authelia asks from this network",
            POLICY_CHOICES,
        )?,
        None => DEFAULT_POLICY.into(),
    };
    let net = Network {
        name,
        address,
        policy,
    };
    check(&net)?;
    nets.push(net.clone());
    set_list(&mut cfg, &nets);
    let started = Instant::now();
    let restarted = apply(&cfg, &domain)?;
    say(
        "trusted",
        &format!(
            "{} ({}, {}){}",
            net.name,
            net.address,
            net.policy,
            if restarted {
                format!(
                    ", Authelia restarted, {:.1} s",
                    started.elapsed().as_secs_f64()
                )
            } else {
                String::new()
            }
        ),
    );
    Ok(())
}

/// La question de la fin de dotbox init (D290, D291): faire confiance à l'adresse de la connexion
/// SSH? No par défaut, l'adresse n'étant peut-être pas fixe. Oui: l'adresse proposée, modifiable,
/// puis la politique, comme trust add. Rien sans terminal ni connexion SSH, ni quand le réseau home
/// existe déjà ou que l'adresse est déjà dans un réseau de confiance (une connexion depuis
/// l'appareil VPN). Les autres réseaux, comme l'appareil VPN de wg-easy (D234), n'empêchent rien:
/// les deux vont ensemble (D293). Rend l'adresse et la politique, à poser ensuite par add_home.
pub fn ask_ssh(cfg: &Config) -> Result<Option<(String, String)>, String> {
    if !prompt::is_terminal() {
        return Ok(None);
    }
    let Some(ip) = ssh_address() else {
        return Ok(None);
    };
    let nets = list(cfg)?;
    if !should_offer(&nets, &ip) {
        return Ok(None);
    }
    let question = format!("Trust {ip}, the address you are connected from?");
    let hint = "the apps open without the Authelia login from it. No if this address can change: sudo dotbox trust add later";
    if !prompt::confirm(&question, hint)? {
        return Ok(None);
    }
    let address = prompt::input(
        "Address",
        "your SSH connection, or a range",
        Some(&ip),
        check_allowed,
    )?;
    let policy = prompt::select(
        "Policy",
        "what Authelia asks from this network",
        POLICY_CHOICES,
    )?;
    Ok(Some((address, policy)))
}

/// La question de init a-t-elle lieu d'être: pas de réseau home, et l'adresse dans aucun réseau.
fn should_offer(nets: &[Network], ip: &str) -> bool {
    !nets.iter().any(|n| n.name == HOME)
        && !ip
            .parse()
            .is_ok_and(|a| nets.iter().any(|n| contains(&n.address, a)))
}

/// Le réseau de la maison, choisi à la fin de dotbox init: comme trust add, sans question.
pub fn add_home(address: &str, policy: &str) -> Result<(), String> {
    add(Some(HOME), Some(address), Some(policy), true)
}

/// Un appareil du VPN de confiance (D234), ajouté par dotbox install wg-easy: comme trust add,
/// sans question.
pub fn add_device(name: &str, address: &str, policy: &str) -> Result<(), String> {
    add(Some(name), Some(address), Some(policy), true)
}

fn remove(name: &str) -> Result<(), String> {
    let (mut cfg, domain) = server()?;
    let mut nets = list(&cfg)?;
    let before = nets.len();
    nets.retain(|n| n.name != name);
    if nets.len() == before {
        return Err(format!(
            "no trusted network called {name}: sudo dotbox trust list"
        ));
    }
    set_list(&mut cfg, &nets);
    apply(&cfg, &domain)?;
    say(
        "removed",
        &format!("{name}: Authelia asks the usual way again"),
    );
    Ok(())
}

/// dotbox.yml écrit, puis les règles d'Authelia (redémarré seulement si elles changent) et la
/// porte web de Traefik (relue seule). Rend true si Authelia a redémarré.
fn apply(cfg: &Config, domain: &str) -> Result<bool, String> {
    if system::write_if_changed(config::PATH, &cfg.render()?, 0o644)? {
        say("write", &format!("{} ({KEY})", config::PATH));
    }
    traefik::write_web_route(domain)?;
    authelia::refresh_rules(cfg, domain)
}

fn show() -> Result<(), String> {
    let (cfg, _) = server()?;
    let nets = list(&cfg)?;
    let ssh = ssh_address();
    if nets.is_empty() {
        say("none", "no trusted network: everyone goes through Authelia");
    }
    let logs = read_logs();
    for n in &nets {
        let seen = last_seen(&n.address, &logs)
            .map(|t| format!("last seen {t} UTC"))
            .unwrap_or_else(|| "not seen in the last two days".into());
        say(
            &n.name,
            &format!("{:<20} {:<11} {seen}", n.address, n.policy),
        );
    }
    if let Some(ip) = ssh {
        let mine = nets
            .iter()
            .find(|n| ip.parse().is_ok_and(|a| contains(&n.address, a)));
        say(
            "you",
            &match mine {
                Some(n) => format!("{ip}, in {}", n.name),
                None => format!("{ip}, not trusted"),
            },
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(text: &str) -> Config {
        Config::parse(text).unwrap()
    }

    #[test]
    fn names() {
        assert!(valid_name("home"));
        assert!(valid_name("vpn-2"));
        assert!(!valid_name(""));
        assert!(!valid_name("Home"));
        assert!(!valid_name("-x"));
        assert!(!valid_name("a b"));
    }

    #[test]
    fn addresses() {
        assert!(check_address("198.51.100.7").is_ok());
        assert!(check_address("198.51.100.0/24").is_ok());
        assert!(check_address("10.8.0.2").is_ok());
        assert!(check_address("2001:db8:1::/48").is_ok());
        assert!(check_address("198.51.100.7/24").is_err(), "not the start");
        assert!(check_address("10.0.0.0/8").is_err(), "too wide");
        assert!(check_address("0.0.0.0/0").is_err());
        assert!(check_address("127.0.0.1").is_err());
        assert!(check_address("home").is_err());
        assert!(check_address("198.51.100.7/33").is_err());
    }

    #[test]
    fn ranges() {
        let r = |a| parse_range(a).unwrap();
        assert!(overlaps(r("172.18.0.0/16"), r("172.18.0.1")));
        assert!(overlaps(r("172.18.0.1"), r("172.18.0.0/16")));
        assert!(!overlaps(r("172.18.0.0/16"), r("172.19.0.1")));
        assert!(!overlaps(r("10.8.0.2"), r("2001:db8::1")));
        assert!(contains(
            "198.51.100.0/24",
            "198.51.100.42".parse().unwrap()
        ));
        assert!(!contains("198.51.100.7", "198.51.100.8".parse().unwrap()));
    }

    #[test]
    fn read_and_write() {
        let mut c = cfg("domain: example.com\n");
        assert!(list(&c).unwrap().is_empty());
        let nets = vec![
            Network {
                name: "home".into(),
                address: "198.51.100.7".into(),
                policy: "one_factor".into(),
            },
            Network {
                name: "vpn".into(),
                address: "10.8.0.2".into(),
                policy: "bypass".into(),
            },
        ];
        set_list(&mut c, &nets);
        let again = cfg(&c.render().unwrap());
        assert_eq!(list(&again).unwrap(), nets);
        set_list(&mut c, &[]);
        // plus aucun réseau: la liste reste dans le fichier, vide (D207)
        assert!(c.render().unwrap().contains("trusted_networks: []\n"));
    }

    #[test]
    fn policy_defaults_to_bypass() {
        let c = cfg("trusted_networks:\n  - name: home\n    address: 198.51.100.7\n");
        assert_eq!(list(&c).unwrap()[0].policy, "bypass");
    }

    #[test]
    fn a_wrong_entry_is_an_error() {
        for text in [
            "trusted_networks: home\n",
            "trusted_networks:\n  - name: home\n    address: 10.0.0.0/8\n",
            "trusted_networks:\n  - name: home\n    address: 198.51.100.7\n    policy: open\n",
            "trusted_networks:\n  - name: a\n    address: 198.51.100.7\n  - name: a\n    address: 198.51.100.8\n",
        ] {
            assert!(list(&cfg(text)).is_err(), "{text}");
        }
    }

    #[test]
    fn rules_for_authelia() {
        let nets = vec![
            Network {
                name: "home".into(),
                address: "198.51.100.7".into(),
                policy: "one_factor".into(),
            },
            Network {
                name: "vpn".into(),
                address: "10.8.0.2".into(),
                policy: "bypass".into(),
            },
        ];
        let r = authelia_rules(&nets, "example.com");
        assert!(r.contains(
            "- '198.51.100.7'\n      subject: 'group:admins'\n      policy: 'one_factor'"
        ));
        assert!(r.contains("- '10.8.0.2'\n      policy: 'bypass'"));
        assert_eq!(bypass_addresses(&nets), vec!["10.8.0.2".to_string()]);
    }

    #[test]
    fn init_offers_home_next_to_the_vpn() {
        let net = |name: &str, address: &str| Network {
            name: name.into(),
            address: address.into(),
            policy: "bypass".into(),
        };
        let vpn = vec![net("trust", "10.8.0.2/32")];
        // l'appareil VPN n'empêche pas la maison (D293)
        assert!(should_offer(&[], "198.51.100.7"));
        assert!(should_offer(&vpn, "198.51.100.7"));
        // connecté depuis l'appareil VPN: déjà de confiance
        assert!(!should_offer(&vpn, "10.8.0.2"));
        // la maison existe déjà, ou l'adresse est dans une plage de confiance
        assert!(!should_offer(&[net("home", "203.0.113.9")], "198.51.100.7"));
        assert!(!should_offer(
            &[net("office", "198.51.100.0/24")],
            "198.51.100.7"
        ));
    }

    #[test]
    fn the_ssh_client() {
        let env = "HOME=/root\0SSH_CONNECTION=198.51.100.7 51234 203.0.113.10 22\0TERM=xterm\0";
        assert_eq!(ssh_client(env).as_deref(), Some("198.51.100.7"));
        assert_eq!(
            ssh_client("SSH_CLIENT=2001:db8::7 51234 22\0").as_deref(),
            Some("2001:db8::7")
        );
        assert_eq!(ssh_client("HOME=/root\0"), None);
    }

    #[test]
    fn seen_in_the_access_log() {
        let log = r#"{"ClientHost":"198.51.100.7","StartUTC":"2026-11-29T05:06:01.123Z"}
{"ClientHost":"198.51.100.9","StartUTC":"2026-11-29T06:00:00Z"}
{"ClientHost":"198.51.100.7","StartUTC":"2026-11-29T04:00:00Z"}
not json"#
            .to_string();
        assert_eq!(
            last_seen("198.51.100.7", std::slice::from_ref(&log)).as_deref(),
            Some("2026-11-29 05:06")
        );
        assert_eq!(
            last_seen("198.51.100.0/24", &[log]).as_deref(),
            Some("2026-11-29 06:00")
        );
    }
}
