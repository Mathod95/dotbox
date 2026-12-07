//! /opt/dotbox/dotbox.yml, le fichier unique de configuration (spec: la page dotbox.yml). Tous les
//! réglages y sont, même ceux par défaut (D207). Les clés inconnues sont gardées.

use serde_yaml_ng::{Mapping, Value};

use crate::{autoupdate, backup, motd, ssh, trust};

pub const PATH: &str = "/opt/dotbox/dotbox.yml";

/// Autorités de certification acceptées: Let's Encrypt seulement (Journal D19), et son
/// environnement de staging pour les tests (D17).
pub const CAS: &[&str] = &["letsencrypt", "letsencrypt-staging"];
pub const DEFAULT_CA: &str = "letsencrypt";

pub struct Config {
    map: Mapping,
}

impl Config {
    pub fn parse(text: &str) -> Result<Config, String> {
        if text.trim().is_empty() {
            return Ok(Config {
                map: Mapping::new(),
            });
        }
        match serde_yaml_ng::from_str::<Value>(text) {
            Ok(Value::Mapping(map)) => Ok(Config { map }),
            Ok(Value::Null) => Ok(Config {
                map: Mapping::new(),
            }),
            Ok(_) => Err(format!("{PATH} must be a YAML mapping (key: value)")),
            Err(e) => Err(format!("{PATH} is not valid YAML: {e}")),
        }
    }

    pub fn load() -> Result<Config, String> {
        match std::fs::read_to_string(PATH) {
            Ok(text) => Config::parse(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::parse(""),
            Err(e) => Err(format!("cannot read {PATH}: {e}")),
        }
    }

    pub fn get(&self, key: &str) -> Option<String> {
        match self.map.get(key) {
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            _ => None,
        }
    }

    pub fn set(&mut self, key: &str, value: &str) {
        self.map
            .insert(Value::String(key.into()), Value::String(value.into()));
    }

    /// Le sous-domaine et le niveau d'accès d'une app installée (apps: de dotbox.yml).
    pub fn app(&self, name: &str) -> Option<(String, String)> {
        let entry = self
            .map
            .get("apps")?
            .as_mapping()?
            .get(name)?
            .as_mapping()?;
        let field = |k: &str| {
            entry
                .get(k)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        Some((field("subdomain"), field("access")))
    }

    /// Le sous-domaine et l'accès d'une app. Les autres champs de son entrée (stopped) restent.
    pub fn set_app(&mut self, name: &str, subdomain: &str, access: &str) {
        if !self.map.get("apps").is_some_and(Value::is_mapping) {
            self.map
                .insert(Value::String("apps".into()), Value::Mapping(Mapping::new()));
        }
        if let Some(Value::Mapping(apps)) = self.map.get_mut("apps") {
            let mut entry = match apps.get(name) {
                Some(Value::Mapping(old)) => old.clone(),
                _ => Mapping::new(),
            };
            entry.insert("subdomain".into(), subdomain.into());
            entry.insert("access".into(), access.into());
            apps.insert(name.into(), Value::Mapping(entry));
        }
    }

    /// Arrêtée exprès avec dotbox stop (D81): diff et sync la laissent arrêtée.
    pub fn app_stopped(&self, name: &str) -> bool {
        self.map
            .get("apps")
            .and_then(Value::as_mapping)
            .and_then(|apps| apps.get(name))
            .and_then(Value::as_mapping)
            .and_then(|e| e.get("stopped"))
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// stop écrit stopped: true, start, restart et install l'enlèvent (D81). Rend true si
    /// l'entrée a changé. Une app absente de apps: ne change rien.
    pub fn set_stopped(&mut self, name: &str, stopped: bool) -> bool {
        let Some(Value::Mapping(apps)) = self.map.get_mut("apps") else {
            return false;
        };
        let Some(Value::Mapping(entry)) = apps.get_mut(name) else {
            return false;
        };
        if stopped {
            entry.insert("stopped".into(), true.into()) != Some(Value::Bool(true))
        } else {
            entry.remove("stopped").is_some()
        }
    }

    /// Les apps installées, dans l'ordre de apps:.
    pub fn app_names(&self) -> Vec<String> {
        match self.map.get("apps") {
            Some(Value::Mapping(apps)) => apps
                .keys()
                .filter_map(|k| k.as_str().map(String::from))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Une clé telle qu'elle est écrite, quel que soit son type (une liste: trusted_networks).
    pub fn value(&self, key: &str) -> Option<&Value> {
        self.map.get(key)
    }

    pub fn set_value(&mut self, key: &str, value: Value) {
        self.map.insert(Value::String(key.into()), value);
    }

    pub fn remove(&mut self, key: &str) {
        self.map.remove(key);
    }

    /// Une section entière (backup:), telle qu'elle est écrite.
    pub fn section(&self, key: &str) -> Option<&Mapping> {
        self.map.get(key).and_then(Value::as_mapping)
    }

    /// Une clé dans une section (backup.schedule), la section créée si elle manque.
    pub fn set_in(&mut self, section: &str, key: &str, value: Value) {
        if !self.map.get(section).is_some_and(Value::is_mapping) {
            self.map.insert(
                Value::String(section.into()),
                Value::Mapping(Mapping::new()),
            );
        }
        if let Some(Value::Mapping(m)) = self.map.get_mut(section) {
            m.insert(Value::String(key.into()), value);
        }
    }

    /// Retire une app de apps:. Rend false si elle n'y était pas.
    pub fn remove_app(&mut self, name: &str) -> bool {
        match self.map.get_mut("apps") {
            Some(Value::Mapping(apps)) => apps.remove(name).is_some(),
            _ => false,
        }
    }

    /// Les réglages absents, avec leur valeur par défaut (D207). Ce qui est déjà écrit ne change
    /// jamais, même une valeur fausse: c'est à sa lecture qu'elle est refusée.
    fn with_defaults(&self) -> Mapping {
        fn section(values: Vec<(&str, Value)>) -> Value {
            Value::Mapping(values.into_iter().map(|(k, v)| (k.into(), v)).collect())
        }
        let local = section(vec![("local", backup::DEFAULT_LOCAL.into())]);
        let defaults = [
            ("apps", section(Vec::new())),
            (
                "backup",
                section(vec![
                    ("schedule", backup::DEFAULT_SCHEDULE.into()),
                    ("keep", (backup::DEFAULT_KEEP as u64).into()),
                    ("exclude", Value::Sequence(Vec::new())),
                    ("destinations", Value::Sequence(vec![local])),
                ]),
            ),
            (
                autoupdate::KEY,
                section(vec![
                    ("schedule", autoupdate::DEFAULT_SCHEDULE.into()),
                    ("apps", autoupdate::ALL.into()),
                ]),
            ),
            (
                "motd",
                section(vec![("enabled", motd::DEFAULT_ENABLED.into())]),
            ),
            (
                "ssh",
                section(vec![
                    ("hardened", ssh::DEFAULT_HARDENED.into()),
                    ("forwarding", ssh::DEFAULT_FORWARDING.into()),
                ]),
            ),
            (trust::KEY, Value::Sequence(Vec::new())),
        ];
        let mut map = self.map.clone();
        // les réglages retirés: motd.style (D261, un seul message)
        if let Some(Value::Mapping(m)) = map.get_mut("motd") {
            m.remove("style");
        }
        for (key, default) in defaults {
            match (map.get_mut(key), default) {
                // absente, ou une clé sans rien derrière
                (None | Some(Value::Null), d) => {
                    map.insert(key.into(), d);
                }
                (Some(Value::Mapping(now)), Value::Mapping(d)) => {
                    for (k, v) in d {
                        if !now.contains_key(&k) {
                            now.insert(k, v);
                        }
                    }
                }
                _ => {}
            }
        }
        map
    }

    /// Le fichier tel qu'il est écrit: tous les réglages, même ceux par défaut (D207).
    pub fn render(&self) -> Result<String, String> {
        let body = serde_yaml_ng::to_string(&self.with_defaults()).map_err(|e| e.to_string())?;
        Ok(format!(
            "# Dotbox settings, explained at {}dotbox-yml/\n{body}",
            crate::card::DOCS
        ))
    }
}

/// Nom de domaine: au moins deux labels, lettres minuscules, chiffres et « - », 253 caractères au plus.
pub fn valid_domain(d: &str) -> bool {
    let labels: Vec<&str> = d.split('.').collect();
    d.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(|l| {
            !l.is_empty()
                && l.len() <= 63
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        })
}

#[cfg(test)]
mod tests {

    #[test]
    fn apps_are_kept_with_the_rest() {
        let mut c = Config::parse("domain: example.com\nfoo: bar\n").unwrap();
        assert!(c.app("prowlarr").is_none());
        c.set_app("prowlarr", "prowlarr", "two_factor");
        c.set_app("radarr", "films", "one_factor");
        let text = c.render().unwrap();
        let c = Config::parse(&text).unwrap();
        assert_eq!(c.get("foo").as_deref(), Some("bar"));
        assert_eq!(
            c.app("radarr"),
            Some(("films".to_string(), "one_factor".to_string()))
        );
        let mut c = c;
        assert!(c.remove_app("prowlarr"));
        assert!(!c.remove_app("prowlarr"));
        assert!(c.app("prowlarr").is_none());
        assert!(c.app("radarr").is_some());
    }

    use super::*;

    /// D207: tout est dans le fichier, avec exactement ce que le code utilise sans lui.
    #[test]
    fn every_setting_is_written() {
        let empty = Config::parse("domain: example.com\nca: letsencrypt\nuser: admin\n").unwrap();
        let text = empty.render().unwrap();
        assert_eq!(
            text.split_once('\n').unwrap().1,
            "domain: example.com\nca: letsencrypt\nuser: admin\napps: {}\nbackup:\n  schedule: daily 04:00\n  keep: 7\n  exclude: []\n  destinations:\n  - local: /backups\nupdate:\n  schedule: sunday 06:00\n  apps: all\nmotd:\n  enabled: true\nssh:\n  hardened: false\n  forwarding: true\ntrusted_networks: []\n"
        );
        let full = Config::parse(&text).unwrap();
        assert_eq!(
            backup::Settings::of(&empty).unwrap(),
            backup::Settings::of(&full).unwrap()
        );
        let (a, b) = (
            motd::Settings::of(&empty).unwrap(),
            motd::Settings::of(&full).unwrap(),
        );
        assert_eq!(a, b);
        let (a, b) = (
            ssh::Settings::of(&empty).unwrap(),
            ssh::Settings::of(&full).unwrap(),
        );
        assert_eq!((a.hardened, a.forwarding), (b.hardened, b.forwarding));
        assert_eq!(
            autoupdate::Settings::of(&empty).unwrap(),
            autoupdate::Settings::of(&full).unwrap()
        );
        assert!(trust::list(&full).unwrap().is_empty());
        assert!(full.app_names().is_empty());
        // réécrit sans rien changer: le même fichier
        assert_eq!(full.render().unwrap(), text);
    }

    #[test]
    fn what_is_written_never_changes() {
        let text = "domain: example.com\nbackup:\n  schedule: 'off'\n  destinations:\n  - local: /srv/backups\nmotd:\n  enabled: false\n  style: ascii\nssh:\n  hardened: true\ntrusted_networks:\n- name: home\n  address: 198.51.100.7\n  policy: bypass\nfuture: [1]\n";
        let c = Config::parse(text).unwrap();
        let again = Config::parse(&c.render().unwrap()).unwrap();
        let b = backup::Settings::of(&again).unwrap();
        assert_eq!((b.schedule.as_str(), b.keep), ("off", backup::DEFAULT_KEEP));
        assert_eq!(b, backup::Settings::of(&c).unwrap());
        assert!(!motd::Settings::of(&again).unwrap().enabled);
        // motd.style, retiré (D261), disparaît du fichier
        assert!(again.section("motd").is_some_and(|m| m.len() == 1));
        let s = ssh::Settings::of(&again).unwrap();
        assert!(s.hardened && s.forwarding);
        assert_eq!(trust::list(&again).unwrap().len(), 1);
        assert_eq!(again.value("future"), c.value("future"));
        // une section mal écrite reste telle quelle, et son erreur aussi
        let c = Config::parse("backup: never\nmotd:\n  enabled: maybe\nssh:\n").unwrap();
        let again = Config::parse(&c.render().unwrap()).unwrap();
        assert_eq!(again.value("backup"), c.value("backup"));
        assert!(motd::Settings::of(&again).is_err());
        // une section vide est remplie
        assert!(again.section("ssh").is_some_and(|m| m.len() == 2));
    }

    #[test]
    fn stopped_on_purpose() {
        let mut c = Config::parse("domain: example.com\n").unwrap();
        // pas dans apps: rien ne change
        assert!(!c.set_stopped("radarr", true));
        c.set_app("radarr", "radarr", "two_factor");
        assert!(!c.app_stopped("radarr"));
        assert!(c.set_stopped("radarr", true));
        assert!(!c.set_stopped("radarr", true));
        assert!(c.app_stopped("radarr"));
        // install réécrit le sous-domaine et l'accès: stopped reste
        c.set_app("radarr", "films", "two_factor");
        let c2 = Config::parse(&c.render().unwrap()).unwrap();
        assert!(c2.app_stopped("radarr"));
        assert_eq!(
            c2.app("radarr"),
            Some(("films".to_string(), "two_factor".to_string()))
        );
        assert!(c.set_stopped("radarr", false));
        assert!(!c.set_stopped("radarr", false));
        assert!(!c.app_stopped("radarr"));
        assert!(!c.render().unwrap().contains("stopped"));
    }

    #[test]
    fn roundtrip_keeps_unknown_keys() {
        let mut c = Config::parse("domain: example.com\nfuture: [1, 2]\n").unwrap();
        assert_eq!(c.get("domain").as_deref(), Some("example.com"));
        assert_eq!(c.get("ca"), None);
        c.set("ca", "letsencrypt-staging");
        c.set("domain", "example.org");
        let text = c.render().unwrap();
        let again = Config::parse(&text).unwrap();
        assert_eq!(again.get("domain").as_deref(), Some("example.org"));
        assert_eq!(again.get("ca").as_deref(), Some("letsencrypt-staging"));
        assert!(text.contains("future:"));
        assert!(text.starts_with("# Dotbox"));
    }

    #[test]
    fn empty_and_invalid() {
        assert_eq!(Config::parse("").unwrap().get("domain"), None);
        assert_eq!(Config::parse("# rien\n").unwrap().get("domain"), None);
        assert!(Config::parse("- a\n- b\n").is_err());
        assert!(Config::parse("domain: [unclosed\n").is_err());
    }

    #[test]
    fn domains() {
        for ok in [
            "example.com",
            "dotbox.example.com",
            "a-b.example.org",
            "x1.io",
        ] {
            assert!(valid_domain(ok), "{ok}");
        }
        for bad in [
            "",
            "example",
            "Example.com",
            "-a.example.com",
            "a-.example.com",
            "a..example.com",
            "*.example.com",
            "example.com.",
            "exa mple.com",
            "https://example.com",
        ] {
            assert!(!valid_domain(bad), "{bad}");
        }
    }
}
