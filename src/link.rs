//! Le câblage posé par dotbox install (D317): le dossier racine de Radarr et de Sonarr
//! (root_folder:), Radarr et Sonarr dans Settings, Apps de Prowlarr, et qBittorrent dans leurs
//! Settings, Download Clients (links:, D338), et qBittorrent dans les instances de qui (D340),
//! dans les deux sens: l'autre app installée avant ou après. dotbox remove retire l'app des Apps
//! de Prowlarr, ou qBittorrent de leurs clients et de qui.
//!
//! Chaque appel passe par curl dans le container de l'app (docker exec, l'API sur localhost),
//! la clé d'API lue dans /opt/<app>/config/config.xml et donnée à curl par son entrée (-K -):
//! jamais sur la ligne de commande ni dans le log, la réponse non plus. qui n'a pas de clé: sa
//! connexion est coupée pour le seul réseau dotbox, il s'appelle par son nom sur ce réseau.

use std::path::Path;

use serde_json::{Value, json};

use crate::catalog::{self, Manifest};
use crate::config::Config;
use crate::out::say;
use crate::{engine, system, traefik};

/// La clé d'API de l'app, dans son config.xml (Radarr, Sonarr, Prowlarr).
fn api_key(app: &str) -> Result<String, String> {
    let path = format!("{}/config/config.xml", engine::dir(app));
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    key_in(&text).ok_or(format!("no API key in {path}"))
}

fn key_in(xml: &str) -> Option<String> {
    let (_, rest) = xml.split_once("<ApiKey>")?;
    let (key, _) = rest.split_once("</ApiKey>")?;
    let key = key.trim();
    (!key.is_empty()).then(|| key.to_string())
}

/// Une valeur entre guillemets dans la config de curl.
pub(crate) fn quoted(v: &str) -> String {
    format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Ce que curl lit sur son entrée (-K -): la clé, et le corps de la requête s'il y en a un.
fn curl_config(key: &str, body: Option<&str>) -> String {
    format!(
        "header = {}\n{}",
        quoted(&format!("X-Api-Key: {key}")),
        body_config(body)
    )
}

/// Le corps de la requête, pour l'entrée de curl.
fn body_config(body: Option<&str>) -> String {
    match body {
        Some(b) => format!(
            "header = \"Content-Type: application/json\"\ndata-binary = {}\n",
            quoted(b)
        ),
        None => String::new(),
    }
}

/// La sortie de curl -w '\n%{http_code}': la réponse, puis son code.
fn split_code(out: &str) -> (String, u16) {
    match out.rsplit_once('\n') {
        Some((body, code)) => (body.to_string(), code.trim().parse().unwrap_or(0)),
        None => (String::new(), out.trim().parse().unwrap_or(0)),
    }
}

/// Un appel à l'API de l'app, dans son container.
fn call(
    app: &str,
    port: u16,
    key: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<(u16, String), String> {
    let url = format!("http://localhost:{port}{path}");
    let body = body.map(Value::to_string);
    curl(app, method, &url, &curl_config(key, body.as_deref()))
}

/// Un appel à l'API de qui, sans clé (D340): par son nom sur le réseau dotbox, depuis son
/// container. Sur localhost, qui ne laisse passer que /health quand sa connexion est coupée.
fn call_open(
    app: &str,
    port: u16,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<(u16, String), String> {
    let url = format!("http://{app}:{port}{path}");
    let body = body.map(Value::to_string);
    curl(app, method, &url, &body_config(body.as_deref()))
}

pub(crate) fn curl(
    app: &str,
    method: &str,
    url: &str,
    config: &str,
) -> Result<(u16, String), String> {
    let out = system::run_secret(
        "docker",
        &[
            "exec",
            "-i",
            app,
            "curl",
            "-sS",
            "-K",
            "-",
            "-X",
            method,
            "-w",
            "\n%{http_code}",
            url,
        ],
        config,
    )?;
    let (body, code) = split_code(&out);
    Ok((code, body))
}

pub(crate) fn ok(code: u16) -> bool {
    (200..300).contains(&code)
}

/// La réponse d'une erreur, sur une ligne et pas trop longue.
pub(crate) fn short(body: &str) -> String {
    let one: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
    one.chars().take(200).collect()
}

/// root_folder: le dossier racine dans l'app, posé s'il manque.
pub fn root_folder(m: &Manifest) -> Result<(), String> {
    let Some(root) = &m.root_folder else {
        return Ok(());
    };
    let app = m.name.as_str();
    let key = api_key(app)?;
    let (code, body) = call(app, m.port, &key, "GET", "/api/v3/rootfolder", None)?;
    if !ok(code) {
        return Err(format!(
            "{app} refused its root folders ({code}): {}",
            short(&body)
        ));
    }
    let list: Vec<Value> =
        serde_json::from_str(&body).map_err(|e| format!("root folders not understood: {e}"))?;
    if has_folder(&list, root) {
        say("check", &format!("{app} root folder {root}"));
        return Ok(());
    }
    let (code, body) = call(
        app,
        m.port,
        &key,
        "POST",
        "/api/v3/rootfolder",
        Some(&json!({ "path": root })),
    )?;
    if !ok(code) {
        return Err(format!(
            "{app} refused the root folder {root} ({code}): {}",
            short(&body)
        ));
    }
    say("write", &format!("{app} root folder {root}"));
    Ok(())
}

fn has_folder(list: &[Value], root: &str) -> bool {
    let want = root.trim_end_matches('/');
    list.iter().any(|f| {
        f.get("path")
            .and_then(Value::as_str)
            .is_some_and(|p| p.trim_end_matches('/') == want)
    })
}

/// Le manifest d'une app installée, s'il se lit (une app locale avant le catalogue).
fn manifest(dir: &Path, app: &str) -> Option<Manifest> {
    catalog::load(&crate::add::manifest_dir(dir, app), app).ok()
}

/// Les liens qui touchent l'app qu'on vient d'installer: les siens, vers les apps installées,
/// et ceux des apps installées vers elle. (qui pose le lien, son manifest, la cible, son port)
fn links_of(dir: &Path, m: &Manifest, cfg: &Config) -> Vec<(Manifest, String, u16)> {
    let mut out = Vec::new();
    for other in cfg.app_names() {
        if other == m.name {
            continue;
        }
        let Some(om) = manifest(dir, &other) else {
            continue;
        };
        if m.links.iter().any(|l| l.to == other) {
            if let Some(me) = manifest(dir, &m.name) {
                out.push((me, other.clone(), om.port));
            }
        }
        if om.links.iter().any(|l| l.to == m.name) {
            out.push((om, m.name.clone(), m.port));
        }
    }
    out
}

/// Après l'installation de `m` (D317): ses liens, et ceux des autres vers elle.
pub fn after_install(dir: &Path, m: &Manifest, cfg: &Config) -> Result<(), String> {
    for (from, to, port) in links_of(dir, m, cfg) {
        let stopped = [from.name.as_str(), to.as_str()]
            .into_iter()
            .find(|a| !crate::apps::running(&traefik::container_state(a)));
        if let Some(s) = stopped {
            say(
                "skip",
                &format!(
                    "{} and {to}: {s} is stopped, dotbox install {} once it runs",
                    from.name, m.name
                ),
            );
            continue;
        }
        for l in from.links.iter().filter(|l| l.to == to) {
            match l.kind.as_str() {
                "prowlarr-app" => prowlarr_app(&from, &to, port)?,
                "download-client" => download_client(&from, &to, port)?,
                "qui-instance" => qui_instance(&from, &to, port)?,
                _ => {}
            }
        }
    }
    Ok(())
}

/// L'implémentation de Prowlarr pour une app: « Radarr » pour radarr.
fn implementation(app: &str) -> String {
    let mut c = app.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

/// L'adresse de l'app sur le réseau dotbox, celle que Prowlarr appelle.
fn base_url(app: &str, port: u16) -> String {
    format!("http://{app}:{port}")
}

/// La valeur d'un champ d'une app de Prowlarr (« fields »: [{name, value}]).
fn field<'a>(app: &'a Value, name: &str) -> Option<&'a Value> {
    app.get("fields")?
        .as_array()?
        .iter()
        .find(|f| f.get("name").and_then(Value::as_str) == Some(name))?
        .get("value")
}

fn set_field(app: &mut Value, name: &str, value: Value) {
    if let Some(fields) = app.get_mut("fields").and_then(Value::as_array_mut) {
        for f in fields {
            if f.get("name").and_then(Value::as_str) == Some(name) {
                f["value"] = value.clone();
            }
        }
    }
}

/// L'app de Prowlarr qui appelle cette adresse, et son numéro.
fn find_app(apps: &[Value], base: &str) -> Option<u64> {
    apps.iter()
        .find(|a| {
            field(a, "baseUrl")
                .and_then(Value::as_str)
                .is_some_and(|u| u.trim_end_matches('/') == base)
        })
        .and_then(|a| a.get("id")?.as_u64())
}

/// Une app de Prowlarr à créer, à partir de son schéma: synchronisation complète.
fn new_app(
    schema: &[Value],
    to: &str,
    prowlarr_url: &str,
    base: &str,
    key: &str,
) -> Result<Value, String> {
    let imp = implementation(to);
    let mut app = schema
        .iter()
        .find(|s| s.get("implementation").and_then(Value::as_str) == Some(imp.as_str()))
        .cloned()
        .ok_or(format!("Prowlarr does not know {imp}"))?;
    if !app
        .get("fields")
        .and_then(Value::as_array)
        .is_some_and(|f| !f.is_empty())
    {
        return Err("Prowlarr's schema has no fields".into());
    }
    app["name"] = json!(to);
    app["syncLevel"] = json!("fullSync");
    set_field(&mut app, "prowlarrUrl", json!(prowlarr_url));
    set_field(&mut app, "baseUrl", json!(base));
    set_field(&mut app, "apiKey", json!(key));
    Ok(app)
}

/// L'app `to` dans Settings, Apps de Prowlarr: créée si elle manque, sa clé remise si Prowlarr
/// ne la joint plus (l'app réinstallée a une nouvelle clé).
fn prowlarr_app(p: &Manifest, to: &str, to_port: u16) -> Result<(), String> {
    let pname = p.name.as_str();
    let pkey = api_key(pname)?;
    let key = api_key(to)?;
    let base = base_url(to, to_port);
    let (code, body) = call(pname, p.port, &pkey, "GET", "/api/v1/applications", None)?;
    if !ok(code) {
        return Err(format!(
            "{pname} refused its apps ({code}): {}",
            short(&body)
        ));
    }
    let apps: Vec<Value> =
        serde_json::from_str(&body).map_err(|e| format!("Prowlarr's apps not understood: {e}"))?;
    if let Some(id) = find_app(&apps, &base) {
        let path = format!("/api/v1/applications/{id}");
        let (code, body) = call(pname, p.port, &pkey, "GET", &path, None)?;
        if !ok(code) {
            return Err(format!("{pname} refused {to} ({code}): {}", short(&body)));
        }
        let mut app: Value = serde_json::from_str(&body)
            .map_err(|e| format!("Prowlarr's app not understood: {e}"))?;
        let (code, _) = call(
            pname,
            p.port,
            &pkey,
            "POST",
            "/api/v1/applications/test",
            Some(&app),
        )?;
        if ok(code) {
            say("check", &format!("{pname} syncs {to} ({base})"));
            return Ok(());
        }
        set_field(&mut app, "apiKey", json!(key));
        let (code, body) = call(pname, p.port, &pkey, "PUT", &path, Some(&app))?;
        if !ok(code) {
            return Err(format!(
                "{pname} refused {to}'s new API key ({code}): {}",
                short(&body)
            ));
        }
        say("write", &format!("{pname} syncs {to}: its API key updated"));
        return Ok(());
    }
    let (code, body) = call(
        pname,
        p.port,
        &pkey,
        "GET",
        "/api/v1/applications/schema",
        None,
    )?;
    if !ok(code) {
        return Err(format!(
            "{pname} refused its schema ({code}): {}",
            short(&body)
        ));
    }
    let schema: Vec<Value> = serde_json::from_str(&body)
        .map_err(|e| format!("Prowlarr's schema not understood: {e}"))?;
    let app = new_app(&schema, to, &base_url(pname, p.port), &base, &key)?;
    let (code, body) = call(
        pname,
        p.port,
        &pkey,
        "POST",
        "/api/v1/applications",
        Some(&app),
    )?;
    if !ok(code) {
        return Err(format!(
            "{pname} refused {to} in its apps ({code}): {}",
            short(&body)
        ));
    }
    say("write", &format!("{pname} syncs {to} ({base}, full sync)"));
    Ok(())
}

/// Avant dotbox remove de `app` (D317): elle quitte les Apps de Prowlarr. Un Prowlarr arrêté ne
/// peut pas répondre: la ligne dit de le faire à la main. Ne bloque jamais le retrait.
pub fn before_remove(app: &str) {
    let dir = Path::new(crate::github::DIR);
    let Ok(cfg) = Config::load() else {
        return;
    };
    let port = manifest(dir, app).map(|m| m.port);
    for other in cfg.app_names() {
        if other == app {
            continue;
        }
        let Some(om) = manifest(dir, &other) else {
            continue;
        };
        let Some(port) = port else {
            continue;
        };
        for l in om.links.iter().filter(|l| l.to == app) {
            let place = match l.kind.as_str() {
                "prowlarr-app" => "its apps",
                "download-client" => "its download clients",
                "qui-instance" => "its instances",
                _ => continue,
            };
            if !crate::apps::running(&traefik::container_state(&other)) {
                say(
                    "skip",
                    &format!("{other}: stopped, remove {app} from {place} by hand"),
                );
                continue;
            }
            let done = match l.kind.as_str() {
                "prowlarr-app" => remove_prowlarr_app(&om, app, port),
                "download-client" => remove_download_client(&om, app, port),
                _ => remove_qui_instance(&om, app, port),
            };
            if let Err(e) = done {
                say("skip", &format!("{e}, remove {app} from {place} by hand"));
            }
        }
    }
}

fn remove_prowlarr_app(p: &Manifest, app: &str, port: u16) -> Result<(), String> {
    let pname = p.name.as_str();
    let pkey = api_key(pname)?;
    let base = base_url(app, port);
    let (code, body) = call(pname, p.port, &pkey, "GET", "/api/v1/applications", None)?;
    if !ok(code) {
        return Err(format!("{pname} refused its apps ({code})"));
    }
    let apps: Vec<Value> =
        serde_json::from_str(&body).map_err(|e| format!("Prowlarr's apps not understood: {e}"))?;
    let Some(id) = find_app(&apps, &base) else {
        return Ok(());
    };
    let path = format!("/api/v1/applications/{id}");
    let (code, _) = call(pname, p.port, &pkey, "DELETE", &path, None)?;
    if !ok(code) {
        return Err(format!(
            "{pname} refused to delete {app} from its apps ({code})"
        ));
    }
    say("delete", &format!("{pname}: {app} ({base})"));
    Ok(())
}

/// Le client de téléchargement `to` (qBittorrent) dans l'app, par son hôte et son port sur le
/// réseau dotbox, et son numéro. L'implémentation se compare sans la casse: QBittorrent.
fn find_client(clients: &[Value], to: &str, port: u16) -> Option<u64> {
    clients
        .iter()
        .find(|c| {
            c.get("implementation")
                .and_then(Value::as_str)
                .is_some_and(|i| i.eq_ignore_ascii_case(to))
                && field(c, "host").and_then(Value::as_str) == Some(to)
                && field(c, "port").and_then(Value::as_u64) == Some(u64::from(port))
        })
        .and_then(|c| c.get("id")?.as_u64())
}

/// Un client de téléchargement à créer, à partir du schéma de l'app (D338): son hôte et son port
/// sur le réseau dotbox, sans utilisateur ni mot de passe (qBittorrent laisse passer le réseau
/// dotbox), la catégorie et les autres valeurs du schéma gardées.
fn new_client(schema: &[Value], app: &str, to: &str, port: u16) -> Result<Value, String> {
    let mut c = schema
        .iter()
        .find(|s| {
            s.get("implementation")
                .and_then(Value::as_str)
                .is_some_and(|i| i.eq_ignore_ascii_case(to))
        })
        .cloned()
        .ok_or(format!("{app} does not know {to}"))?;
    if !c
        .get("fields")
        .and_then(Value::as_array)
        .is_some_and(|f| !f.is_empty())
    {
        return Err(format!("{app}'s schema for {to} has no fields"));
    }
    c["name"] = json!(to);
    c["enable"] = json!(true);
    set_field(&mut c, "host", json!(to));
    set_field(&mut c, "port", json!(port));
    set_field(&mut c, "useSsl", json!(false));
    set_field(&mut c, "username", json!(""));
    set_field(&mut c, "password", json!(""));
    Ok(c)
}

/// `to` dans Settings, Download Clients de l'app (D338): créé s'il manque, testé s'il est là,
/// posé par dotbox ou à la main. Les autres clients ne sont jamais touchés.
fn download_client(m: &Manifest, to: &str, to_port: u16) -> Result<(), String> {
    let app = m.name.as_str();
    let key = api_key(app)?;
    let at = format!("{to}:{to_port}");
    let (code, body) = call(app, m.port, &key, "GET", "/api/v3/downloadclient", None)?;
    if !ok(code) {
        return Err(format!(
            "{app} refused its download clients ({code}): {}",
            short(&body)
        ));
    }
    let clients: Vec<Value> = serde_json::from_str(&body)
        .map_err(|e| format!("{app}'s download clients not understood: {e}"))?;
    if let Some(id) = find_client(&clients, to, to_port) {
        let path = format!("/api/v3/downloadclient/{id}");
        let (code, body) = call(app, m.port, &key, "GET", &path, None)?;
        if !ok(code) {
            return Err(format!("{app} refused {to} ({code}): {}", short(&body)));
        }
        let client: Value = serde_json::from_str(&body)
            .map_err(|e| format!("{app}'s download client not understood: {e}"))?;
        let (code, body) = call(
            app,
            m.port,
            &key,
            "POST",
            "/api/v3/downloadclient/test",
            Some(&client),
        )?;
        if !ok(code) {
            return Err(format!(
                "{app}: its download client {to} ({at}) fails its test ({code}): {}",
                short(&body)
            ));
        }
        say("check", &format!("{app} downloads with {to} ({at})"));
        return Ok(());
    }
    let (code, body) = call(
        app,
        m.port,
        &key,
        "GET",
        "/api/v3/downloadclient/schema",
        None,
    )?;
    if !ok(code) {
        return Err(format!(
            "{app} refused its schema ({code}): {}",
            short(&body)
        ));
    }
    let schema: Vec<Value> =
        serde_json::from_str(&body).map_err(|e| format!("{app}'s schema not understood: {e}"))?;
    let client = new_client(&schema, app, to, to_port)?;
    // sans forceSave: l'app teste le client avant de l'enregistrer, et crée sa catégorie
    let (code, body) = call(
        app,
        m.port,
        &key,
        "POST",
        "/api/v3/downloadclient",
        Some(&client),
    )?;
    if !ok(code) {
        return Err(format!(
            "{app} refused {to} as its download client ({code}): {}",
            short(&body)
        ));
    }
    say("write", &format!("{app} downloads with {to} ({at})"));
    Ok(())
}

/// Avant dotbox remove de `to` (D338): il quitte les clients de téléchargement de l'app.
fn remove_download_client(m: &Manifest, to: &str, port: u16) -> Result<(), String> {
    let app = m.name.as_str();
    let key = api_key(app)?;
    let (code, body) = call(app, m.port, &key, "GET", "/api/v3/downloadclient", None)?;
    if !ok(code) {
        return Err(format!("{app} refused its download clients ({code})"));
    }
    let clients: Vec<Value> = serde_json::from_str(&body)
        .map_err(|e| format!("{app}'s download clients not understood: {e}"))?;
    let Some(id) = find_client(&clients, to, port) else {
        return Ok(());
    };
    let path = format!("/api/v3/downloadclient/{id}");
    let (code, _) = call(app, m.port, &key, "DELETE", &path, None)?;
    if !ok(code) {
        return Err(format!(
            "{app} refused to delete {to} from its download clients ({code})"
        ));
    }
    say("delete", &format!("{app}: {to} ({to}:{port})"));
    Ok(())
}

/// L'instance de qui qui vise `to` sur le réseau dotbox (http://qbittorrent:8080, que qui écrit
/// avec son schéma), posée par dotbox ou à la main, et son numéro.
fn find_instance(list: &[Value], to: &str, port: u16) -> Option<u64> {
    let want = format!("{to}:{port}");
    list.iter()
        .find(|i| {
            i.get("host").and_then(Value::as_str).is_some_and(|h| {
                let h = h.trim().trim_end_matches('/');
                let h = h
                    .strip_prefix("http://")
                    .or_else(|| h.strip_prefix("https://"))
                    .unwrap_or(h);
                h.eq_ignore_ascii_case(&want)
            })
        })
        .and_then(|i| i.get("id")?.as_u64())
}

/// La réponse de POST /api/instances/<id>/test: connected, sinon son erreur.
fn instance_test(body: &str) -> Result<(), String> {
    let v: Value =
        serde_json::from_str(body).map_err(|e| format!("its answer not understood: {e}"))?;
    if v.get("connected").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    let why = ["error", "message"]
        .iter()
        .find_map(|k| v.get(*k).and_then(Value::as_str).filter(|s| !s.is_empty()))
        .unwrap_or("not connected");
    Err(short(why))
}

/// `to` (qBittorrent) dans les instances de qui (D340): créée si elle manque, testée dans les
/// deux cas, sans utilisateur ni mot de passe: qBittorrent laisse passer le réseau dotbox.
fn qui_instance(m: &Manifest, to: &str, to_port: u16) -> Result<(), String> {
    let app = m.name.as_str();
    let at = format!("{to}:{to_port}");
    let (code, body) = call_open(app, m.port, "GET", "/api/instances", None)?;
    if !ok(code) {
        return Err(format!(
            "{app} refused its instances ({code}): {}",
            short(&body)
        ));
    }
    let list: Vec<Value> = serde_json::from_str(&body)
        .map_err(|e| format!("{app}'s instances not understood: {e}"))?;
    let (id, verb) = match find_instance(&list, to, to_port) {
        Some(id) => (id, "check"),
        None => {
            let new = json!({ "name": to, "host": format!("http://{at}") });
            let (code, body) = call_open(app, m.port, "POST", "/api/instances", Some(&new))?;
            if !ok(code) {
                return Err(format!(
                    "{app} refused {to} as an instance ({code}): {}",
                    short(&body)
                ));
            }
            let v: Value = serde_json::from_str(&body)
                .map_err(|e| format!("{app}'s new instance not understood: {e}"))?;
            let id = v
                .get("id")
                .and_then(Value::as_u64)
                .ok_or(format!("{app} gave no id for {to}"))?;
            (id, "write")
        }
    };
    let path = format!("/api/instances/{id}/test");
    let (code, body) = call_open(app, m.port, "POST", &path, None)?;
    if !ok(code) {
        return Err(format!(
            "{app} refused to test {to} ({code}): {}",
            short(&body)
        ));
    }
    instance_test(&body)
        .map_err(|e| format!("{app}: its instance {to} ({at}) fails its test: {e}"))?;
    say(verb, &format!("{app} drives {to} ({at})"));
    Ok(())
}

/// Avant dotbox remove de `to` (D340): il quitte les instances de qui.
fn remove_qui_instance(m: &Manifest, to: &str, port: u16) -> Result<(), String> {
    let app = m.name.as_str();
    let (code, body) = call_open(app, m.port, "GET", "/api/instances", None)?;
    if !ok(code) {
        return Err(format!("{app} refused its instances ({code})"));
    }
    let list: Vec<Value> = serde_json::from_str(&body)
        .map_err(|e| format!("{app}'s instances not understood: {e}"))?;
    let Some(id) = find_instance(&list, to, port) else {
        return Ok(());
    };
    let path = format!("/api/instances/{id}");
    let (code, _) = call_open(app, m.port, "DELETE", &path, None)?;
    if !ok(code) {
        return Err(format!(
            "{app} refused to delete {to} from its instances ({code})"
        ));
    }
    say("delete", &format!("{app}: {to} ({to}:{port})"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_and_curl() {
        let xml = "<Config>\n  <Port>7878</Port>\n  <ApiKey>abc123</ApiKey>\n</Config>";
        assert_eq!(key_in(xml).as_deref(), Some("abc123"));
        assert_eq!(key_in("<Config><ApiKey></ApiKey></Config>"), None);
        assert_eq!(key_in("<Config/>"), None);
        // la clé et le corps passent par l'entrée de curl, les guillemets échappés
        let c = curl_config("k", Some(r#"{"path":"/data/media/movies"}"#));
        assert_eq!(
            c,
            "header = \"X-Api-Key: k\"\nheader = \"Content-Type: application/json\"\ndata-binary = \"{\\\"path\\\":\\\"/data/media/movies\\\"}\"\n"
        );
        assert_eq!(curl_config("k", None), "header = \"X-Api-Key: k\"\n");
        // qui, sans clé: le corps seul
        assert_eq!(body_config(None), "");
        assert_eq!(
            body_config(Some("{}")),
            "header = \"Content-Type: application/json\"\ndata-binary = \"{}\"\n"
        );
        assert_eq!(split_code("[]\n200"), ("[]".to_string(), 200));
        assert_eq!(
            split_code("{\n  \"a\": 1\n}\n201"),
            ("{\n  \"a\": 1\n}".to_string(), 201)
        );
        assert_eq!(split_code("\n401"), (String::new(), 401));
    }

    #[test]
    fn root_folders() {
        let list: Vec<Value> =
            serde_json::from_str(r#"[{"path":"/data/media/movies/","id":1}]"#).unwrap();
        assert!(has_folder(&list, "/data/media/movies"));
        assert!(!has_folder(&list, "/data/media/tv"));
        assert!(!has_folder(&[], "/data/media/tv"));
    }

    #[test]
    fn a_prowlarr_app() {
        assert_eq!(implementation("radarr"), "Radarr");
        let schema: Vec<Value> = serde_json::from_str(
            r#"[{"implementation":"Lidarr","fields":[{"name":"baseUrl","value":""}]},
                {"implementation":"Radarr","syncLevel":"addOnly","fields":[
                  {"name":"prowlarrUrl","value":"http://localhost:9696"},
                  {"name":"baseUrl","value":"http://localhost:7878"},
                  {"name":"apiKey"},
                  {"name":"syncCategories","value":[2000]}]}]"#,
        )
        .unwrap();
        let a = new_app(
            &schema,
            "radarr",
            "http://prowlarr:9696",
            "http://radarr:7878",
            "k",
        )
        .unwrap();
        assert_eq!(a["name"], "radarr");
        assert_eq!(a["syncLevel"], "fullSync");
        assert_eq!(field(&a, "prowlarrUrl").unwrap(), "http://prowlarr:9696");
        assert_eq!(field(&a, "baseUrl").unwrap(), "http://radarr:7878");
        assert_eq!(field(&a, "apiKey").unwrap(), "k");
        // les autres champs du schéma restent tels quels
        assert_eq!(field(&a, "syncCategories").unwrap(), &json!([2000]));
        let err = new_app(&schema, "sonarr", "p", "b", "k").unwrap_err();
        assert_eq!(err, "Prowlarr does not know Sonarr");
        let empty: Vec<Value> =
            serde_json::from_str(r#"[{"implementation":"Sonarr","fields":[]}]"#).unwrap();
        assert_eq!(
            new_app(&empty, "sonarr", "p", "b", "k").unwrap_err(),
            "Prowlarr's schema has no fields"
        );
        // retrouvée par son adresse, la barre de fin ignorée
        let apps = vec![
            json!({"id": 1, "fields": [{"name": "baseUrl", "value": "http://radarr:7878/"}]}),
            json!({"id": 3, "fields": [{"name": "baseUrl", "value": "http://sonarr:8989"}]}),
        ];
        assert_eq!(find_app(&apps, "http://radarr:7878"), Some(1));
        assert_eq!(find_app(&apps, "http://sonarr:8989"), Some(3));
        assert_eq!(find_app(&apps, "http://lidarr:8686"), None);
    }

    #[test]
    fn a_download_client() {
        let schema: Vec<Value> = serde_json::from_str(
            r#"[{"implementation":"Transmission","fields":[{"name":"host","value":"localhost"}]},
                {"implementation":"QBittorrent","enable":false,"priority":1,"fields":[
                  {"name":"host","value":"localhost"},
                  {"name":"port","value":8080},
                  {"name":"useSsl","value":false},
                  {"name":"username"},
                  {"name":"password"},
                  {"name":"movieCategory","value":"radarr"}]}]"#,
        )
        .unwrap();
        let c = new_client(&schema, "radarr", "qbittorrent", 8080).unwrap();
        assert_eq!(c["name"], "qbittorrent");
        assert_eq!(c["enable"], true);
        assert_eq!(field(&c, "host").unwrap(), "qbittorrent");
        assert_eq!(field(&c, "port").unwrap(), 8080);
        assert_eq!(field(&c, "username").unwrap(), "");
        assert_eq!(field(&c, "password").unwrap(), "");
        // la catégorie de l'app et les autres valeurs du schéma restent
        assert_eq!(field(&c, "movieCategory").unwrap(), "radarr");
        assert_eq!(c["priority"], 1);
        assert_eq!(
            new_client(&schema, "radarr", "deluge", 8112).unwrap_err(),
            "radarr does not know deluge"
        );
        let empty: Vec<Value> =
            serde_json::from_str(r#"[{"implementation":"QBittorrent","fields":[]}]"#).unwrap();
        assert_eq!(
            new_client(&empty, "sonarr", "qbittorrent", 8080).unwrap_err(),
            "sonarr's schema for qbittorrent has no fields"
        );
        // retrouvé par son hôte et son port, un autre qBittorrent ou un autre client laissés
        let clients = vec![
            json!({"id": 2, "implementation": "QBittorrent", "fields": [
                {"name": "host", "value": "10.0.0.5"}, {"name": "port", "value": 8080}]}),
            json!({"id": 4, "implementation": "Transmission", "fields": [
                {"name": "host", "value": "qbittorrent"}, {"name": "port", "value": 8080}]}),
            json!({"id": 7, "implementation": "QBittorrent", "fields": [
                {"name": "host", "value": "qbittorrent"}, {"name": "port", "value": 8080}]}),
        ];
        assert_eq!(find_client(&clients, "qbittorrent", 8080), Some(7));
        assert_eq!(find_client(&clients, "qbittorrent", 8081), None);
        assert_eq!(find_client(&clients[..2], "qbittorrent", 8080), None);
    }

    #[test]
    fn a_qui_instance() {
        // qui écrit l'hôte avec son schéma, à la main on a pu mettre une barre à la fin
        let list: Vec<Value> = serde_json::from_str(
            r#"[{"id":3,"host":"http://other:8080"},{"id":5,"host":"http://qbittorrent:8080/"}]"#,
        )
        .unwrap();
        assert_eq!(find_instance(&list, "qbittorrent", 8080), Some(5));
        assert_eq!(find_instance(&list, "qbittorrent", 9090), None);
        assert!(instance_test(r#"{"connected":true}"#).is_ok());
        assert_eq!(
            instance_test(r#"{"connected":false,"error":"connection refused"}"#),
            Err("connection refused".to_string())
        );
        assert_eq!(
            instance_test(r#"{"connected":false,"message":"Instance is disabled","error":""}"#),
            Err("Instance is disabled".to_string())
        );
        assert_eq!(
            instance_test(r#"{"connected":false}"#),
            Err("not connected".to_string())
        );
    }
}
