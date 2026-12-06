//! wg-easy, le VPN du catalogue (Journal, étape 20, D233, D234). Une app comme les autres, sauf
//! qu'elle tourne sur le réseau du serveur: Traefik voit l'adresse de chaque appareil du VPN
//! (10.8.0.x), qui peut alors être un réseau de confiance (dotbox trust).
//!
//! Dotbox remplit lui-même l'assistant de wg-easy par son API (le compte de l'utilisateur de
//! dotbox.yml, son mot de passe gardé dans /opt/dotbox/secrets, jamais dans compose.yml), pose
//! ses règles de pare-feu dans les hooks de wg-easy (côté nftables, comme Docker: l'image écrit
//! sinon dans les tables iptables-legacy, J436), et crée l'appareil de confiance proposé par
//! dotbox install wg-easy.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{Value, json};

use crate::out::say;
use crate::{secrets, system, trust};

pub const APP: &str = "wg-easy";
/// l'interface web de wg-easy, sur la passerelle du réseau dotbox (HOST dans le manifest)
const UI_PORT: u16 = 51821;
/// le port des appareils, celui que wg-easy écoute en UDP
const VPN_PORT: u16 = 51820;
/// la plage des appareils de wg-easy, par défaut
pub const RANGE: &str = "10.8.0.0/24";
/// le mot de passe du compte de wg-easy (D234)
pub const SECRET: &str = "wg-easy_password";

/// Une réponse de l'API de wg-easy: son code et son corps.
struct Answer {
    status: u16,
    location: Option<String>,
    body: String,
}

/// Une requête HTTP/1.1 à l'interface de wg-easy, sur la passerelle du réseau dotbox: elle n'y
/// écoute que là, sans Authelia devant (Authelia garde son adresse publique).
fn request(
    gateway: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
    auth: Option<&str>,
) -> Result<Answer, String> {
    let addr = format!("{gateway}:{UI_PORT}");
    let sock: std::net::SocketAddr = addr
        .parse()
        .map_err(|e| format!("wg-easy at {addr}: {e}"))?;
    let mut s = TcpStream::connect_timeout(&sock, Duration::from_secs(5))
        .map_err(|e| format!("cannot reach wg-easy at {addr}: {e}"))?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(30)));
    let payload = body.map(|b| b.to_string()).unwrap_or_default();
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAccept: application/json\r\n"
    );
    if let Some(a) = auth {
        head.push_str(&format!("Authorization: Basic {a}\r\n"));
    }
    if body.is_some() {
        head.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload.len()
        ));
    }
    head.push_str("\r\n");
    s.write_all(head.as_bytes())
        .and_then(|_| s.write_all(payload.as_bytes()))
        .map_err(|e| format!("cannot talk to wg-easy: {e}"))?;
    let mut raw = Vec::new();
    s.read_to_end(&mut raw)
        .map_err(|e| format!("no answer from wg-easy: {e}"))?;
    parse_answer(&raw)
}

/// Le code, l'adresse d'une redirection et le corps d'une réponse HTTP/1.1 (en morceaux ou non).
fn parse_answer(raw: &[u8]) -> Result<Answer, String> {
    let text = String::from_utf8_lossy(raw);
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or("an incomplete answer from wg-easy")?;
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or("an unexpected answer from wg-easy")?;
    let mut location = None;
    let mut chunked = false;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            let k = k.trim().to_ascii_lowercase();
            if k == "location" {
                location = Some(v.trim().to_string());
            } else if k == "transfer-encoding" && v.to_ascii_lowercase().contains("chunked") {
                chunked = true;
            }
        }
    }
    let body = if chunked {
        dechunk(body)
    } else {
        body.to_string()
    };
    Ok(Answer {
        status,
        location,
        body,
    })
}

fn dechunk(mut rest: &str) -> String {
    let mut out = String::new();
    while let Some((size, after)) = rest.split_once("\r\n") {
        let n = usize::from_str_radix(size.split(';').next().unwrap_or("").trim(), 16).unwrap_or(0);
        if n == 0 || after.len() < n {
            break;
        }
        out.push_str(&after[..n]);
        rest = after[n..].trim_start_matches("\r\n");
    }
    out
}

fn basic(user: &str, password: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"))
}

/// L'appel, et son corps en JSON si le code est bon.
fn call(
    gateway: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
    auth: &str,
) -> Result<Value, String> {
    let a = request(gateway, method, path, body, Some(auth))?;
    if !(200..300).contains(&a.status) {
        return Err(format!(
            "wg-easy answered {} to {method} {path}: {}",
            a.status,
            a.body.chars().take(200).collect::<String>()
        ));
    }
    Ok(serde_json::from_str(&a.body).unwrap_or(Value::Null))
}

/// L'interface du serveur vers Internet (« enp1s0 »): celle de la route par défaut.
pub fn public_device() -> Result<String, String> {
    let out = system::run("ip", &["-4", "route", "show", "default"])?;
    parse_default_device(&out).ok_or("no default route: which interface goes to Internet?".into())
}

pub fn parse_default_device(route: &str) -> Option<String> {
    let mut words = route.split_whitespace();
    while let Some(w) = words.next() {
        if w == "dev" {
            return words.next().map(String::from);
        }
    }
    None
}

/// Les règles de pare-feu de wg-easy, côté nftables (iptables-nft, dans l'image), posées à
/// chaque démarrage de wg0 et retirées à son arrêt (D233, 20.13):
/// 1. un appareil sort vers Internet par l'interface publique (le profil complet), masqué;
/// 2. et reçoit les réponses;
/// 3. il ne joint aucun container en direct: seulement ce que Docker redirige (Traefik sur 80 et
///    443, les ports publiés), donc les apps derrière Authelia;
/// 4. ni ce qui écoute sur la passerelle du réseau dotbox (l'interface de wg-easy, sans Authelia).
pub fn hook_rules(device: &str, gateway: &str) -> Vec<(&'static str, String)> {
    vec![
        (
            "filter",
            format!("DOCKER-USER -i {{{{interface}}}} -o {device} -j ACCEPT"),
        ),
        (
            "filter",
            "DOCKER-USER -o {{interface}} -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT"
                .to_string(),
        ),
        (
            "filter",
            "DOCKER-USER -i {{interface}} -m conntrack ! --ctstate DNAT -j DROP".to_string(),
        ),
        (
            "filter",
            format!("INPUT -i {{{{interface}}}} -d {gateway} -j DROP"),
        ),
        (
            "nat",
            format!("POSTROUTING -s {{{{ipv4Cidr}}}} -o {device} -j MASQUERADE"),
        ),
    ]
}

/// PostUp: chaque règle retirée puis ajoutée (un arrêt brutal ne laisse pas de doublon).
/// PostDown: chaque règle retirée.
pub fn hooks(device: &str, gateway: &str) -> (String, String) {
    let rules = hook_rules(device, gateway);
    // wg-quick lance ses hooks avec set -e: une règle absente ne doit pas tout arrêter
    let del = |t: &str, r: &str| format!("iptables-nft -t {t} -D {r} 2>/dev/null || true");
    let up = rules
        .iter()
        .map(|(t, r)| format!("{}; iptables-nft -t {t} -A {r}", del(t, r)))
        .collect::<Vec<_>>()
        .join("; ");
    let down = rules
        .iter()
        .map(|(t, r)| del(t, r))
        .collect::<Vec<_>>()
        .join("; ");
    (format!("{up};"), format!("{down};"))
}

/// Les règles que wg-easy pose par défaut, dans les tables iptables-legacy (J436): retirées une
/// fois, quand dotbox pose les siennes.
const LEGACY_DEFAULTS: &[&str] = &[
    "-t filter -D INPUT -p udp -m udp --dport {port} -j ACCEPT",
    "-t filter -D FORWARD -i wg0 -j ACCEPT",
    "-t filter -D FORWARD -o wg0 -j ACCEPT",
    "-t nat -D POSTROUTING -s 10.8.0.0/24 -o eth0 -j MASQUERADE",
];

/// Les règles par défaut de wg-easy retirées des tables iptables-legacy, si elles y sont encore
/// (posées à son premier démarrage, avant les hooks de dotbox).
fn drop_legacy() {
    for r in LEGACY_DEFAULTS {
        let r = r.replace("{port}", &VPN_PORT.to_string());
        let mut args = vec!["exec", APP, "iptables-legacy"];
        args.extend(r.split_whitespace());
        let _ = system::run("docker", &args);
    }
}

/// Attend que l'interface de wg-easy réponde, et rend sa première réponse.
fn first_answer(gateway: &str) -> Result<Answer, String> {
    let start = Instant::now();
    loop {
        match request(gateway, "GET", "/", None, None) {
            Ok(a) => return Ok(a),
            Err(e) if start.elapsed() > Duration::from_secs(60) => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_secs(2)),
        }
    }
}

/// L'assistant de wg-easy rempli par dotbox au premier démarrage (D234), puis ses hooks de
/// pare-feu, à chaque install (rien ne change s'ils y sont déjà). `host`: l'adresse que les
/// appareils joignent (wg-easy.<domaine>).
pub fn setup(user: &str, host: &str) -> Result<(), String> {
    let gateway = crate::serve::gateway()?;
    let first = first_answer(&gateway)?;
    let pending = first
        .location
        .as_deref()
        .is_some_and(|l| l.contains("/setup"));
    if pending {
        // le mot de passe d'Authelia de l'utilisateur, s'il est gardé: un seul à retenir
        if secrets::read(SECRET).is_none() {
            let pw = secrets::read(&crate::authelia::password_secret(user))
                .filter(|p| p.len() >= 12)
                .map(Ok)
                .unwrap_or_else(|| secrets::random(32))?;
            secrets::store(SECRET, &pw)?;
            say("create", &secrets::path(SECRET));
        }
        let pw = secrets::read(SECRET).ok_or("the wg-easy password is missing")?;
        let a = request(
            &gateway,
            "POST",
            "/api/setup/2",
            Some(&json!({ "username": user, "password": pw, "confirmPassword": pw })),
            None,
        )?;
        if !(200..300).contains(&a.status) {
            return Err(format!(
                "wg-easy refused its account ({}): {}",
                a.status, a.body
            ));
        }
        let a = request(
            &gateway,
            "POST",
            "/api/setup/4",
            Some(&json!({ "host": host, "port": VPN_PORT })),
            None,
        )?;
        if !(200..300).contains(&a.status) {
            return Err(format!(
                "wg-easy refused its address ({}): {}",
                a.status, a.body
            ));
        }
        say(
            "setup",
            &format!("wg-easy: account {user}, devices join {host}:{VPN_PORT}"),
        );
    }
    let Some(pw) = secrets::read(SECRET) else {
        // son assistant fait à la main, avant Dotbox: dotbox n'a pas de compte pour ses hooks
        say(
            "check",
            "wg-easy was set up by hand: no account for Dotbox, its firewall rules stay wg-easy's",
        );
        return Ok(());
    };
    let auth = basic(user, &pw);
    let (up, down) = hooks(&public_device()?, &gateway);
    let now = call(&gateway, "GET", "/api/admin/hooks", None, &auth)?;
    let current = now["postUp"].as_str() == Some(up.as_str())
        && now["postDown"].as_str() == Some(down.as_str());
    let wg0 = || system::run("ip", &["link", "show", "wg0"]).is_ok();
    if current && wg0() {
        drop_legacy();
        say("check", "wg-easy: its firewall rules (nftables)");
        return Ok(());
    }
    if !current {
        // wg-easy enregistre les hooks puis relit wg0: une erreur 500 quand wg0 est tombé (un
        // hook d'avant qui a échoué), alors qu'ils sont bien enregistrés
        let saved = call(
            &gateway,
            "POST",
            "/api/admin/hooks",
            Some(&json!({ "preUp": "", "postUp": up, "preDown": "", "postDown": down })),
            &auth,
        );
        if let Err(e) = saved {
            let now = call(&gateway, "GET", "/api/admin/hooks", None, &auth)?;
            if now["postUp"].as_str() != Some(up.as_str()) {
                return Err(e);
            }
        }
    }
    // wg0 relancé avec ses hooks, sinon le container entier
    if call(
        &gateway,
        "POST",
        "/api/admin/interface/restart",
        None,
        &auth,
    )
    .is_err()
        || !wg0()
    {
        system::run("docker", &["restart", APP])?;
        say("restart", APP);
        first_answer(&gateway)?;
        let start = Instant::now();
        while !wg0() && start.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    if !wg0() {
        return Err("wg0 did not come back: see dotbox logs wg-easy".into());
    }
    drop_legacy();
    say(
        "write",
        "wg-easy: its firewall rules (nftables), wg0 restarted",
    );
    Ok(())
}

/// Un appareil de confiance (D234): créé dans wg-easy, son adresse 10.8.0.x ajoutée aux réseaux
/// de confiance, sa configuration écrite dans le dossier de l'utilisateur
/// (~/wireguard/<nom>.conf, lisible par lui seul). Rend le chemin du fichier.
pub fn add_device(user: &str, name: &str, policy: &str) -> Result<String, String> {
    let gateway = crate::serve::gateway()?;
    let pw = secrets::read(SECRET).ok_or(
        "wg-easy has no account for Dotbox: it was set up by hand, create the device in wg-easy",
    )?;
    let auth = basic(user, &pw);
    // un nom par appareil: le fichier ~/wireguard/<nom>.conf et la ligne de trust en dépendent
    let all = call(&gateway, "GET", "/api/client", None, &auth)?;
    if all
        .as_array()
        .is_some_and(|l| l.iter().any(|c| c["name"].as_str() == Some(name)))
    {
        return Err(format!(
            "wg-easy already has a device named {name}: give another name"
        ));
    }
    let made = call(
        &gateway,
        "POST",
        "/api/client",
        Some(&json!({ "name": name, "expiresAt": null })),
        &auth,
    )?;
    let id = made["clientId"]
        .as_u64()
        .ok_or("wg-easy did not give the new device's number")?;
    let client = call(&gateway, "GET", &format!("/api/client/{id}"), None, &auth)?;
    let address = client["ipv4Address"]
        .as_str()
        .ok_or("wg-easy did not give the new device's address")?
        .to_string();
    say("create", &format!("wg-easy: the device {name} ({address})"));
    let conf = request(
        &gateway,
        "GET",
        &format!("/api/client/{id}/configuration"),
        None,
        Some(&auth),
    )?;
    if conf.status != 200 || !conf.body.contains("[Interface]") {
        return Err(format!("wg-easy did not give {name}'s configuration"));
    }
    trust::add_device(name, &format!("{address}/32"), policy)?;
    let path = write_conf(user, name, &conf.body)?;
    say(
        "write",
        &format!("{path} (its private key: readable by {user} only)"),
    );
    Ok(path)
}

/// Le dossier de l'utilisateur, lu dans /etc/passwd.
fn home(user: &str) -> Result<String, String> {
    let passwd = std::fs::read_to_string("/etc/passwd")
        .map_err(|e| format!("cannot read /etc/passwd: {e}"))?;
    passwd
        .lines()
        .find_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            (f.len() > 5 && f[0] == user).then(|| f[5].to_string())
        })
        .ok_or(format!("no home folder for {user}"))
}

fn write_conf(user: &str, name: &str, text: &str) -> Result<String, String> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let (uid, gid) = system::user_ids(user)?;
    let dir = format!("{}/wireguard", home(user)?);
    if !Path::new(&dir).exists() {
        std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {dir}: {e}"))?;
    }
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("cannot set the permissions of {dir}: {e}"))?;
    std::os::unix::fs::chown(&dir, Some(uid), Some(gid))
        .map_err(|e| format!("cannot give {dir} to {user}: {e}"))?;
    let path = format!("{dir}/{name}.conf");
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| format!("cannot write {path}: {e}"))?;
    f.write_all(text.as_bytes())
        .map_err(|e| format!("cannot write {path}: {e}"))?;
    std::os::unix::fs::chown(&path, Some(uid), Some(gid))
        .map_err(|e| format!("cannot give {path} to {user}: {e}"))?;
    Ok(path)
}

/// Un appareil du VPN est déjà de confiance: dotbox install wg-easy ne le propose plus.
pub fn has_trusted_device(cfg: &crate::config::Config) -> bool {
    trust::list(cfg).is_ok_and(|nets| {
        nets.iter().any(|n| {
            n.address
                .split('/')
                .next()
                .and_then(|a| a.parse().ok())
                .is_some_and(|ip| trust::contains(RANGE, ip))
        })
    })
}

/// Le QR code d'une configuration, pour l'app WireGuard d'un téléphone, en demi-blocs: deux
/// rangées du code par ligne du terminal.
pub fn qr(text: &str) -> Result<String, String> {
    let code = qrcode::QrCode::new(text.as_bytes()).map_err(|e| format!("QR code: {e}"))?;
    Ok(code
        .render::<qrcode::render::unicode::Dense1x2>()
        .dark_color(qrcode::render::unicode::Dense1x2::Light)
        .light_color(qrcode::render::unicode::Dense1x2::Dark)
        .quiet_zone(true)
        .build())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_device() {
        let r = "default via 203.0.113.1 dev enp1s0 proto dhcp src 203.0.113.10 metric 1002\n";
        assert_eq!(parse_default_device(r).as_deref(), Some("enp1s0"));
        assert_eq!(parse_default_device(""), None);
    }

    #[test]
    fn answers() {
        let a = parse_answer(b"HTTP/1.1 302 Found\r\nLocation: /setup/1\r\n\r\n").unwrap();
        assert_eq!((a.status, a.location.as_deref()), (302, Some("/setup/1")));
        let a = parse_answer(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n7\r\n{\"a\":1}\r\n0\r\n\r\n",
        )
        .unwrap();
        assert_eq!(a.body, "{\"a\":1}");
        let a = parse_answer(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n[]").unwrap();
        assert_eq!(a.body, "[]");
    }

    #[test]
    fn hooks_with_nftables() {
        let (up, down) = hooks("enp1s0", "172.18.0.1");
        // chaque règle retirée avant d'être posée: pas de doublon après un arrêt brutal
        assert!(up.starts_with(
            "iptables-nft -t filter -D DOCKER-USER -i {{interface}} -o enp1s0 -j ACCEPT 2>/dev/null || true; iptables-nft -t filter -A DOCKER-USER -i {{interface}} -o enp1s0 -j ACCEPT;"
        ));
        assert!(
            up.contains("-A DOCKER-USER -i {{interface}} -m conntrack ! --ctstate DNAT -j DROP")
        );
        assert!(up.contains("-A INPUT -i {{interface}} -d 172.18.0.1 -j DROP"));
        assert!(up.contains("-t nat -A POSTROUTING -s {{ipv4Cidr}} -o enp1s0 -j MASQUERADE"));
        assert!(!down.contains(" -A "));
        assert_eq!(down.matches(" -D ").count(), 5);
        assert_eq!(down.matches("|| true").count(), 5);
        assert!(!up.contains("iptables ") && !up.contains("legacy"));
    }

    #[test]
    fn qr_code() {
        let q = qr("[Interface]\nAddress = 10.8.0.2/32\n").unwrap();
        assert!(q.lines().count() > 10);
    }
}
