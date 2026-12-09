//! `sudo dotbox add <compose.yml> --name <app>` (Journal, 14.3): un compose devient un manifest
//! dans /opt/dotbox/apps/<app>.yml (apps locales, même format que le catalogue), que
//! `dotbox install` trouve avant le catalogue. En root (D80): un compose peut monter n'importe
//! quel dossier du serveur. Plusieurs services (Q156): celui du port web est l'app, les autres
//! deviennent ses services:, comme la base de Jellystat (D159).

use crate::catalog;
use crate::system;
use serde_yaml_ng::Value;
use std::path::{Path, PathBuf};

/// Les apps ajoutées avec dotbox add.
pub const LOCAL: &str = "/opt/dotbox/apps";

/// Des clés du service qui n'ont pas leur place dans un manifest, et que DOTBOX remplace.
const IGNORED: &[&str] = &[
    "container_name",
    "restart",
    "networks",
    "labels",
    "ports",
    "expose",
    "hostname",
    "logging",
    "depends_on",
];

/// Ce qu'un service à côté de l'app peut garder: le reste est refusé.
const SIDE_KEYS: &[&str] = &[
    "image",
    "environment",
    "volumes",
    "command",
    "healthcheck",
    "shm_size",
];

/// Les services à côté de l'app, au plus (catalog::parse_services).
const MAX_SIDE: usize = 4;

/// Ce que add a lu et écrit, pour l'écran.
#[derive(Debug, PartialEq)]
pub struct Added {
    pub service: String,
    pub image: String,
    /// les services à côté de l'app: (nom, image)
    pub alongside: Vec<(String, String)>,
    /// un container_name d'un service, écrit dans l'environnement, remplacé par son nom
    pub renamed: Vec<String>,
    pub port: u16,
    pub manifest: String,
    /// les dossiers du compose rangés dans /opt/<app> (« ./data → data »)
    pub moved: Vec<String>,
    pub ignored: Vec<String>,
}

/// Le port du container dans « 8080:80 », « 80 », « 127.0.0.1:8080:80/tcp » ou { target: 80 }.
fn container_port(v: &Value) -> Option<u16> {
    match v {
        Value::Number(n) => n.as_u64().and_then(|n| u16::try_from(n).ok()),
        Value::String(s) => {
            let s = s.split('/').next()?;
            s.rsplit(':').next()?.parse().ok()
        }
        Value::Mapping(m) => container_port(m.get("target")?),
        _ => None,
    }
}

/// Un nom de dossier sous /opt/<app> à partir d'un volume du compose (« ./data », « db »,
/// « /srv/photos »): le dernier morceau, en minuscules.
fn folder(src: &str) -> String {
    let last = src
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default();
    let f: String = last
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let f = f.trim_matches('-').to_string();
    if f.is_empty() { "data".into() } else { f }
}

/// Un volume du compose en volume de manifest: /data reste tel quel (mêmes chemins, hardlinks),
/// le reste va dans /opt/<app>/<dossier>.
fn volume(
    v: &Value,
    moved: &mut Vec<String>,
    taken: &mut Vec<(String, String)>,
    service: &str,
) -> Result<String, String> {
    let (src, dst, ro) = match v {
        Value::String(s) => {
            let p: Vec<&str> = s.split(':').collect();
            match p.as_slice() {
                [d] => (String::new(), d.to_string(), false),
                [s, d] => (s.to_string(), d.to_string(), false),
                [s, d, o] => (
                    s.to_string(),
                    d.to_string(),
                    o.split(',').any(|x| x == "ro"),
                ),
                _ => return Err(format!("volume {s:?}: not understood")),
            }
        }
        Value::Mapping(m) => {
            let get = |k: &str| m.get(k).and_then(Value::as_str).unwrap_or_default();
            let ro = m.get("read_only").and_then(Value::as_bool).unwrap_or(false);
            (get("source").to_string(), get("target").to_string(), ro)
        }
        _ => return Err("a volume must be text or a mapping".into()),
    };
    if !dst.starts_with('/') {
        return Err(format!(
            "volume {dst:?}: the container path must be absolute"
        ));
    }
    let ro = if ro { ":ro" } else { "" };
    if catalog::in_data(&src) && src == dst {
        return Ok(format!("{src}:{dst}{ro}"));
    }
    // un volume sans dossier du serveur (anonyme): son nom vient du chemin du container
    let mut name = folder(if src.is_empty() { &dst } else { &src });
    // le même nom de dossier pour deux services: celui qui arrive après prend son nom devant
    if taken.iter().any(|(f, s)| *f == name && s != service) {
        name = folder(&format!("{service}-{name}"));
    }
    if !taken.iter().any(|(f, s)| *f == name && s == service) {
        taken.push((name.clone(), service.to_string()));
    }
    moved.push(format!(
        "{} → {name}",
        if src.is_empty() { &dst } else { &src }
    ));
    Ok(format!("{name}:{dst}{ro}"))
}

/// L'environnement du compose: une liste « K=V » ou une table.
fn environment(v: Option<&Value>) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    let text = |v: &Value| match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Null => Some(String::new()),
        _ => None,
    };
    match v {
        None | Some(Value::Null) => {}
        Some(Value::Sequence(items)) => {
            for i in items {
                let s = i.as_str().ok_or("environment: every entry must be K=V")?;
                let (k, v) = s.split_once('=').unwrap_or((s, ""));
                out.push((k.to_string(), v.to_string()));
            }
        }
        Some(Value::Mapping(m)) => {
            for (k, v) in m {
                let k = k.as_str().ok_or("environment: every name must be text")?;
                let v =
                    text(v).ok_or_else(|| format!("environment {k}: the value must be text"))?;
                out.push((k.to_string(), v));
            }
        }
        _ => return Err("environment: a list or a mapping".into()),
    }
    for (k, v) in &out {
        if v.contains("${") || v.starts_with('$') {
            return Err(format!(
                "environment {k}={v}: Dotbox does not read .env files, write the value itself"
            ));
        }
    }
    Ok(out)
}

/// Le manifest d'un compose, vérifié par le même lecteur que le catalogue.
pub fn manifest(compose: &str, name: &str, port: Option<u16>, from: &str) -> Result<Added, String> {
    let doc: Value =
        serde_yaml_ng::from_str(compose).map_err(|e| format!("not a compose file: {e}"))?;
    let services = doc
        .get("services")
        .and_then(Value::as_mapping)
        .ok_or("not a compose file: no services")?;
    let names: Vec<String> = services
        .keys()
        .filter_map(|k| k.as_str().map(String::from))
        .collect();
    if names.is_empty() {
        return Err("not a compose file: no services".into());
    }
    if names.len() > MAX_SIDE + 1 {
        return Err(format!(
            "{} services ({}): Dotbox takes the app and {MAX_SIDE} services alongside at most",
            names.len(),
            names.join(", ")
        ));
    }
    let service = main_service(services, &names, name)?;
    let s = services
        .get(service.as_str())
        .and_then(Value::as_mapping)
        .ok_or_else(|| format!("service {service}: empty"))?;
    let mut ignored = Vec::new();
    for k in s.keys().filter_map(Value::as_str) {
        match k {
            "image" | "environment" | "volumes" => {}
            k if IGNORED.contains(&k) => ignored.push(k.to_string()),
            k => {
                return Err(format!(
                    "service {service}: {k} is not supported yet by Dotbox manifests"
                ));
            }
        }
    }
    let image = s
        .get("image")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("service {service}: no image (build is not supported)"))?
        .to_string();
    let port = match port {
        Some(p) => p,
        None => s
            .get("ports")
            .or_else(|| s.get("expose"))
            .and_then(Value::as_sequence)
            .and_then(|p| p.first())
            .and_then(container_port)
            .ok_or("no web port in the compose: give it with --port")?,
    };
    let mut env = environment(s.get("environment"))?;
    for (k, v) in [("PUID", "{{uid}}"), ("PGID", "{{gid}}"), ("TZ", "{{tz}}")] {
        if !env.iter().any(|(e, _)| e == k) {
            env.push((k.to_string(), v.to_string()));
        }
    }
    let mut moved = Vec::new();
    let mut taken = Vec::new();
    let mut vols = Vec::new();
    if let Some(v) = s.get("volumes") {
        for item in v.as_sequence().ok_or("volumes: a list")? {
            vols.push(volume(item, &mut moved, &mut taken, &service)?);
        }
    }
    let mut side = Vec::new();
    for n in names.iter().filter(|n| **n != service) {
        side.push(side_service(
            n,
            services.get(n.as_str()),
            &mut moved,
            &mut taken,
            &mut ignored,
        )?);
    }
    // l'app joint ses services par leur nom (db), pas par le container_name du compose:
    // DOTBOX les appelle <app>-<service>
    let names_of: Vec<(String, String)> = side
        .iter()
        .filter_map(|sd| {
            sd.container_name
                .clone()
                .filter(|cn| *cn != sd.name)
                .map(|cn| (cn, sd.name.clone()))
        })
        .collect();
    let mut renamed = Vec::new();
    for (cn, to) in &names_of {
        let mut hit = false;
        let all = env
            .iter_mut()
            .chain(side.iter_mut().flat_map(|sd| sd.env.iter_mut()));
        for (_, v) in all {
            if let Some(n) = replace_host(v, cn, to) {
                *v = n;
                hit = true;
            }
        }
        if hit {
            renamed.push(format!("{cn} → {to}"));
        }
    }
    let q = |t: &str| serde_json::to_string(t).unwrap_or_default();
    let mut y = format!(
        "# Added by dotbox add from {from}. Read it before dotbox install {name}.\n\
         # Same format as the catalog: the {{{{...}}}} values are filled in at install time.\n\
         name: {name}\n\
         description: {}\n\
         min_dotbox: {}\n\
         image: {}\n\
         port: {port}\n\
         access: two_factor\n",
        q(&format!("Added with dotbox add ({service})")),
        env!("CARGO_PKG_VERSION"),
        q(&image),
    );
    y += "env:\n";
    for (k, v) in &env {
        y += &format!("  {k}: {}\n", q(v));
    }
    if !vols.is_empty() {
        y += "volumes:\n";
        for v in &vols {
            y += &format!("  - {}\n", q(v));
        }
    }
    if !side.is_empty() {
        y += "services:\n";
        for sd in &side {
            y += &format!("  {}:\n    image: {}\n", sd.name, q(&sd.image));
            if let Some(sz) = &sd.shm_size {
                y += &format!("    shm_size: {sz}\n");
            }
            if !sd.command.is_empty() {
                let c: Vec<String> = sd.command.iter().map(|a| q(a)).collect();
                y += &format!("    command: [{}]\n", c.join(", "));
            }
            if !sd.env.is_empty() {
                y += "    env:\n";
                for (k, v) in &sd.env {
                    y += &format!("      {k}: {}\n", q(v));
                }
            }
            if !sd.volumes.is_empty() {
                y += "    volumes:\n";
                for v in &sd.volumes {
                    y += &format!("      - {}\n", q(v));
                }
            }
            let h: Vec<String> = sd.health.iter().map(|a| q(a)).collect();
            y += &format!("    health: [{}]\n", h.join(", "));
        }
    }
    // dans l'ordre du compose, chaque clé une fois
    let mut seen = Vec::new();
    ignored.retain(|k| {
        let first = !seen.contains(k);
        seen.push(k.clone());
        first
    });
    let m = catalog::parse(&y)?;
    if m.name != name {
        return Err(format!("{name:?} is not an app name"));
    }
    Ok(Added {
        service,
        image,
        alongside: side.into_iter().map(|sd| (sd.name, sd.image)).collect(),
        renamed,
        port,
        manifest: y,
        moved,
        ignored,
    })
}

/// Un nom de container remplacé dans une valeur, seulement là où c'est un nom d'hôte entier
/// (« immich_postgres », « immich_postgres:5432 »), jamais un schéma (« redis:// »).
fn replace_host(v: &str, from: &str, to: &str) -> Option<String> {
    let host = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    let mut out = String::new();
    let mut rest = v;
    let mut hit = false;
    while let Some(i) = rest.find(from) {
        // le caractère d'avant: dans ce qui reste, ou à la fin de ce qui est déjà écrit
        let before = if i > 0 {
            rest[..i].chars().last()
        } else {
            out.chars().last()
        };
        let after = &rest[i + from.len()..];
        let whole = !before.is_some_and(host)
            && !after.chars().next().is_some_and(host)
            && !after.starts_with("://");
        out.push_str(&rest[..i]);
        out.push_str(if whole { to } else { from });
        hit |= whole;
        rest = after;
    }
    out.push_str(rest);
    hit.then_some(out)
}

/// L'app parmi les services du compose: le seul, celui qui porte le nom donné, ou le seul qui
/// a un port web. Les autres tournent à côté.
fn main_service(
    services: &serde_yaml_ng::Mapping,
    names: &[String],
    name: &str,
) -> Result<String, String> {
    if names.len() == 1 {
        return Ok(names[0].clone());
    }
    if names.iter().any(|n| n == name) {
        return Ok(name.to_string());
    }
    let web: Vec<&String> = names
        .iter()
        .filter(|n| {
            services
                .get(n.as_str())
                .is_some_and(|s| s.get("ports").is_some() || s.get("expose").is_some())
        })
        .collect();
    match web.as_slice() {
        [one] => Ok((*one).clone()),
        _ => Err(format!(
            "{} services ({}), {} with a port: which one is the app? Name the app after it (--name <service>)",
            names.len(),
            names.join(", "),
            web.len()
        )),
    }
}

/// Un service à côté de l'app, tel que add le range dans services:.
struct Side {
    name: String,
    image: String,
    container_name: Option<String>,
    env: Vec<(String, String)>,
    volumes: Vec<String>,
    command: Vec<String>,
    health: Vec<String>,
    shm_size: Option<String>,
}

fn side_service(
    name: &str,
    v: Option<&Value>,
    moved: &mut Vec<String>,
    taken: &mut Vec<(String, String)>,
    ignored: &mut Vec<String>,
) -> Result<Side, String> {
    let s = v
        .and_then(Value::as_mapping)
        .ok_or_else(|| format!("service {name}: empty"))?;
    for k in s.keys().filter_map(Value::as_str) {
        if IGNORED.contains(&k) {
            ignored.push(k.to_string());
        } else if !SIDE_KEYS.contains(&k) {
            return Err(format!(
                "service {name}: {k} is not supported yet by Dotbox manifests"
            ));
        }
    }
    let image = s
        .get("image")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("service {name}: no image (build is not supported)"))?
        .to_string();
    let env = environment(s.get("environment")).map_err(|e| format!("service {name}: {e}"))?;
    let mut volumes = Vec::new();
    if let Some(v) = s.get("volumes") {
        for item in v
            .as_sequence()
            .ok_or_else(|| format!("service {name}: volumes: a list"))?
        {
            let vol =
                volume(item, moved, taken, name).map_err(|e| format!("service {name}: {e}"))?;
            // une base garde ses fichiers dans les dossiers de l'app, jamais dans /data
            if vol.starts_with('/') {
                return Err(format!(
                    "service {name}: volume {vol}: a service alongside keeps its files in the app's folders, not in /data"
                ));
            }
            volumes.push(vol);
        }
    }
    let command = match s.get("command") {
        None => Vec::new(),
        Some(Value::Sequence(items)) => items
            .iter()
            .map(|i| match i {
                Value::String(t) => Ok(t.clone()),
                Value::Number(n) => Ok(n.to_string()),
                _ => Err(format!(
                    "service {name}: command: every argument must be text"
                )),
            })
            .collect::<Result<_, _>>()?,
        Some(Value::String(t)) if !t.contains(['"', '\'', '\\']) => {
            t.split_whitespace().map(String::from).collect()
        }
        Some(_) => {
            return Err(format!(
                "service {name}: command: write it as a list, one argument each ([\"--flag\", \"value\"])"
            ));
        }
    };
    let shm_size = match s.get("shm_size") {
        None => None,
        Some(Value::String(t)) => Some(t.to_ascii_lowercase()),
        Some(Value::Number(n)) => Some(format!("{n}b")),
        Some(_) => return Err(format!("service {name}: shm_size: a size like 512mb")),
    };
    Ok(Side {
        name: name.to_string(),
        image,
        container_name: s
            .get("container_name")
            .and_then(Value::as_str)
            .map(String::from),
        env,
        volumes,
        command,
        health: health(name, s.get("healthcheck"))?,
        shm_size,
    })
}

/// Le healthcheck d'un service, en arguments: l'app ne démarre que quand il est healthy, donc
/// il en faut un. « CMD-SHELL » passe par sh -c, comme Docker le fait.
fn health(name: &str, v: Option<&Value>) -> Result<Vec<String>, String> {
    let missing = || {
        format!(
            "service {name}: no healthcheck, and the app starts once its services are healthy. Add one to the compose (healthcheck: test: [\"CMD\", \"pg_isready\", \"-U\", \"postgres\"] for PostgreSQL), then dotbox add again"
        )
    };
    let h = v.and_then(Value::as_mapping).ok_or_else(missing)?;
    if h.get("disable").and_then(Value::as_bool) == Some(true) {
        return Err(missing());
    }
    let args: Vec<String> = match h.get("test") {
        Some(Value::String(t)) => vec!["sh".into(), "-c".into(), t.clone()],
        Some(Value::Sequence(items)) => {
            let items: Vec<String> = items
                .iter()
                .map(|i| match i {
                    Value::String(t) => Ok(t.clone()),
                    Value::Number(n) => Ok(n.to_string()),
                    _ => Err(format!(
                        "service {name}: healthcheck: every argument must be text"
                    )),
                })
                .collect::<Result<_, _>>()?;
            match items.split_first() {
                Some((first, rest)) if first == "CMD" && !rest.is_empty() => rest.to_vec(),
                Some((first, rest)) if first == "CMD-SHELL" && !rest.is_empty() => {
                    vec!["sh".into(), "-c".into(), rest.join(" ")]
                }
                _ => return Err(missing()),
            }
        }
        _ => return Err(missing()),
    };
    for a in &args {
        // $$ est l'échappement de compose, gardé tel quel: compose le rend en $ au shell
        if a.replace("$$", "").contains('$') {
            return Err(format!(
                "service {name}: healthcheck {a:?}: Dotbox does not read .env files, write the value itself"
            ));
        }
    }
    Ok(args)
}

/// Le manifest d'une app, là où install le trouve: ses apps à soi d'abord, puis le catalogue
/// (Q80: update, diff et le MOTD le lisent au même endroit).
pub fn load(catalog: &Path, app: &str) -> Result<catalog::Manifest, String> {
    catalog::load(&manifest_dir(catalog, app), app)
}

/// Une app ajoutée avec dotbox add (son manifest est dans /opt/dotbox/apps).
pub fn is_yours(app: &str) -> bool {
    Path::new(LOCAL).join(format!("{app}.yml")).exists()
}

/// Le dossier où lire le manifest d'une app: ses apps à soi d'abord, puis le catalogue.
pub fn manifest_dir(catalog: &Path, app: &str) -> PathBuf {
    let local = Path::new(LOCAL);
    if local.join(format!("{app}.yml")).exists() {
        local.to_path_buf()
    } else {
        catalog.to_path_buf()
    }
}

pub fn run(file: &str, name: &str, port: Option<u16>) -> Result<(), String> {
    if system::effective_uid()? != 0 {
        return Err(format!(
            "dotbox add is for root only (a compose can mount any folder of the server): sudo dotbox add {file} --name {name}"
        ));
    }
    if !catalog::valid_name(name) || catalog::RESERVED.contains(&name) {
        return Err(format!("{name:?} cannot be an app name"));
    }
    let target = format!("{LOCAL}/{name}.yml");
    if Path::new(&target).exists() {
        return Err(format!(
            "{name} is already added: change {target}, or remove it first"
        ));
    }
    let catalog = Path::new("/opt/dotbox/catalog");
    if catalog.join(format!("{name}.yml")).exists() {
        return Err(format!(
            "{name} is in the catalog: dotbox install {name}, or another --name"
        ));
    }
    let text = std::fs::read_to_string(file).map_err(|e| format!("cannot read {file}: {e}"))?;
    let a = manifest(&text, name, port, file)?;
    std::fs::create_dir_all(LOCAL).map_err(|e| format!("cannot create {LOCAL}: {e}"))?;
    std::fs::write(&target, &a.manifest).map_err(|e| format!("cannot write {target}: {e}"))?;
    let line = |w: &str, t: &str| eprintln!("  {w:<8} {t}");
    if a.alongside.is_empty() {
        line("read", &format!("1 service: {} ({})", a.service, a.image));
    } else {
        let mut all = vec![format!("{} ({})", a.service, a.image)];
        all.extend(a.alongside.iter().map(|(n, i)| format!("{n} ({i})")));
        line(
            "read",
            &format!("{} services: {}", all.len(), all.join(", ")),
        );
        let names: Vec<&str> = a.alongside.iter().map(|(n, _)| n.as_str()).collect();
        line(
            "app",
            &format!(
                "{}, the web port. Alongside, on a network of their own: {}",
                a.service,
                names.join(", ")
            ),
        );
    }
    for r in &a.renamed {
        line("renamed", &format!("{r} (in the environment)"));
    }
    for m in &a.moved {
        line("folder", &format!("{m} (in /opt/{name})"));
    }
    if !a.ignored.is_empty() {
        line(
            "ignored",
            &format!("{} (Dotbox sets them)", a.ignored.join(", ")),
        );
    }
    line(
        "write",
        &format!(
            "{target} (subdomain {name}, access two_factor, port {})",
            a.port
        ),
    );
    eprintln!(
        "  {}",
        console::style(format!("ready    dotbox install {name}")).green()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const IT_TOOLS: &str = "services:\n  it-tools:\n    image: corentinth/it-tools:2024.10.22-7ca5933\n    container_name: it-tools\n    restart: unless-stopped\n    ports:\n      - \"8080:80\"\n";

    #[test]
    fn one_service() {
        let a = manifest(IT_TOOLS, "it-tools", None, "./compose.yml").unwrap();
        assert_eq!(a.port, 80);
        assert_eq!(a.service, "it-tools");
        assert_eq!(a.ignored, vec!["container_name", "restart", "ports"]);
        // en anglais, comme le reste du produit (Q80)
        assert!(a.manifest.starts_with(
            "# Added by dotbox add from ./compose.yml. Read it before dotbox install it-tools.\n"
        ));
        assert!(
            a.manifest
                .contains("image: \"corentinth/it-tools:2024.10.22-7ca5933\"\n")
        );
        assert!(a.manifest.contains("  PUID: \"{{uid}}\"\n"));
        let m = catalog::parse(&a.manifest).unwrap();
        assert_eq!(m.port, 80);
        assert_eq!(m.access, catalog::Access::TwoFactor);
    }

    #[test]
    fn folders_and_data() {
        let c = "services:\n  app:\n    image: x/app:1.2.3\n    expose: [3000]\n    environment:\n      - TZ=Europe/Paris\n      - MODE=prod\n    volumes:\n      - ./data:/app/data\n      - db:/var/lib/db\n      - /srv/Photos:/photos:ro\n      - /data/media:/data/media\n";
        let a = manifest(c, "app", None, "c.yml").unwrap();
        assert_eq!(a.port, 3000);
        assert!(a.manifest.contains("  - \"data:/app/data\"\n"));
        assert!(a.manifest.contains("  - \"db:/var/lib/db\"\n"));
        assert!(a.manifest.contains("  - \"photos:/photos:ro\"\n"));
        assert!(a.manifest.contains("  - \"/data/media:/data/media\"\n"));
        assert!(a.manifest.contains("  TZ: \"Europe/Paris\"\n"));
        assert!(!a.manifest.contains("{{tz}}"));
        assert_eq!(a.moved.len(), 3);
        catalog::parse(&a.manifest).unwrap();
    }

    /// Une app et sa base (Q156): la base devient un service, l'app la joint par son nom.
    const NOTES_DB: &str = "services:
  notes:
    image: ghcr.io/example/notes:1.4.2
    container_name: notes
    ports: [\"8080:3000\"]
    depends_on: [db]
    environment:
      DATABASE_URL: postgres://notes:secret@notes_db:5432/notes
    volumes:
      - ./data:/app/data
  db:
    image: postgres:16.4
    container_name: notes_db
    restart: unless-stopped
    shm_size: 128mb
    environment:
      POSTGRES_USER: notes
      POSTGRES_PASSWORD: secret
    volumes:
      - ./data:/var/lib/postgresql/data
    healthcheck:
      test: [\"CMD-SHELL\", \"pg_isready -U $${POSTGRES_USER}\"]
      interval: 10s
";

    #[test]
    fn with_a_database() {
        let a = manifest(NOTES_DB, "notes", None, "c.yml").unwrap();
        assert_eq!(a.service, "notes");
        assert_eq!(a.port, 3000);
        assert_eq!(
            a.alongside,
            vec![("db".to_string(), "postgres:16.4".to_string())]
        );
        // le container_name de la base, dans l'URL de l'app, devient le nom du service
        assert_eq!(a.renamed, vec!["notes_db → db"]);
        assert!(
            a.manifest
                .contains("  DATABASE_URL: \"postgres://notes:secret@db:5432/notes\"\n")
        );
        // deux ./data: celui de la base prend son nom devant
        assert!(a.manifest.contains("  - \"data:/app/data\"\n"));
        assert!(
            a.manifest
                .contains("      - \"db-data:/var/lib/postgresql/data\"\n")
        );
        assert!(
            a.manifest
                .contains("    health: [\"sh\", \"-c\", \"pg_isready -U $${POSTGRES_USER}\"]\n")
        );
        assert!(a.manifest.contains("    shm_size: 128mb\n"));
        assert_eq!(
            a.ignored,
            vec!["container_name", "ports", "depends_on", "restart"]
        );
        let m = catalog::parse(&a.manifest).unwrap();
        assert_eq!(m.services.len(), 1);
        assert_eq!(m.services[0].container("notes"), "notes-db");
    }

    #[test]
    fn which_service_is_the_app() {
        // aucun port: le service qui porte le nom donné
        let two = "services:\n  server:\n    image: a/b:1\n  cache:\n    image: redis:7.4\n    healthcheck:\n      test: [\"CMD\", \"redis-cli\", \"ping\"]\n";
        let err = manifest(two, "immich", None, "c").unwrap_err();
        assert!(err.contains("which one is the app"), "{err}");
        let a = manifest(two, "server", Some(2283), "c").unwrap();
        assert_eq!(a.service, "server");
        assert!(
            a.manifest
                .contains("    health: [\"redis-cli\", \"ping\"]\n")
        );
        // sans healthcheck, la base est refusée: l'app attend qu'elle soit healthy
        let nohealth = "services:\n  server:\n    image: a/b:1\n    ports: [\"80\"]\n  db:\n    image: postgres:16\n";
        let err = manifest(nohealth, "app", None, "c").unwrap_err();
        assert!(err.contains("no healthcheck"), "{err}");
        // une base dans /data, refusée
        let data = "services:\n  server:\n    image: a/b:1\n    ports: [\"80\"]\n  db:\n    image: postgres:16\n    volumes: [\"/data/db:/data/db\"]\n    healthcheck:\n      test: pg_isready\n";
        let err = manifest(data, "app", None, "c").unwrap_err();
        assert!(err.contains("not in /data"), "{err}");
        // plus de quatre services à côté
        let mut six = String::from("services:\n");
        for i in 0..6 {
            six += &format!("  s{i}:\n    image: a/b:1\n");
        }
        assert!(
            manifest(&six, "s0", None, "c")
                .unwrap_err()
                .contains("at most")
        );
    }

    #[test]
    fn hosts_only() {
        assert_eq!(
            replace_host("redis://redis:6379", "redis", "cache").as_deref(),
            Some("redis://cache:6379")
        );
        assert_eq!(replace_host("myredis", "redis", "cache"), None);
        assert_eq!(
            replace_host("redis", "redis", "cache").as_deref(),
            Some("cache")
        );
    }

    #[test]
    fn refused() {
        let latest = "services:\n  a:\n    image: a/b:latest\n    ports: [\"80\"]\n";
        assert!(
            manifest(latest, "a", None, "c")
                .unwrap_err()
                .contains("latest")
        );
        let priv_ =
            "services:\n  a:\n    image: a/b:1\n    privileged: true\n    ports: [\"80\"]\n";
        assert!(
            manifest(priv_, "a", None, "c")
                .unwrap_err()
                .contains("privileged")
        );
        let noport = "services:\n  a:\n    image: a/b:1\n";
        assert!(
            manifest(noport, "a", None, "c")
                .unwrap_err()
                .contains("--port")
        );
        assert_eq!(manifest(noport, "a", Some(8000), "c").unwrap().port, 8000);
        let envfile = "services:\n  a:\n    image: a/b:1\n    ports: [\"80\"]\n    environment:\n      KEY: ${KEY}\n";
        assert!(
            manifest(envfile, "a", None, "c")
                .unwrap_err()
                .contains(".env")
        );
    }
}
