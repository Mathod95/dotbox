//! DOTBOX: le binaire qui installe et gère tout le reste (spécification: les pages Getting Started).

mod add;
mod apps;
mod authelia;
mod authelia_cmd;
mod autoupdate;
mod backup;
mod card;
mod catalog;
mod clack;
mod client;
mod config;
mod config_cmd;
mod crowdsec;
mod docker;
mod doctor;
mod engine;
mod github;
mod help;
mod init;
mod link;
mod log;
mod manage;
mod motd;
mod out;
mod prompt;
mod restore;
mod rootcmd;
mod secrets;
mod serve;
mod shortcut;
mod ssh;
mod status;
mod sync;
mod system;
mod traefik;
mod trust;
mod ui;
mod uninstall;
mod upgrade;
mod vpn;
mod wizard;

use clap::{Parser, Subcommand};
use std::process::ExitCode;

/// Self-hosted apps on Docker Compose, behind Traefik and Authelia.
#[derive(Parser)]
#[command(name = "dotbox", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,

    /// Do the work in this command, as root, without the DOTBOX service (rescue over SSH)
    #[arg(long, global = true)]
    local: bool,

    /// JSON output, for scripts (list, info, status, doctor, diff, update, version, config)
    #[arg(long, global = true)]
    json: bool,

    /// Answer yes to confirmations
    #[arg(short = 'y', long, global = true)]
    yes: bool,

    /// Only print errors
    #[arg(short, long, global = true)]
    quiet: bool,

    /// Output without colors (NO_COLOR is respected too)
    #[arg(long, global = true)]
    no_color: bool,
}

// L'aide ne liste que les commandes qui marchent vraiment: les autres arriveront à mesure.
#[derive(Subcommand)]
enum Command {
    /// Set up the server: checks, sudo, the user that runs the apps, Docker, Traefik, Authelia, CrowdSec and the DOTBOX service
    Init(init::Args),

    /// The core and the apps: version, state, address, and the last doctor's summary
    Status,

    /// Check the server and say what to do: Docker, DNS, certificates, CrowdSec, updates, SSH, disk
    Doctor,

    /// The SSH welcome message: the server, the apps and what needs you, as at login
    Motd {
        /// Run the cached checks again now: doctor, the catalog, the latest release, CrowdSec
        #[arg(long)]
        refresh: bool,
        /// Called at each login shell by /etc/profile.d/dotbox-motd.sh, as root
        #[arg(long, hide = true)]
        login: bool,
    },

    /// The catalog, with the installed apps
    List {
        /// Only the apps whose name or role contains this
        search: Option<String>,
    },

    /// What DOTBOX knows about an app: image, state, address, access, folders, ports
    Info {
        #[arg(value_name = "APP")]
        app: String,
    },

    /// Install apps from the catalog, behind Traefik and Authelia
    Install(apps::InstallArgs),

    /// Remove an app, keeping its configuration (--purge deletes it)
    Remove(apps::RemoveArgs),

    /// Start an app
    Start(AppArg),

    /// Stop an app
    Stop(AppArg),

    /// Restart an app, or a container of the core (sudo)
    Restart(AppArg),

    /// An app's logs, or a core container's (traefik, authelia, crowdsec)
    Logs {
        #[arg(value_name = "APP")]
        app: String,
        /// Follow them live, until Ctrl+C
        #[arg(short, long)]
        follow: bool,
        /// How many lines from the end
        #[arg(long, default_value_t = 100)]
        tail: u32,
    },

    /// Run a command in an app's container, or a shell without one (root)
    Exec {
        #[arg(value_name = "APP")]
        app: String,
        /// The command and its arguments, after --
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = "COMMAND"
        )]
        command: Vec<String>,
    },

    /// Open the app's compose.override.yml in your editor, check it, then apply it (root)
    Edit(AppArg),

    /// Turn a compose file into an app of your own, in /opt/dotbox/apps (root)
    Add {
        /// The compose file: the app, and up to four services alongside (a database)
        #[arg(value_name = "COMPOSE.YML")]
        file: String,
        /// The app's name, also its subdomain
        #[arg(long, value_name = "APP")]
        name: String,
        /// The web port in the container, when the compose does not say it
        #[arg(long)]
        port: Option<u16>,
    },

    /// Read the catalog on GitHub and update apps, one at a time (no app: only say what is behind)
    Update {
        #[arg(value_name = "APP")]
        apps: Vec<String>,
        /// Every app that is behind
        #[arg(long)]
        all: bool,
        /// Put back the image from before the last update of this app
        #[arg(long)]
        rollback: bool,
        /// What dotbox-update.timer runs: the apps of update.apps that are behind, each backed up first
        #[arg(long)]
        auto: bool,
        /// Show every sub-step as it happens (they are always in the log)
        #[arg(long)]
        verbose: bool,
    },

    /// The gap between what is wanted and what runs, without changing anything
    Diff,

    /// Apply dotbox.yml: show the plan, ask, then apply (never changes a version)
    Sync {
        /// Only these: ssh, dotbox, traefik, authelia, crowdsec or an installed app
        #[arg(value_name = "TARGET")]
        targets: Vec<String>,
        /// Show every sub-step as it happens (they are always in the log)
        #[arg(long)]
        verbose: bool,
    },

    /// Back up /opt/dotbox and each app, compressed and encrypted, app by app
    Backup {
        /// Only this app (or dotbox, the config)
        #[arg(long)]
        app: Option<String>,
        /// A folder of the server instead of backup.destinations
        #[arg(long, value_name = "DEST")]
        to: Option<String>,
        /// Send each archive straight to the remote destinations, nothing on the server's disk
        #[arg(long)]
        stream: bool,
        /// Show every sub-step as it happens (they are always in the log)
        #[arg(long)]
        verbose: bool,
    },

    /// Restore a backup: latest, a date, or an archive's path (root)
    Restore {
        /// latest, a date (2026-11-22 or 2026-11-22-0400), or the path of an archive
        #[arg(value_name = "ARCHIVE")]
        what: String,
        /// Only this app
        #[arg(long)]
        app: Option<String>,
        /// The backup key, when it is not /opt/dotbox/secrets/backup.key
        #[arg(long, value_name = "FILE")]
        key: Option<String>,
        /// Show every sub-step as it happens (they are always in the log)
        #[arg(long)]
        verbose: bool,
    },

    /// Remove DOTBOX from this server: the apps, the core, the service (root). Keeps /data,
    /// /backups and the users
    Uninstall {
        /// Remove Docker too: its packages, its repository and /var/lib/docker
        #[arg(long)]
        docker: bool,
        /// Show every sub-step as it happens (they are always in the log)
        #[arg(long)]
        verbose: bool,
    },

    /// The version of this command and of the DOTBOX service
    Version,

    /// Update DOTBOX itself to the latest release (root)
    Upgrade {
        /// Show every sub-step as it happens (they are always in the log)
        #[arg(long)]
        verbose: bool,
    },

    /// Read or change dotbox.yml, one key at a time: dotbox diff shows the plan, dotbox sync applies it
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },

    /// The shell completion script (bash, zsh or fish), on standard output
    Completion { shell: clap_complete::Shell },

    /// Trusted networks: from home or your own VPN device, Authelia asks for less (root)
    Trust {
        #[command(subcommand)]
        action: trust::Action,
    },

    /// The SSH hardening (ssh.hardened): confirm it from a new SSH connection (root)
    Ssh {
        #[command(subcommand)]
        action: ssh::Action,
    },

    /// The password of an account Dotbox made in an app, like Jellyfin's (root only)
    Password {
        /// The app, like jellyfin
        app: String,
    },

    /// Authelia, the login page: web password and verification codes
    Authelia {
        #[command(subcommand)]
        action: authelia_cmd::Action,
    },

    /// Run the DOTBOX service, which the CLI talks to (started by systemd: dotbox.service)
    // Caché de l'aide: on ne la tape pas soi-même (choix de Mathod95 du 20 novembre 2026).
    #[command(hide = true)]
    Serve,
}

#[derive(Subcommand)]
enum ConfigAction {
    /// Every key and its value, or one key's value
    Get {
        /// domain, ca, backup.schedule, backup.keep, motd.enabled, ssh.hardened, ssh.forwarding, apps.<app>.subdomain, apps.<app>.access
        key: Option<String>,
    },
    /// Check a value, then write it to dotbox.yml (applies nothing)
    Set {
        /// domain, ca, backup.schedule, backup.keep, motd.enabled, ssh.hardened, ssh.forwarding, apps.<app>.subdomain, apps.<app>.access
        key: String,
        value: String,
    },
}

#[derive(clap::Args)]
struct AppArg {
    #[arg(value_name = "APP")]
    app: String,
    /// Show every sub-step as it happens (they are always in the log)
    #[arg(long)]
    verbose: bool,
}

fn json_or<T: serde::Serialize>(json: bool, v: &T, print: impl FnOnce(&T)) {
    if json {
        clack::put(&serde_json::to_string_pretty(v).unwrap_or_default());
    } else {
        print(v);
    }
}

/// --local: le travail se fait ici, ce qui demande root.
fn local_root(what: &str) -> Result<(), String> {
    if system::effective_uid()? != 0 {
        return Err(format!("--local works as root: sudo dotbox {what} --local"));
    }
    Ok(())
}

fn local_status(json: bool) -> Result<(), String> {
    local_root("status")?;
    let st = status::collect()?;
    if json {
        clack::put(&serde_json::to_string_pretty(&st).unwrap_or_default());
    } else {
        status::print(&st);
    }
    Ok(())
}

fn local_doctor(json: bool) -> Result<(), String> {
    local_root("doctor")?;
    let r = clack::waiting("checking the server", doctor::run)?;
    if json {
        clack::put(&serde_json::to_string_pretty(&r).unwrap_or_default());
    } else {
        doctor::print(&r);
    }
    if r.problems() > 0 {
        Err(String::new())
    } else {
        Ok(())
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(asked) = help::wanted(&args) {
        if args.iter().any(|a| a == "--no-color")
            || std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty())
        {
            console::set_colors_enabled(false);
            console::set_colors_enabled_stderr(false);
        }
        // Demandée: sur la sortie standard. Sans commande: sur la sortie d'erreur, code 2, comme clap.
        if asked {
            print!("{}", help::text());
            return ExitCode::SUCCESS;
        }
        let text = help::text();
        if console::colors_enabled_stderr() {
            eprint!("{text}");
        } else {
            eprint!("{}", console::strip_ansi_codes(&text));
        }
        return ExitCode::from(2);
    }
    let cli = Cli::parse();
    let (local, json) = (cli.local, cli.json);
    out::set_quiet(cli.quiet);
    if cli.no_color || std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        console::set_colors_enabled(false);
        console::set_colors_enabled_stderr(false);
    }
    let result = match cli.command {
        Command::Init(args) => init::run(&args),
        Command::Status if local => local_status(json),
        Command::Status => client::status(json),
        Command::Doctor if local => local_doctor(json),
        Command::Doctor => client::doctor(json),
        Command::Motd { login: true, .. } => {
            motd::login();
            Ok(())
        }
        // en root, sans le service: la connexion SSH ne dépend pas de lui
        Command::Motd { refresh, .. } if system::effective_uid() == Ok(0) => {
            motd::local(refresh, json)
        }
        Command::Motd { refresh, .. } => client::motd(refresh, json),
        Command::List { search } if local => local_root("list").and_then(|_| {
            manage::list(search.as_deref().unwrap_or_default())
                .map(|l| json_or(json, &l, |l| manage::print_list(l)))
        }),
        Command::List { search } => client::list(search.as_deref().unwrap_or_default(), json),
        Command::Info { app } if local => local_root("info")
            .and_then(|_| manage::info(&app).map(|i| json_or(json, &i, manage::print_info))),
        Command::Info { app } => client::info(&app, json),
        Command::Install(mut args) if local => apps::ask_vpn_device(&mut args, cli.yes)
            .and_then(|_| apps::ask_wizard(&mut args, cli.yes, true))
            .and_then(|_| apps::install(&args)),
        Command::Install(mut args) => apps::ask_vpn_device(&mut args, cli.yes)
            .and_then(|_| apps::ask_wizard(&mut args, cli.yes, false))
            .and_then(|_| client::install(&args)),
        Command::Remove(mut args) if local => {
            args.yes = cli.yes;
            apps::remove(&args)
        }
        Command::Remove(mut args) => {
            args.yes = cli.yes;
            client::remove(&args)
        }
        Command::Start(a) if local => manage::lifecycle("start", &a.app, a.verbose),
        Command::Start(a) => client::lifecycle("start", &a.app, a.verbose),
        Command::Stop(a) if local => manage::lifecycle("stop", &a.app, a.verbose),
        Command::Stop(a) => client::lifecycle("stop", &a.app, a.verbose),
        Command::Restart(a) if crate::status::CORE.contains(&a.app.as_str()) => {
            manage::restart_core(&a.app, a.verbose)
        }
        Command::Restart(a) if local => manage::lifecycle("restart", &a.app, a.verbose),
        Command::Restart(a) => client::lifecycle("restart", &a.app, a.verbose),
        Command::Logs { app, follow, tail } if local => {
            local_root("logs").and_then(|_| manage::logs_local(&app, tail, follow))
        }
        Command::Logs { app, follow, tail } => client::logs(&app, tail, follow),
        Command::Update {
            apps,
            all,
            rollback,
            auto,
            verbose,
        } if local => {
            if auto {
                manage::auto_args(&apps, all, rollback).and_then(|()| autoupdate::run(verbose))
            } else {
                manage::update(&apps, all, rollback, verbose)
            }
        }
        Command::Update {
            apps,
            all,
            rollback,
            auto,
            verbose,
        } => (if auto {
            manage::auto_args(&apps, all, rollback)
        } else {
            Ok(())
        })
        .and_then(|()| client::update(&apps, all, rollback, auto, verbose, json)),
        Command::Exec { app, command } => rootcmd::exec(&app, &command),
        Command::Edit(a) => rootcmd::edit(&a.app, a.verbose),
        Command::Add { file, name, port } => add::run(&file, &name, port),
        Command::Diff if local => local_root("diff").and_then(|_| {
            let g = sync::plan()?;
            json_or(json, &g, |g| sync::print_diff(g, github::stored().as_ref()));
            if sync::differences(&g) == 0 {
                Ok(())
            } else {
                Err(String::new())
            }
        }),
        Command::Diff => client::diff(json),
        Command::Sync { targets, verbose } if local => sync::run(&targets, cli.yes, verbose),
        Command::Sync { targets, verbose } => client::sync(&targets, cli.yes, verbose),
        Command::Config {
            action: ConfigAction::Get { key },
        } if local => local_root("config").and_then(|_| {
            let l = config_cmd::get(key.as_deref())?;
            json_or(json, &l, |l| config_cmd::print_get(l, key.is_some()));
            Ok(())
        }),
        Command::Config {
            action: ConfigAction::Get { key },
        } => client::config_get(key.as_deref(), json),
        // le durcissement SSH: la porte du serveur, avec sudo seulement, jamais par le service
        Command::Config {
            action: ConfigAction::Set { key, value },
        } if key.starts_with("ssh.") && !local => match system::effective_uid() {
            Ok(0) => {
                config_cmd::set(&key, &value).map(|c| json_or(json, &c, config_cmd::print_set))
            }
            Ok(_) => Err(format!(
                "{key} changes with sudo only: sudo dotbox config set {key} {value}"
            )),
            Err(e) => Err(e),
        },
        Command::Config {
            action: ConfigAction::Set { key, value },
        } if local => {
            config_cmd::set(&key, &value).map(|c| json_or(json, &c, config_cmd::print_set))
        }
        Command::Config {
            action: ConfigAction::Set { key, value },
        } => client::config_set(&key, &value, json),
        Command::Backup {
            app,
            to,
            stream,
            verbose,
        } if local => backup::run(app.as_deref(), to.as_deref(), stream, verbose),
        Command::Backup {
            app,
            to,
            stream,
            verbose,
        } => client::backup(app.as_deref(), to.as_deref(), stream, verbose, json),
        Command::Restore {
            what,
            app,
            key,
            verbose,
        } => restore::run(&what, app.as_deref(), key.as_deref(), cli.yes, verbose),
        Command::Uninstall { docker, verbose } => uninstall::run(docker, cli.yes, verbose),
        Command::Version => client::version(json),
        Command::Upgrade { verbose } => upgrade::run(verbose),
        Command::Completion { shell } => {
            use std::io::Write;
            let script = shortcut::completion(shell);
            let _ = std::io::stdout().write_all(script.as_bytes());
            Ok(())
        }
        Command::Password { app } => wizard::show(&app),
        Command::Authelia { action } => authelia_cmd::run(&action),
        Command::Ssh { action } => ssh::run(&action),
        Command::Trust { action } => trust::run(&action, cli.yes),
        Command::Serve => serve::run(),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        // déjà affichée (dotbox init montre l'étape en échec et la fin du log)
        Err(e) if e.is_empty() => ExitCode::FAILURE,
        Err(e) => {
            out::error(&e);
            ExitCode::FAILURE
        }
    }
}
