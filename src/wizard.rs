//! L'assistant de premier démarrage rempli par dotbox install (D349, Journal étape 24): celui de
//! Jellyfin, par son API (StartupController.cs), les appels de sa page web (jellyfin-web,
//! src/apps/wizard), dès que Jellyfin tourne. Jusque-là il est derrière Authelia (D71): personne
//! d'autre ne peut créer le compte admin. Une fois fini, install le passe au niveau app.
//!
//! Le serveur s'appelle Dotbox (D345) et parle anglais (D347). Les titres sont dans la langue
//! choisie (D348), le pays vient du fuseau du serveur. Le compte porte le nom de l'utilisateur
//! de dotbox.yml, son mot de passe est gardé dans /opt/dotbox/secrets/<app>_password: généré,
//! celui d'Authelia, ou tapé dans la CLI (D349). Chaque appel passe par curl dans le container,
//! le corps sur son entrée (link::curl): le mot de passe n'est jamais dans une commande ni un log.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::catalog::{Language, Manifest, Wizard};
use crate::out::say;
use crate::{authelia, link, secrets, system};

/// Les réponses possibles à « Admin password » sans le taper (--admin-password, D351).
pub const PASSWORDS: &[&str] = &["generated", "authelia"];

/// Le secret où dotbox garde le mot de passe du compte qu'il a créé dans l'app.
pub fn secret(app: &str) -> String {
    format!("{app}_password")
}

/// Ce que la CLI doit savoir pour poser ses questions (GET /api/v1/apps/<app>/wizard): si
/// l'assistant reste à faire, si dotbox a déjà un mot de passe pour ce compte (une install
/// arrêtée plus loin: plus de question), s'il garde celui d'Authelia, et les langues.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct Info {
    pub app: String,
    pub pending: bool,
    pub password_kept: bool,
    pub authelia: bool,
    pub languages: Vec<Language>,
}

/// L'assistant d'une app, s'il en a un, lu dans le catalogue (ou les apps de dotbox add).
pub fn info(dir: &std::path::Path, app: &str) -> Result<Option<Info>, String> {
    let from = crate::add::manifest_dir(dir, app);
    let m = crate::catalog::load(&from, app)?;
    let Some(w) = &m.wizard else {
        return Ok(None);
    };
    let (_, user) = crate::apps::server(&crate::config::Config::load()?)?;
    Ok(Some(Info {
        app: app.to_string(),
        pending: crate::apps::setup_done(&m) != Some(true),
        password_kept: secrets::read(&secret(app)).is_some(),
        authelia: secrets::read(&authelia::password_secret(&user)).is_some(),
        languages: w.languages.clone(),
    }))
}

/// sudo dotbox password <app> (D351): le mot de passe du compte que dotbox a créé dans l'app
/// (Jellyfin, wg-easy), root seulement.
pub fn show(app: &str) -> Result<(), String> {
    if system::effective_uid()? != 0 {
        return Err("readable by root only: run it with sudo".into());
    }
    if !crate::catalog::valid_name(app) {
        return Err(format!("{app:?} is not an app name"));
    }
    let Some(pw) = secrets::read(&secret(app)) else {
        return Err(format!(
            "no password kept for {app}: Dotbox made no account in it, or its setup was done by hand"
        ));
    };
    let user = crate::config::Config::load()
        .ok()
        .and_then(|c| c.get("user"))
        .unwrap_or_default();
    say(
        "password",
        &format!("{pw}   ({user}, set by dotbox install)"),
    );
    say(
        "note",
        &format!("if it was changed in {app} since, this one no longer works"),
    );
    Ok(())
}

/// Une langue des titres, telle que la liste avec recherche la montre: « French, fr, français ».
pub fn label(l: &Language) -> String {
    format!("{}, {}, {}", l.english, l.code, l.french)
}

/// Ce qu'a donné l'assistant.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// fini par dotbox: l'app peut passer au niveau voulu
    Done,
    /// commencé dans un navigateur: le compte a un autre mot de passe, l'app reste derrière
    /// Authelia, à finir à la main (D351)
    ByHand,
}

/// Le pays du fuseau (Europe/Paris: FR), dans zone.tab: le code du pays, le fuseau en 3e colonne.
pub fn country_of(tz: &str, zone_tab: &str) -> Option<String> {
    zone_tab
        .lines()
        .filter(|l| !l.starts_with('#'))
        .find_map(|l| {
            let mut c = l.split('\t');
            let code = c.next()?;
            let zone = c.nth(1)?;
            (zone == tz && code.len() == 2).then(|| code.to_string())
        })
}

/// Le pays des métadonnées (D348): celui du fuseau du serveur, US s'il n'en donne pas (UTC).
fn country() -> String {
    let tab = std::fs::read_to_string("/usr/share/zoneinfo/zone.tab").unwrap_or_default();
    country_of(&system::timezone(), &tab).unwrap_or_else(|| "US".into())
}

/// Une valeur dans une adresse (le nom d'une bibliothèque).
fn encode(v: &str) -> String {
    v.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// L'en-tête que Jellyfin demande à un client qui se connecte (AuthorizationContext.cs).
fn client_header(token: Option<&str>) -> String {
    let mut h = format!(
        "Authorization: MediaBrowser Client=\"Dotbox\", Device=\"dotbox\", DeviceId=\"dotbox-install\", Version=\"{}\"",
        env!("CARGO_PKG_VERSION")
    );
    if let Some(t) = token {
        h.push_str(&format!(", Token=\"{t}\""));
    }
    h
}

/// Ce que curl lit sur son entrée: l'en-tête du client, et le corps s'il y en a un.
fn config(body: Option<&Value>, token: Option<&str>) -> String {
    let mut c = format!("header = {}\n", link::quoted(&client_header(token)));
    if let Some(b) = body {
        c.push_str("header = \"Content-Type: application/json\"\n");
        c.push_str(&format!("data-binary = {}\n", link::quoted(&b.to_string())));
    }
    c
}

/// Un appel à l'API de l'app, depuis son container.
fn call(
    m: &Manifest,
    method: &str,
    path: &str,
    body: Option<&Value>,
    token: Option<&str>,
) -> Result<(u16, String), String> {
    let url = format!("http://localhost:{}{path}", m.port);
    link::curl(&m.name, method, &url, &config(body, token))
}

/// Attend le vrai serveur. Jellyfin démarre d'abord un serveur à lui (SetupServer.cs) qui
/// répond 200 à /health et /System/Info/Public, et 503 à tout le reste, puis s'arrête avant que
/// le vrai ouvre le port. Le vrai répond 503 jusqu'à la fin de son démarrage, mais après son
/// contrôle d'accès (Startup.cs): une adresse ouverte à tous, que le premier ne connaît pas,
/// répond 200 quand il est prêt, avant comme après l'assistant (J527 à J529, J536).
fn ready(m: &Manifest) -> Result<(), String> {
    let start = Instant::now();
    loop {
        let why = match call(m, "GET", "/Branding/Configuration", None, None) {
            Ok((code, _)) if link::ok(code) => return Ok(()),
            Ok((code, text)) => format!("{code}: {}", link::short(&text)),
            Err(e) => e,
        };
        if start.elapsed() > Duration::from_secs(300) {
            return Err(format!("{} did not finish starting ({why})", m.name));
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// Un appel qui doit réussir: sinon, l'erreur dit ce que l'app a refusé.
fn must(
    m: &Manifest,
    what: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<String, String> {
    let (code, text) = call(m, method, path, body, None)?;
    if !link::ok(code) {
        return Err(format!(
            "{} refused {what} ({code}): {}",
            m.name,
            link::short(&text)
        ));
    }
    Ok(text)
}

/// Le mot de passe du compte: celui que dotbox garde déjà (une install arrêtée plus loin, ou
/// tapé dans la CLI et rangé par le service), sinon celui d'Authelia ou un nouveau (D349).
fn password(app: &str, user: &str, choice: Option<&str>) -> Result<String, String> {
    let name = secret(app);
    if let Some(p) = secrets::read(&name) {
        return Ok(p);
    }
    let p = match choice.unwrap_or("generated") {
        "authelia" => secrets::read(&authelia::password_secret(user)).ok_or(format!(
            "--admin-password authelia: Dotbox keeps no Authelia password for {user}"
        ))?,
        "generated" => secrets::random(24)?,
        other => {
            return Err(format!(
                "--admin-password {other:?}: {}",
                PASSWORDS.join(" or ")
            ));
        }
    };
    secrets::store(&name, &p)?;
    say("create", &secrets::path(&name));
    Ok(p)
}

/// Oublie le mot de passe gardé pour le compte de l'app: il part avec /opt/<app> (--purge), ou
/// il n'ouvre pas le compte, fait dans un navigateur (J539).
pub fn forget(app: &str) -> Result<(), String> {
    let pw = secrets::path(&secret(app));
    if std::path::Path::new(&pw).exists() {
        std::fs::remove_file(&pw).map_err(|e| format!("cannot delete {pw}: {e}"))?;
        say("delete", &pw);
    }
    Ok(())
}

/// La langue des titres: le code donné, une des langues du manifest, English sans réponse.
pub fn language<'a>(w: &'a Wizard, code: Option<&str>) -> Result<&'a Language, String> {
    let code = code.unwrap_or("en");
    w.languages.iter().find(|l| l.code == code).ok_or(format!(
        "--language {code:?}: not a language of the titles, like fr or de"
    ))
}

/// Remplit l'assistant, écran par écran: le compte d'abord (D352), puis l'ordre de sa page web.
pub fn run(
    m: &Manifest,
    user: &str,
    code: Option<&str>,
    choice: Option<&str>,
) -> Result<Outcome, String> {
    let Some(w) = &m.wizard else {
        return Ok(Outcome::Done);
    };
    let app = m.name.as_str();
    let titles = language(w, code)?;
    let pw = password(app, user, choice)?;
    let country = country();
    ready(m)?;

    // 2, d'abord: le compte, créé par GET s'il manque, puis son nom et son mot de passe. Fait
    // dans un navigateur, dotbox n'écrit rien, l'assistant reste tel quel (D352). L'API de
    // Jellyfin n'impose pas l'ordre des écrans.
    must(m, "its first account", "GET", "/Startup/User", None)?;
    let body = json!({ "Name": user, "Password": pw });
    let (code, text) = call(m, "POST", "/Startup/User", Some(&body), None)?;
    if link::ok(code) {
        say("write", &format!("{app}: account {user}, admin"));
    } else if code == 403 {
        // le compte a déjà un mot de passe: le sien, si dotbox entre avec (D351)
        if !signs_in(m, user, &pw)? {
            // celui que dotbox garde n'ouvre pas le compte: sudo dotbox password le montrerait
            forget(app)?;
            say(
                "check",
                &format!(
                    "{app}: its account was set up in a browser, its first-run setup is yours to finish"
                ),
            );
            return Ok(Outcome::ByHand);
        }
        say("check", &format!("{app}: account {user}, admin"));
    } else {
        return Err(format!(
            "{app} refused its account ({code}): {}",
            link::short(&text)
        ));
    }

    // 1 et 4, ensuite: le nom, la langue du serveur, celle des titres et le pays
    must(
        m,
        "its first settings",
        "POST",
        "/Startup/Configuration",
        Some(&json!({
            "ServerName": w.name,
            "UICulture": w.language,
            "PreferredMetadataLanguage": titles.code,
            "MetadataCountryCode": country,
        })),
    )?;
    say(
        "write",
        &format!(
            "{app}: server {}, in {}, titles in {} ({country})",
            w.name, w.language, titles.english
        ),
    );

    // 3: les bibliothèques qui manquent, sans scan: install redémarre l'app juste après, ce qui
    // l'annulerait (J535). scan le lance une fois l'app repartie.
    let list: Vec<Value> = serde_json::from_str(&must(
        m,
        "its libraries",
        "GET",
        "/Library/VirtualFolders",
        None,
    )?)
    .map_err(|e| format!("{app}: its libraries, unreadable: {e}"))?;
    for l in &w.libraries {
        if has_library(&list, &l.name, &l.path) {
            say("check", &format!("{app}: library {} ({})", l.name, l.path));
            continue;
        }
        let path = format!(
            "/Library/VirtualFolders?name={}&collectionType={}&paths={}&refreshLibrary=false",
            encode(&l.name),
            l.kind,
            encode(&l.path)
        );
        must(
            m,
            &format!("the library {}", l.name),
            "POST",
            &path,
            Some(&json!({})),
        )?;
        say("write", &format!("{app}: library {} ({})", l.name, l.path));
    }

    // 5: l'accès à distance, coché: décoché, Jellyfin refuserait tout ce qui passe par Traefik
    must(
        m,
        "remote access",
        "POST",
        "/Startup/RemoteAccess",
        Some(&json!({ "EnableRemoteAccess": true })),
    )?;
    say("write", &format!("{app}: remote access on"));

    // 6: la fin
    must(m, "the end of its setup", "POST", "/Startup/Complete", None)?;
    say("write", &format!("{app}: first-run setup done"));
    Ok(Outcome::Done)
}

/// Une session dans le compte, avec le mot de passe que dotbox garde: son jeton, ou None si
/// l'app refuse le mot de passe.
fn session(m: &Manifest, user: &str, pw: &str) -> Result<Option<String>, String> {
    let body = json!({ "Username": user, "Pw": pw });
    let (code, text) = call(m, "POST", "/Users/AuthenticateByName", Some(&body), None)?;
    if !link::ok(code) {
        return Ok(None);
    }
    serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| v["AccessToken"].as_str().map(str::to_string))
        .map(Some)
        .ok_or(format!("{}: its sign-in gave no token", m.name))
}

/// dotbox entre-t-il dans le compte avec le mot de passe qu'il garde? La session ouverte pour
/// le savoir est refermée.
fn signs_in(m: &Manifest, user: &str, pw: &str) -> Result<bool, String> {
    let Some(t) = session(m, user, pw)? else {
        return Ok(false);
    };
    let _ = call(m, "POST", "/Sessions/Logout", None, Some(&t));
    Ok(true)
}

/// Le premier scan des bibliothèques, une fois l'app repartie à son niveau d'accès: par le
/// compte de l'assistant, la session refermée ensuite (J535).
pub fn scan(m: &Manifest, user: &str) -> Result<(), String> {
    let app = m.name.as_str();
    let pw = secrets::read(&secret(app)).ok_or(format!("{app}: no kept password to scan with"))?;
    ready(m)?;
    let token =
        session(m, user, &pw)?.ok_or(format!("{app}: its account refused the kept password"))?;
    let answer = call(m, "POST", "/Library/Refresh", None, Some(&token));
    let _ = call(m, "POST", "/Sessions/Logout", None, Some(&token));
    let (code, text) = answer?;
    if !link::ok(code) {
        return Err(format!(
            "{app} refused the scan of its libraries ({code}): {}",
            link::short(&text)
        ));
    }
    say("start", &format!("{app}: scan of its libraries"));
    Ok(())
}

/// Une bibliothèque déjà là: du même nom, ou sur le même dossier.
fn has_library(list: &[Value], name: &str, path: &str) -> bool {
    list.iter().any(|v| {
        v["Name"].as_str() == Some(name)
            || v["Locations"]
                .as_array()
                .is_some_and(|l| l.iter().any(|p| p.as_str() == Some(path)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_country_of_the_timezone() {
        let tab = "# comment\nFR\t+4852+00220\tEurope/Paris\nBE\t+5050+00420\tEurope/Brussels\nUS\t+404251-0740023\tAmerica/New_York\tEastern (most areas)\n";
        assert_eq!(country_of("Europe/Paris", tab).as_deref(), Some("FR"));
        assert_eq!(country_of("Europe/Brussels", tab).as_deref(), Some("BE"));
        assert_eq!(country_of("America/New_York", tab).as_deref(), Some("US"));
        assert_eq!(country_of("Etc/UTC", tab), None);
    }

    #[test]
    fn the_wizard_of_jellyfin() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("catalog");
        let m = crate::catalog::load(&dir, "jellyfin").unwrap();
        let w = m.wizard.as_ref().unwrap();
        assert_eq!((w.name.as_str(), w.language.as_str()), ("Dotbox", "en-US"));
        let libs: Vec<(&str, &str, &str)> = w
            .libraries
            .iter()
            .map(|l| (l.name.as_str(), l.kind.as_str(), l.path.as_str()))
            .collect();
        assert_eq!(
            libs,
            [
                ("Movies", "movies", "/data/media/movies"),
                ("Shows", "tvshows", "/data/media/tv")
            ]
        );
        // la liste de Jellyfin 12.4, English d'abord
        assert_eq!(w.languages.len(), 192);
        assert_eq!(label(&w.languages[0]), "English, en, anglais");
        assert_eq!(language(w, Some("fr")).unwrap().english, "French");
        assert_eq!(language(w, None).unwrap().code, "en");
        assert!(language(w, Some("xx")).unwrap_err().contains("--language"));
        // chaque façon de chercher French trouve sa ligne
        let fr = label(language(w, Some("fr")).unwrap()).to_lowercase();
        for q in ["fr", "french", "français"] {
            assert!(fr.contains(q), "{q}");
        }
    }

    #[test]
    fn calls_and_libraries() {
        assert_eq!(encode("My Movies"), "My%20Movies");
        assert_eq!(encode("/data/media/tv"), "/data/media/tv");
        let c = config(Some(&json!({ "Name": "admin", "Password": "a\"b" })), None);
        assert!(c.contains("Client=\\\"Dotbox\\\""));
        assert!(c.contains(
            "data-binary = \"{\\\"Name\\\":\\\"admin\\\",\\\"Password\\\":\\\"a\\\\\\\"b\\\"}\""
        ));
        assert!(config(None, Some("t0k")).contains("Token=\\\"t0k\\\""));
        let list = vec![
            json!({ "Name": "Films", "Locations": ["/data/media/movies"] }),
            json!({ "Name": "Shows", "Locations": [] }),
        ];
        assert!(has_library(&list, "Movies", "/data/media/movies"));
        assert!(has_library(&list, "Shows", "/data/media/tv"));
        assert!(!has_library(&list, "Music", "/data/media/music"));
        assert_eq!(secret("jellyfin"), "jellyfin_password");
    }
}
