//! Les mises à jour automatiques des apps (D209, D228, étape 23 du Journal): update.schedule et
//! update.apps de dotbox.yml, le timer dotbox-update.timer, et la tâche qu'il lance,
//! `dotbox update --auto`. Chaque app voulue et en retard sur le catalogue, une à la fois: son
//! archive d'abord (sans archive, elle est laissée), la mise à jour, l'app attendue ***Running***,
//! et son image d'avant remise si elle ne repart pas. Le résultat dans update.json.

use serde::{Deserialize, Serialize};
use serde_yaml_ng::Value;

use crate::clack::{self, Mark};
use crate::config::Config;
use crate::out::say;
use crate::{apps, backup, catalog, github, manage, system, ui};

pub const KEY: &str = "update";
pub const DEFAULT_SCHEDULE: &str = "sunday 06:00";
/// update.apps: toutes les apps installées, celles d'aujourd'hui et de demain
pub const ALL: &str = "all";
pub const TIMER: &str = "/etc/systemd/system/dotbox-update.timer";
pub const SERVICE: &str = "/etc/systemd/system/dotbox-update.service";
pub const RESULT: &str = "/opt/dotbox/update.json";

/// update.apps: all, ou une liste (vide: aucune).
#[derive(Debug, Clone, PartialEq)]
pub enum Apps {
    All,
    Only(Vec<String>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub schedule: String,
    pub apps: Apps,
}

impl Settings {
    pub fn of(cfg: &Config) -> Result<Settings, String> {
        let mut s = Settings {
            schedule: DEFAULT_SCHEDULE.into(),
            apps: Apps::All,
        };
        let Some(m) = cfg.section(KEY) else {
            return Ok(s);
        };
        if let Some(v) = m.get("schedule") {
            let text = v
                .as_str()
                .ok_or("update.schedule: a text, like sunday 06:00")?;
            backup::calendar("update.schedule", text)?;
            s.schedule = text.to_string();
        }
        if let Some(v) = m.get("apps") {
            s.apps = apps_of(v)?;
        }
        Ok(s)
    }

    /// Cette app est-elle mise à jour seule ?
    pub fn wants(&self, app: &str) -> bool {
        match &self.apps {
            Apps::All => true,
            Apps::Only(list) => list.iter().any(|a| a == app),
        }
    }

    /// Le timer n'a lieu d'être que s'il a quelque chose à faire.
    fn timer_wanted(&self) -> bool {
        self.schedule != "off" && self.apps != Apps::Only(Vec::new())
    }

    /// « all apps », « 2 apps », « no app ».
    pub fn apps_text(&self) -> String {
        match &self.apps {
            Apps::All => "all apps".into(),
            Apps::Only(l) if l.is_empty() => "no app".into(),
            Apps::Only(l) if l.len() == 1 => "1 app".into(),
            Apps::Only(l) => format!("{} apps", l.len()),
        }
    }
}

fn apps_of(v: &Value) -> Result<Apps, String> {
    let bad = || "update.apps: all, or a list of installed apps ([] for none)".to_string();
    match v {
        Value::String(s) if s == ALL => Ok(Apps::All),
        Value::Null => Ok(Apps::Only(Vec::new())),
        Value::Sequence(list) => list
            .iter()
            .map(|a| {
                a.as_str()
                    .filter(|a| catalog::valid_name(a))
                    .map(String::from)
                    .ok_or_else(bad)
            })
            .collect::<Result<_, _>>()
            .map(Apps::Only),
        _ => Err(bad()),
    }
}

fn apps_value(a: &Apps) -> Value {
    match a {
        Apps::All => ALL.into(),
        Apps::Only(l) => Value::Sequence(l.iter().map(|a| a.as_str().into()).collect()),
    }
}

/// update.apps déjà écrit dans dotbox.yml (dotbox init ne repose alors pas sa question).
pub fn chosen(cfg: &Config) -> bool {
    cfg.section(KEY).is_some_and(|m| m.contains_key("apps"))
}

pub fn set_apps(cfg: &mut Config, apps: &Apps) {
    cfg.set_in(KEY, "apps", apps_value(apps));
}

/// dotbox install <app> --auto-update: l'app entre dans update.apps. Rend false si rien ne change
/// (all, ou déjà dans la liste).
pub fn add(cfg: &mut Config, app: &str) -> Result<bool, String> {
    let mut list = match Settings::of(cfg)?.apps {
        Apps::All => return Ok(false),
        Apps::Only(l) => l,
    };
    if list.iter().any(|a| a == app) {
        return Ok(false);
    }
    list.push(app.to_string());
    set_apps(cfg, &Apps::Only(list));
    Ok(true)
}

/// dotbox remove: l'app sort de update.apps. Rend false si elle n'y était pas (ou all).
pub fn drop(cfg: &mut Config, app: &str) -> bool {
    let Ok(Settings {
        apps: Apps::Only(mut list),
        ..
    }) = Settings::of(cfg)
    else {
        return false;
    };
    let before = list.len();
    list.retain(|a| a != app);
    if list.len() == before {
        return false;
    }
    set_apps(cfg, &Apps::Only(list));
    true
}

// ---------- le timer

/// Les deux unités systemd voulues: (chemin, contenu), None pour une unité à retirer.
pub fn units(settings: &Settings) -> Result<Vec<(&'static str, Option<String>)>, String> {
    let service = "# Écrit par dotbox (init, sync): les mises à jour automatiques des apps, update: de dotbox.yml (D228).
[Unit]
Description=Dotbox automatic app updates (update in /opt/dotbox/dotbox.yml)
After=dotbox.service docker.service
Wants=dotbox.service

[Service]
Type=oneshot
ExecStart=/usr/local/bin/dotbox update --auto
"
    .to_string();
    let cal = backup::calendar("update.schedule", &settings.schedule)?;
    let timer = cal.filter(|_| settings.timer_wanted()).map(|cal| {
        format!(
            "# Écrit par dotbox (init, sync): update.schedule de dotbox.yml, « {} » (D228).
[Unit]
Description=Dotbox automatic app updates, {}

[Timer]
OnCalendar={cal}
# une mise à jour manquée (serveur éteint) est faite au démarrage
Persistent=true
RandomizedDelaySec=15min

[Install]
WantedBy=timers.target
",
            settings.schedule, settings.schedule
        )
    });
    Ok(vec![(SERVICE, Some(service)), (TIMER, timer)])
}

/// Écrit les unités, puis active le timer (ou l'arrête). Rend le résumé.
pub fn setup_timer(settings: &Settings) -> Result<String, String> {
    if backup::apply_timer(&units(settings)?, TIMER)? {
        Ok(format!("app updates {}", settings.schedule))
    } else if settings.schedule == "off" {
        Ok("app updates off (update.schedule)".into())
    } else {
        Ok("app updates off (update.apps)".into())
    }
}

// ---------- la tâche de nuit

/// Le résultat de la dernière mise à jour automatique (update.json).
#[derive(Serialize, Deserialize, Debug, Default, Clone)]
pub struct Report {
    pub started: String,
    pub ended: String,
    /// le catalogue relu et chaque app mise à jour
    pub ok: bool,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub apps: Vec<Outcome>,
}

#[derive(Serialize, Deserialize, Debug, Default, Clone, PartialEq)]
pub struct Outcome {
    pub app: String,
    pub from: String,
    pub to: String,
    /// updated, rolled back (elle n'est pas repartie, l'image d'avant remise), skipped (pas
    /// d'archive), failed (ni la nouvelle ni l'ancienne image ne repart)
    pub result: String,
    #[serde(default)]
    pub detail: String,
    /// ce qui était en retard: « → 1.2 », ses services (« tracearr-redis 8.12.0 → 8.12.1 »)
    #[serde(default)]
    pub change: String,
}

impl Outcome {
    pub fn updated(&self) -> bool {
        self.result == "updated"
    }
}

pub fn last() -> Option<Report> {
    serde_json::from_str(&std::fs::read_to_string(RESULT).ok()?).ok()
}

/// La dernière et la prochaine, pour dotbox status et le MOTD.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq)]
pub struct Summary {
    /// vide: pas encore passée
    pub started: String,
    pub updated: usize,
    /// les apps remises en arrière, laissées de côté ou arrêtées
    pub problems: usize,
    #[serde(default)]
    pub error: String,
    /// vide: pas de timer (update.schedule off, ou aucune app)
    #[serde(default)]
    pub next: String,
}

impl Summary {
    /// « 2 updated, 1 rolled back », « nothing to update ».
    pub fn text(&self) -> String {
        match (self.updated, self.problems) {
            (0, 0) => "nothing to update".into(),
            (u, 0) => format!("{u} updated"),
            (0, p) => format!("{p} not updated"),
            (u, p) => format!("{u} updated, {p} not"),
        }
    }
}

/// None: jamais passée et pas de timer.
pub fn summary() -> Option<Summary> {
    let next = backup::timer_next("dotbox-update.timer").unwrap_or_default();
    let Some(r) = last() else {
        return (!next.is_empty()).then(|| Summary {
            next,
            ..Summary::default()
        });
    };
    Some(Summary {
        started: r.started.clone(),
        updated: r.apps.iter().filter(|o| o.updated()).count(),
        problems: r.apps.iter().filter(|o| !o.updated()).count(),
        error: r.error.lines().next().unwrap_or_default().to_string(),
        next,
    })
}

fn now() -> String {
    system::run("date", &["+%Y-%m-%d %H:%M:%S %Z"]).unwrap_or_default()
}

/// dotbox update --auto: la tâche du service lancée par dotbox-update.timer.
pub fn run(verbose: bool) -> Result<(), String> {
    let cfg = Config::load()?;
    let settings = Settings::of(&cfg)?;
    apps::begin("update", "--auto", 1, verbose)?;
    let mut report = Report {
        started: now(),
        ..Report::default()
    };
    let result = (|| {
        ui::step("Catalog", "the versions on GitHub");
        let src = github::fetch()?;
        let dir = manage::catalog_dir();
        let (domain, user) = apps::server(&cfg)?;
        let targets: Vec<manage::Version> = manage::versions(&dir, &cfg)?
            .into_iter()
            .filter(|v| !v.up_to_date() && settings.wants(&v.app))
            .collect();
        // l'archive et la mise à jour: deux étapes par app, comptées avant la ligne du catalogue
        ui::more_steps(2 * targets.len());
        ui::done(&format!(
            "{} of {}, {} behind ({})",
            src.short(),
            src.date,
            targets.len(),
            settings.apps_text()
        ));
        for t in &targets {
            let start = !cfg.app_stopped(&t.app);
            report.apps.push(one(&dir, t, &domain, &user, start));
        }
        Ok(())
    })();
    report.ended = now();
    report.ok = result.is_ok() && report.apps.iter().all(Outcome::updated);
    report.error = result.as_ref().err().cloned().unwrap_or_default();
    if let Ok(text) = serde_json::to_string_pretty(&report) {
        let _ = system::write_if_changed(RESULT, &format!("{text}\n"), 0o644);
    }
    apps::finish(result)?;
    if ui::events() {
        ui::result(serde_json::to_value(&report).unwrap_or_default());
    } else {
        print_report(&report);
    }
    Ok(())
}

/// Une app: archive, mise à jour, et l'image d'avant remise si elle ne repart pas. Jamais
/// d'erreur: la suivante passe quand même, le résultat dit ce qui s'est passé.
fn one(
    dir: &std::path::Path,
    t: &manage::Version,
    domain: &str,
    user: &str,
    start: bool,
) -> Outcome {
    let first_line = |e: &str| e.lines().next().unwrap_or_default().to_string();
    let mut o = Outcome {
        app: t.app.clone(),
        from: t.current.clone(),
        to: t.latest.clone(),
        change: t.behind(),
        ..Outcome::default()
    };
    if let Err(e) = backup::before_update(&t.app) {
        ui::fail(&e);
        ui::step(&apps::title(&t.app), "update");
        ui::cancel("skipped: no backup, the app stays as it is");
        o.result = "skipped".into();
        o.detail = first_line(&e);
        return o;
    }
    let pins = match manage::keep_previous(&t.app) {
        Ok(p) => p,
        Err(e) => {
            ui::step(&apps::title(&t.app), "update");
            ui::fail(&e);
            o.result = "skipped".into();
            o.detail = first_line(&e);
            return o;
        }
    };
    let e = match apps::install_one(dir, &t.app, domain, user, None, start, None) {
        Ok(_) => {
            o.result = "updated".into();
            return o;
        }
        Err(e) => e,
    };
    ui::fail(&e);
    o.detail = first_line(&e);
    if pins.is_empty() {
        o.result = "failed".into();
        return o;
    }
    // l'image d'avant, une étape de plus
    ui::more_steps(1);
    say("rollback", &t.app);
    match apps::install_one(dir, &t.app, domain, user, Some(&pins), start, None) {
        Ok(_) => o.result = "rolled back".into(),
        Err(e) => {
            ui::fail(&e);
            o.result = "failed".into();
            o.detail = format!("{}; rollback: {}", o.detail, first_line(&e));
        }
    }
    o
}

/// Le résumé, après les étapes.
pub fn print_report(r: &Report) {
    if r.apps.is_empty() {
        clack::put("");
        clack::put(&format!("  {} nothing to update", Mark::Ok.symbol()));
        return;
    }
    let width = r.apps.iter().map(|o| o.app.len()).max().unwrap_or(0).max(4) + 3;
    clack::put("");
    for o in &r.apps {
        let mark = match o.result.as_str() {
            "updated" => Mark::Ok,
            "failed" => Mark::Error,
            _ => Mark::Warn,
        };
        let text = match o.result.as_str() {
            "updated" if o.from == o.to && !o.change.is_empty() => {
                format!("{} {}", o.from, o.change)
            }
            "updated" => format!("{} → {}", o.from, o.to),
            "rolled back" => format!("rolled back to {}: {}", o.from, o.detail),
            "skipped" => format!("skipped, still {}: {}", o.from, o.detail),
            _ => format!("not running: {}", o.detail),
        };
        clack::item(mark, &o.app, width, &text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_and_the_list() {
        let c = Config::parse("domain: example.com\n").unwrap();
        let s = Settings::of(&c).unwrap();
        assert_eq!(
            (s.schedule.as_str(), &s.apps),
            (DEFAULT_SCHEDULE, &Apps::All)
        );
        assert!(s.wants("radarr") && !chosen(&c));

        let mut c = Config::parse("update:\n  schedule: daily 05:30\n  apps: []\n").unwrap();
        assert!(chosen(&c));
        let s = Settings::of(&c).unwrap();
        assert!(!s.wants("radarr") && !s.timer_wanted());
        assert!(add(&mut c, "radarr").unwrap());
        assert!(!add(&mut c, "radarr").unwrap());
        assert!(add(&mut c, "sonarr").unwrap());
        let s = Settings::of(&c).unwrap();
        assert_eq!(s.apps, Apps::Only(vec!["radarr".into(), "sonarr".into()]));
        assert_eq!(s.apps_text(), "2 apps");
        assert!(drop(&mut c, "radarr"));
        assert!(!drop(&mut c, "radarr"));
        assert_eq!(
            Settings::of(&c).unwrap().apps,
            Apps::Only(vec!["sonarr".into()])
        );

        // all: rien à ajouter ni à retirer
        let mut c = Config::parse("update:\n  apps: all\n").unwrap();
        assert!(!add(&mut c, "radarr").unwrap());
        assert!(!drop(&mut c, "radarr"));

        for bad in [
            "update:\n  apps: some\n",
            "update:\n  apps: [Radarr]\n",
            "update:\n  schedule: weekly\n",
        ] {
            assert!(Settings::of(&Config::parse(bad).unwrap()).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_timer_follows_the_settings() {
        let s = Settings {
            schedule: DEFAULT_SCHEDULE.into(),
            apps: Apps::All,
        };
        let u = units(&s).unwrap();
        let timer = u
            .iter()
            .find(|(p, _)| *p == TIMER)
            .unwrap()
            .1
            .clone()
            .unwrap();
        assert!(timer.contains("OnCalendar=Sun *-*-* 06:00:00\n"));
        assert!(timer.contains("Persistent=true\nRandomizedDelaySec=15min\n"));
        let service = u
            .iter()
            .find(|(p, _)| *p == SERVICE)
            .unwrap()
            .1
            .clone()
            .unwrap();
        assert!(service.contains("ExecStart=/usr/local/bin/dotbox update --auto\n"));
        // off, ou aucune app: plus de timer
        for s in [
            Settings {
                schedule: "off".into(),
                apps: Apps::All,
            },
            Settings {
                schedule: DEFAULT_SCHEDULE.into(),
                apps: Apps::Only(Vec::new()),
            },
        ] {
            let u = units(&s).unwrap();
            assert!(u.iter().any(|(p, c)| *p == TIMER && c.is_none()));
        }
    }
}
