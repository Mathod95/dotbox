//! L'affichage de `dotbox init` (mockup final de CLI Output, Journal D37 et D38).
//!
//! Une ligne par étape. L'étape en cours a son indicateur ⠼ et, en dessous, ce qu'elle fait et
//! sa barre de progression quand on la connaît. Une fois finie, il ne reste que sa ligne
//! `✓ [n/N] Nom  résumé  durée`. Les questions s'affichent sous la ligne de l'étape et
//! disparaissent avec le reste. Le détail va dans le log (log.rs), et à l'écran avec --verbose.
//!
//! Lancé par install.sh (DOTBOX_INSTALLER=1), install.sh a déjà affiché [1/7] DOTBOX: les étapes
//! vont de [2/9] à [9/9]. Seul, de [1/8] à [8/8].
//!
//! Dans le service (D79), une tâche (install, remove) tourne dans un processus lancé avec
//! DOTBOX_EVENTS=1: au lieu d'afficher, chaque fonction écrit un événement JSON par ligne sur sa
//! sortie standard. Le service les passe à la CLI, qui les rejoue ici (replay) avec le même
//! affichage qu'en local.

use console::{Term, style};
use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};
use serde_json::{Value, json};
use std::io::Write;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::log;

/// Largeur des lignes d'étape: celle d'un terminal SSH par défaut.
pub const WIDTH: usize = 80;
const NAME_W: usize = 13;
/// « ✓ [n/N] » et le nom: 2 + 1 + 1 + 5 + 1 + 13 + 1 = 24 colonnes avant le résumé.
const LEFT: usize = 24;
const TIME_W: usize = 6;
pub const SUMMARY_W: usize = WIDTH - LEFT - 1 - TIME_W;
const SPINNER: &str = "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏ ";
const STEPS: usize = 8;

/// Une tâche lancée par le service: des événements sur stdout, pas d'affichage.
pub fn events() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("DOTBOX_EVENTS").is_ok_and(|v| v == "1"))
}

fn emit(event: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{event}");
    let _ = out.flush();
}

struct Current {
    n: usize,
    name: String,
    /// ce que fait l'étape, repris sur la ligne ✗ si elle échoue
    doing: String,
    started: Instant,
    bar: ProgressBar,
    /// lignes écrites au-dessus de la barre pour les questions (ligne de l'étape comprise)
    frozen: usize,
    /// une ligne vide termine les questions: la question suivante de la même étape la reprend
    blank: bool,
    with_bar: bool,
}

struct State {
    first: usize,
    total: usize,
    count: usize,
    verbose: bool,
    tty: bool,
    start: Instant,
    cur: Option<Current>,
}

static UI: Mutex<Option<State>> = Mutex::new(None);

fn lock() -> std::sync::MutexGuard<'static, Option<State>> {
    UI.lock().unwrap_or_else(|e| e.into_inner())
}

fn term() -> Term {
    Term::stderr()
}

fn print(line: &str) {
    if crate::out::quiet() {
        return;
    }
    let _ = term().write_line(line);
}

/// Premier numéro et nombre d'étapes (D38).
pub fn numbering(installer: bool) -> (usize, usize) {
    if installer {
        (2, STEPS + 1)
    } else {
        (1, STEPS)
    }
}

pub fn start(verbose: bool) {
    let installer = std::env::var("DOTBOX_INSTALLER").is_ok_and(|v| v == "1");
    let (first, total) = numbering(installer);
    begin(first, total, verbose);
}

/// Pour install et remove: `total` étapes, de [1/total] à [total/total].
pub fn start_steps(total: usize, verbose: bool) {
    begin(1, total, verbose);
}

fn begin(first: usize, total: usize, verbose: bool) {
    if events() {
        emit(json!({"t": "start", "first": first, "total": total}));
    }
    *lock() = Some(State {
        first,
        total,
        count: 0,
        verbose,
        tty: term().is_term(),
        start: Instant::now(),
        cur: None,
    });
}

pub fn active() -> bool {
    lock().is_some()
}

/// Temps depuis le début de init.
pub fn elapsed() -> Duration {
    lock()
        .as_ref()
        .map(|s| s.start.elapsed())
        .unwrap_or_default()
}

/// « 0.4 s », « 48 s », « 1 min 13 s ».
pub fn duration(d: Duration) -> String {
    let s = d.as_secs_f64();
    if s < 10.0 {
        format!("{s:.1} s")
    } else if s < 60.0 {
        format!("{} s", s.round() as u64)
    } else {
        let s = s.round() as u64;
        format!("{} min {} s", s / 60, s % 60)
    }
}

/// Coupe un texte à `width` colonnes, avec « … ».
pub fn fit(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        text.to_string()
    } else {
        let mut t: String = text.chars().take(width.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

/// [n/total], le numéro aligné sur le plus grand: [ 9/11] puis [10/11] (R13).
fn counter(n: usize, total: usize) -> String {
    let w = digits(total);
    style(format!("[{n:>w$}/{total}]")).dim().to_string()
}

fn digits(n: usize) -> usize {
    n.max(1).to_string().len()
}

/// La largeur du nom: ce que le compteur prend de plus qu'avec [n/9] est pris au nom, pour que
/// le résumé et la durée restent à la même colonne (sur 80 colonnes).
fn name_w(total: usize) -> usize {
    NAME_W.saturating_sub(2 * (digits(total) - 1))
}

/// La ligne d'une étape: marque, compteur, nom, résumé, durée (sur 80 colonnes).
pub fn step_line(
    mark: &str,
    n: usize,
    total: usize,
    name: &str,
    summary: &str,
    time: &str,
) -> String {
    let w = name_w(total);
    let left = format!("  {mark} {} {name:<w$} ", counter(n, total));
    if time.is_empty() {
        format!("{left}{}", fit(summary, SUMMARY_W + 1 + TIME_W))
    } else {
        let summary = fit(summary, SUMMARY_W);
        format!(
            "{left}{summary:<SUMMARY_W$} {}",
            style(format!("{time:>TIME_W$}")).dim()
        )
    }
}

fn pad() -> String {
    " ".repeat(LEFT)
}

fn spinner_style(with_head: bool) -> ProgressStyle {
    let sub = format!("{}{{msg:.dim}}", pad());
    let template = if with_head {
        format!("  {{spinner:.yellow}} {{prefix}}\n{sub}")
    } else {
        sub
    };
    ProgressStyle::with_template(&template)
        .unwrap_or_else(|_| ProgressStyle::default_spinner())
        .tick_chars(SPINNER)
}

fn bar_style(with_head: bool) -> ProgressStyle {
    let sub = format!(
        "{p}{{msg:.dim}}\n{p}{{bar:48.green/black.bright}}  {{pos:>3}} %   {{elapsed:.dim}}",
        p = pad()
    );
    let template = if with_head {
        format!("  {{spinner:.yellow}} {{prefix}}\n{sub}")
    } else {
        sub
    };
    ProgressStyle::with_template(&template)
        .unwrap_or_else(|_| ProgressStyle::default_bar())
        .tick_chars(SPINNER)
        .progress_chars("━━")
}

fn new_bar(tty: bool, verbose: bool, prefix: String, with_head: bool) -> ProgressBar {
    if !tty || verbose || crate::out::quiet() {
        return ProgressBar::hidden();
    }
    let bar = ProgressBar::with_draw_target(None, ProgressDrawTarget::stderr());
    bar.set_style(spinner_style(with_head));
    bar.set_prefix(prefix);
    bar.enable_steady_tick(Duration::from_millis(100));
    bar
}

fn head(n: usize, total: usize, name: &str, doing: &str) -> String {
    let w = name_w(total);
    format!(
        "{} {name:<w$} {}",
        counter(n, total),
        fit(doing, SUMMARY_W + 1 + TIME_W)
    )
}

/// Commence une étape.
pub fn step(name: &str, doing: &str) {
    let mut g = lock();
    let Some(s) = g.as_mut() else { return };
    let n = s.first + s.count;
    s.count += 1;
    log::write(&format!("== [{n}/{}] {name}: {doing}", s.total));
    if events() {
        emit(json!({"t": "step", "name": name, "doing": doing}));
    }
    if s.verbose && s.tty {
        print(&step_line(
            &style("·").dim().to_string(),
            n,
            s.total,
            name,
            doing,
            "",
        ));
    }
    let bar = new_bar(s.tty, s.verbose, head(n, s.total, name, doing), true);
    s.cur = Some(Current {
        n,
        name: name.to_string(),
        doing: doing.to_string(),
        started: Instant::now(),
        bar,
        frozen: 0,
        blank: false,
        with_bar: false,
    });
}

/// Une sous-étape: dans le log, et sous la ligne de l'étape (ou en entier avec --verbose).
pub fn sub(verb: &str, detail: &str) {
    log::write(&format!("{verb:<9}{detail}"));
    if events() {
        emit(json!({"t": "sub", "verb": verb, "detail": detail}));
        return;
    }
    let mut g = lock();
    let Some(s) = g.as_mut() else { return };
    let verbose = s.verbose;
    let Some(c) = s.cur.as_mut() else { return };
    if verbose {
        print(&format!(
            "{}{}",
            " ".repeat(10),
            style(format!("{verb:<9}{detail}")).dim()
        ));
        return;
    }
    if c.with_bar {
        c.bar.set_style(spinner_style(c.frozen == 0));
        c.with_bar = false;
    }
    c.bar
        .set_message(fit(&format!("{verb} {detail}"), WIDTH - LEFT));
}

/// La progression de la sous-étape en cours, de 0 à 100.
pub fn progress(pct: f64) {
    if events() {
        emit(json!({"t": "progress", "pct": pct}));
        return;
    }
    let mut g = lock();
    let Some(c) = g.as_mut().and_then(|s| s.cur.as_mut()) else {
        return;
    };
    if !c.with_bar {
        c.bar.set_style(bar_style(c.frozen == 0));
        c.bar.set_length(100);
        c.bar.reset_elapsed();
        c.with_bar = true;
    }
    c.bar.set_position(pct.clamp(0.0, 100.0) as u64);
}

/// Pose des questions sous la ligne de l'étape en cours. La ligne de l'étape reste en place
/// (sans tourner) pendant les questions, puis l'étape continue en dessous.
pub fn ask<T>(questions: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    {
        let mut g = lock();
        if let Some(c) = g.as_mut().and_then(|s| s.cur.as_mut()) {
            if c.frozen == 0 {
                c.bar.finish_and_clear();
                let line = format!("  {} {}", style("⠼").yellow(), c.bar.prefix());
                print(&line);
                c.frozen = 1;
            } else {
                c.bar.finish_and_clear();
                if c.blank {
                    let _ = term().clear_last_lines(1);
                    c.frozen -= 1;
                    c.blank = false;
                }
            }
        }
    }
    let result = questions();
    let mut g = lock();
    if let Some(s) = g.as_mut() {
        let (tty, verbose) = (s.tty, s.verbose);
        if let Some(c) = s.cur.as_mut() {
            print("");
            c.frozen += 1;
            c.blank = true;
            c.with_bar = false;
            c.bar = new_bar(tty, verbose, c.bar.prefix(), false);
        }
    }
    result
}

/// Une question vient d'être répondue: ses lignes restent à l'écran jusqu'à la fin de l'étape.
pub fn prompted(lines: usize) {
    let mut g = lock();
    if let Some(c) = g.as_mut().and_then(|s| s.cur.as_mut()) {
        c.frozen += lines;
    }
}

fn close(c: &Current) {
    c.bar.finish_and_clear();
    if c.frozen > 0 {
        let _ = term().clear_last_lines(c.frozen);
    }
}

/// L'étape en cours est finie: il ne reste que sa ligne.
pub fn done(summary: &str) {
    let mut g = lock();
    let Some(s) = g.as_mut() else { return };
    let Some(c) = s.cur.take() else { return };
    close(&c);
    let time = duration(c.started.elapsed());
    log::write(&format!(
        "ok [{}/{}] {}: {summary} ({time})",
        c.n, s.total, c.name
    ));
    if events() {
        emit(json!({"t": "done", "summary": summary}));
        return;
    }
    print(&step_line(
        &style("✓").green().to_string(),
        c.n,
        s.total,
        &c.name,
        summary,
        &time,
    ));
}

/// L'étape s'arrête parce que l'utilisateur l'a choisi (une confirmation refusée): une ligne
/// neutre « - », sans erreur ni extrait du log. Rend false si aucune étape n'est en cours.
pub fn cancel(text: &str) -> bool {
    log::write(&format!("cancelled {text}"));
    let mut g = lock();
    let Some(s) = g.as_mut() else { return false };
    let Some(c) = s.cur.take() else { return false };
    if events() {
        emit(json!({"t": "cancel", "text": text}));
        return true;
    }
    close(&c);
    print(&cancel_line(
        c.n,
        s.total,
        &c.name,
        text,
        &duration(c.started.elapsed()),
    ));
    true
}

fn cancel_line(n: usize, total: usize, name: &str, text: &str, time: &str) -> String {
    step_line(&style("-").dim().to_string(), n, total, name, text, time)
}

/// L'étape en cours a échoué: ✗, puis les dernières lignes du log et son chemin (D37).
/// Rend true si l'erreur a été affichée (sinon l'appelant l'affiche).
pub fn fail(error: &str) -> bool {
    log::write(&format!("error    {error}"));
    let mut g = lock();
    let Some(s) = g.as_mut() else { return false };
    let Some(c) = s.cur.take() else { return false };
    if events() {
        emit(json!({"t": "fail", "error": error, "tail": log::tail(10), "log": log::path()}));
        return true;
    }
    show_failure(&c, s.total, error, &log::tail(10), log::path().as_deref());
    true
}

fn show_failure(c: &Current, total: usize, error: &str, tail: &[String], log: Option<&str>) {
    close(c);
    print(&step_line(
        &style("✗").red().to_string(),
        c.n,
        total,
        &c.name,
        &c.doing,
        &duration(c.started.elapsed()),
    ));
    print("");
    for (i, line) in error_lines(error).iter().enumerate() {
        let label = if i == 0 { "error" } else { "" };
        print(&format!("  {} {line}", style(format!("{label:<5}")).red()));
    }
    if !tail.is_empty() {
        print("");
        print(&format!("  {}", style("last lines of the log").dim()));
        for l in tail {
            print(&format!("  {}", style(fit(l, WIDTH - 2)).dim()));
        }
    }
    if let Some(p) = log {
        print("");
        print(&format!("  {:<9}{p}", "log"));
    }
}

/// Des étapes de plus, connues en cours de route (dotbox update: les apps en retard, une fois le
/// catalogue relu).
pub fn more_steps(n: usize) {
    if events() {
        emit(json!({"t": "more", "n": n}));
    }
    if let Some(s) = lock().as_mut() {
        s.total += n;
    }
}

/// Un résultat structuré à la fin d'une tâche (les apps installées): la CLI l'affiche elle-même.
pub fn result(value: Value) {
    if events() {
        emit(json!({"t": "result", "value": value}));
    }
}

/// Ce que la CLI fait d'un événement reçu du service.
pub enum Replayed {
    /// rien de plus à faire
    Shown,
    /// l'étape a échoué ou a été annulée: déjà affiché, la commande sort en erreur
    Failed,
    /// le résultat de la tâche
    Result(Value),
    /// la fin de la tâche, avec son code de sortie
    End(i64),
}

/// Rejoue un événement du service avec l'affichage local (11.5).
pub fn replay(e: &Value, verbose: bool) -> Replayed {
    let text = |k: &str| {
        e.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    match e.get("t").and_then(Value::as_str).unwrap_or_default() {
        "start" => {
            let n = |k: &str| e.get(k).and_then(Value::as_u64).unwrap_or(1) as usize;
            begin(n("first"), n("total"), verbose);
        }
        "step" => step(&text("name"), &text("doing")),
        "more" => more_steps(e.get("n").and_then(Value::as_u64).unwrap_or(0) as usize),
        "sub" => sub(&text("verb"), &text("detail")),
        "progress" => progress(e.get("pct").and_then(Value::as_f64).unwrap_or(0.0)),
        "done" => done(&text("summary")),
        "cancel" => {
            cancel(&text("text"));
            return Replayed::Failed;
        }
        "fail" => {
            let tail: Vec<String> = e
                .get("tail")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|l| l.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let log = e.get("log").and_then(Value::as_str);
            let error = text("error");
            let mut g = lock();
            match g.as_mut().and_then(|s| s.cur.take().map(|c| (c, s.total))) {
                Some((c, total)) => show_failure(&c, total, &error, &tail, log),
                None => print(&format!("  {} {error}", style("error").red())),
            }
            return Replayed::Failed;
        }
        "line" => print(&text("text")),
        "error" => print(&format!("  {} {}", style("error").red(), text("text"))),
        "result" => return Replayed::Result(e.get("value").cloned().unwrap_or(Value::Null)),
        "end" => return Replayed::End(e.get("code").and_then(Value::as_i64).unwrap_or(1)),
        _ => {}
    }
    Replayed::Shown
}

/// Les lignes d'une erreur à afficher, passées à la ligne à 80 colonnes (« error » occupe les 8
/// premières). Au plus 6 lignes: le reste est dans le log.
fn error_lines(error: &str) -> Vec<String> {
    let mut out: Vec<String> = error.lines().flat_map(|l| wrap(l, WIDTH - 8)).collect();
    if out.len() > 6 {
        out.truncate(6);
        out[5] = fit(&format!("{} …", out[5]), WIDTH - 8);
    }
    out
}

/// Passe un texte à la ligne entre les mots, sans dépasser `width` colonnes (un mot plus long
/// que la ligne est coupé).
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let mut word = word.to_string();
        while word.chars().count() > width {
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            let head: String = word.chars().take(width).collect();
            word = word.chars().skip(width).collect();
            lines.push(head);
        }
        let len = line.chars().count();
        if len > 0 && len + 1 + word.chars().count() > width {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(&word);
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbering_with_and_without_install_sh() {
        assert_eq!(numbering(true), (2, 9));
        assert_eq!(numbering(false), (1, 8));
    }

    #[test]
    fn errors_wrap_instead_of_being_cut() {
        let e = "*.example.com does not resolve: point an A record for *.example.com to this server, then run dotbox init again";
        let lines = error_lines(e);
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|l| l.chars().count() <= WIDTH - 8));
        assert_eq!(lines.join(" "), e);
        assert_eq!(wrap("", 10), [""]);
        assert_eq!(wrap("abcdefghijkl xy", 5), ["abcde", "fghij", "kl xy"]);
        let many = "word ".repeat(200);
        let lines = error_lines(&many);
        assert_eq!(lines.len(), 6);
        assert!(lines[5].ends_with('…') || lines[5].ends_with(" …"));
    }

    #[test]
    fn a_cancelled_step_is_a_neutral_line() {
        console::set_colors_enabled(false);
        console::set_colors_enabled_stderr(false);
        assert_eq!(
            cancel_line(1, 1, "Prowlarr", "cancelled, nothing changed", "1.8 s"),
            "  - [1/1] Prowlarr      cancelled, nothing changed                         1.8 s"
        );
    }

    #[test]
    fn durations() {
        assert_eq!(duration(Duration::from_millis(400)), "0.4 s");
        assert_eq!(duration(Duration::from_secs(48)), "48 s");
        assert_eq!(duration(Duration::from_secs(73)), "1 min 13 s");
    }

    #[test]
    fn step_lines_fit_in_80_columns() {
        console::set_colors_enabled(false);
        console::set_colors_enabled_stderr(false);
        let l = step_line(
            "✓",
            4,
            7,
            "Docker",
            "29.9.3, local logs, live-restore",
            "48 s",
        );
        assert_eq!(
            l,
            "  ✓ [4/7] Docker        29.9.3, local logs, live-restore                    48 s"
        );
        assert_eq!(l.chars().count(), WIDTH);
        let long = step_line("✓", 2, 7, "System", &"x".repeat(100), "0.4 s");
        assert_eq!(long.chars().count(), WIDTH);
        assert!(long.contains('…'));
        // dix étapes ou plus: le numéro aligné, le résumé et la durée à la même colonne (R13)
        let nine = step_line("✓", 9, 11, "Tracearr", "3.3.0, two_factor", "7 s");
        let ten = step_line("✓", 10, 11, "wg-easy", "15.5.0, two_factor", "47 s");
        assert!(nine.starts_with("  ✓ [ 9/11] Tracearr    3.3.0"));
        assert!(ten.starts_with("  ✓ [10/11] wg-easy     15.5.0"));
        assert_eq!(nine.chars().count(), WIDTH);
        assert_eq!(ten.chars().count(), WIDTH);
        assert_eq!(nine.find("3.3.0"), l.find("29.9.3"));
    }
}
