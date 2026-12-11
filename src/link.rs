//! Le câblage posé par dotbox install (D317): le dossier racine de Radarr et de Sonarr
//! (root_folder:), et Radarr et Sonarr dans Settings, Apps de Prowlarr (links:), dans les deux
//! sens: Prowlarr installé avant ou après eux. dotbox remove retire l'app des Apps de Prowlarr.
//!
//! Chaque appel passe par curl dans le container de l'app (docker exec, l'API sur localhost),
//! la clé d'API lue dans /opt/<app>/config/config.xml et donnée à curl par son entrée (-K -):
//! jamais sur la ligne de commande ni dans le log, la réponse non plus.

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
fn quoted(v: &str) -> String {
    format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Ce que curl lit sur son entrée (-K -): la clé, et le corps de la requête s'il y en a un.
fn curl_config(key: &str, body: Option<&str>) -> String {
    let mut c = format!("header = {}\n", quoted(&format!("X-Api-Key: {key}")));
    if let Some(b) = body {
        c.push_str("header = \"Content-Type: application/json\"\n");
        c.push_str(&format!("data-binary = {}\n", quoted(b)));
    }
    c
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
            &url,
        ],
        &curl_config(key, body.as_deref()),
    )?;
    let (body, code) = split_code(&out);
    Ok((code, body))
}

fn ok(code: u16) -> bool {
    (200..300).contains(&code)
}

/// La réponse d'une erreur, sur une ligne et pas trop longue.
fn short(body: &str) -> String {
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
            if l.kind == "prowlarr-app" {
                prowlarr_app(&from, &to, port)?;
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
        if !om
            .links
            .iter()
            .any(|l| l.to == app && l.kind == "prowlarr-app")
        {
            continue;
        }
        let Some(port) = port else {
            continue;
        };
        if !crate::apps::running(&traefik::container_state(&other)) {
            say(
                "skip",
                &format!("{other}: stopped, remove {app} from its apps by hand"),
            );
            continue;
        }
        if let Err(e) = remove_prowlarr_app(&om, app, port) {
            say("skip", &format!("{e}, remove {app} from its apps by hand"));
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
}
