//! Command line interface.
//!
//! The exe is a GUI-subsystem program (no console window when it starts at
//! logon), so the CLI attaches to the parent console for its output.
//! [`dispatch`] handles every command except the tray: for `run` without
//! `--headless` it returns [`Outcome::RunTray`] and the caller (the Tauri
//! app) takes over.

mod console;
mod doctor;
mod fetch_sdk;

use std::path::PathBuf;
use std::sync::mpsc;

use clap::{Parser, Subcommand};
use icue_core::config::{default_config_path, state_path, Config};
use icue_core::credentials::{store_password, target_name};
use icue_core::logging;
use icue_core::platform::{
    self, install_autostart, listen_for_signals, signal_running_instance, uninstall_autostart,
    Signal, SingleInstance,
};
use icue_core::{Bridge, BridgeOptions};

/// Build metadata embedded by the app's `build.rs`.
#[derive(Debug, Clone, Copy)]
pub struct BuildInfo {
    pub version: &'static str,
    pub commit: &'static str,
    pub commit_date: &'static str,
    pub build_date: &'static str,
}

impl BuildInfo {
    /// `0.1.0 (abc1234, 2026-01-01)`.
    pub fn long_version(&self) -> String {
        format!("{} ({}, {})", self.version, self.commit, self.commit_date)
    }
}

#[derive(Parser, Debug)]
#[command(
    name = "icue-mqtt-bridge",
    about = "Bridge between Corsair iCUE lighting and MQTT controllers such as Home Assistant",
    disable_version_flag = true
)]
struct Cli {
    /// Path of the config file [default: %APPDATA%\icue-mqtt-bridge\config.toml]
    #[arg(long, global = true, value_name = "PATH")]
    config: Option<PathBuf>,

    /// Print the version
    #[arg(short = 'V', long)]
    version: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Run the bridge with its tray icon (default)
    Run {
        /// Start in the tray without opening the window
        #[arg(long)]
        minimized: bool,
        /// Run without tray and window; stop with Ctrl+C or `icue-mqtt-bridge quit`
        #[arg(long)]
        headless: bool,
    },
    /// Check the iCUE SDK connection and the broker login, list devices; changes nothing
    Doctor,
    /// Start the bridge automatically at logon (Task Scheduler)
    Install,
    /// Remove the logon task
    Uninstall,
    /// Store the broker password in Windows Credential Manager
    SetPassword {
        /// Read the password from standard input instead of prompting
        #[arg(long)]
        password_stdin: bool,
    },
    /// Download the iCUE SDK DLL from Corsair's official release
    FetchSdk {
        /// Use an already downloaded SDK release zip instead of downloading
        #[arg(long, value_name = "ZIP")]
        from: Option<PathBuf>,
    },
    /// Ask the running bridge to release SDK control and exit
    Quit,
}

/// What the caller has to do after [`dispatch`].
#[derive(Debug)]
pub enum Outcome {
    /// The command is done; exit with this code.
    Exit(i32),
    /// Start the tray application.
    RunTray {
        config_path: PathBuf,
        minimized: bool,
    },
}

/// Parses the process arguments and runs the command.
pub fn dispatch(build: BuildInfo) -> Outcome {
    let args: Vec<String> = std::env::args().collect();
    let wants_tray = match args.get(1).map(String::as_str) {
        None => true,
        Some("run") => !args
            .iter()
            .any(|a| a == "--headless" || a == "--help" || a == "-h"),
        _ => false,
    };
    if !wants_tray {
        console::attach();
    }
    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(err) => {
            console::attach();
            let _ = err.print();
            return Outcome::Exit(if err.use_stderr() { 2 } else { 0 });
        }
    };
    if cli.version {
        println!("icue-mqtt-bridge {}", build.long_version());
        println!("built {}", build.build_date);
        return Outcome::Exit(0);
    }
    let config_path = cli.config.unwrap_or_else(default_config_path);
    match cli.command.unwrap_or(Command::Run {
        minimized: false,
        headless: false,
    }) {
        Command::Run {
            headless: false,
            minimized,
        } => Outcome::RunTray {
            config_path,
            minimized,
        },
        Command::Run { headless: true, .. } => Outcome::Exit(run_headless(&config_path, build)),
        Command::Doctor => Outcome::Exit(doctor::run(&config_path, build)),
        Command::Install => Outcome::Exit(install()),
        Command::Uninstall => Outcome::Exit(uninstall()),
        Command::SetPassword { password_stdin } => {
            Outcome::Exit(set_password(&config_path, password_stdin))
        }
        Command::FetchSdk { from } => Outcome::Exit(fetch_sdk::run(from.as_deref())),
        Command::Quit => Outcome::Exit(quit()),
    }
}

/// Loads the config, printing a readable error on failure.
fn load_config(path: &std::path::Path) -> Option<Config> {
    match Config::load(path) {
        Ok(config) => Some(config),
        Err(err) => {
            eprintln!("error: {err}");
            None
        }
    }
}

fn run_headless(config_path: &std::path::Path, build: BuildInfo) -> i32 {
    let Some(_instance) = SingleInstance::acquire() else {
        eprintln!("icue-mqtt-bridge is already running");
        return 1;
    };
    let _log = logging::init(&logging::log_dir(), true);
    tracing::info!(
        "icue-mqtt-bridge {} starting (headless)",
        build.long_version()
    );
    let Some(config) = load_config(config_path) else {
        return 1;
    };
    let (tx, rx) = mpsc::channel::<()>();
    let signal_tx = tx.clone();
    listen_for_signals(move |signal| {
        if signal == Signal::Quit {
            let _ = signal_tx.send(());
        }
    });
    console::on_ctrl_c(tx);
    let bridge = Bridge::start(BridgeOptions {
        config,
        config_path: Some(config_path.to_path_buf()),
        state_path: Some(state_path()),
        sw_version: build.version.to_string(),
        on_snapshot: Box::new(|_| {}),
    });
    let _ = rx.recv();
    tracing::info!("stop requested");
    bridge.shutdown();
    0
}

fn install() -> i32 {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(err) => {
            eprintln!("error: cannot find the path of this exe: {err}");
            return 1;
        }
    };
    match install_autostart(&exe) {
        Ok(()) => {
            println!(
                "Installed: task \"{}\" starts {} at logon.",
                platform::TASK_NAME,
                exe.display()
            );
            0
        }
        Err(err) => {
            eprintln!("error: could not create the logon task: {err}");
            1
        }
    }
}

fn uninstall() -> i32 {
    match uninstall_autostart() {
        Ok(()) => {
            println!("Removed the logon task \"{}\".", platform::TASK_NAME);
            0
        }
        Err(err) => {
            eprintln!("error: could not remove the logon task: {err}");
            1
        }
    }
}

fn set_password(config_path: &std::path::Path, from_stdin: bool) -> i32 {
    let Some(config) = load_config(config_path) else {
        return 1;
    };
    if config.mqtt.host.is_empty() || config.mqtt.username.is_empty() {
        eprintln!(
            "error: set mqtt.host and mqtt.username in {} first (or use the settings window)",
            config_path.display()
        );
        return 1;
    }
    let who = format!("{}@{}", config.mqtt.username, config.mqtt.host);
    let password = if from_stdin || console::stdin_is_redirected() {
        let mut line = String::new();
        if std::io::stdin().read_line(&mut line).is_err() {
            eprintln!("error: could not read the password from standard input");
            return 1;
        }
        line.trim_end_matches(['\r', '\n']).to_string()
    } else {
        match console::prompt_secret(&format!("MQTT password for {who}: ")) {
            Some(password) => password,
            None => {
                eprintln!("error: no console available; use --password-stdin");
                return 1;
            }
        }
    };
    if password.is_empty() {
        eprintln!("error: empty password, nothing stored");
        return 1;
    }
    match store_password(&config.mqtt.username, &config.mqtt.host, &password) {
        Ok(()) => {
            println!(
                "Stored the password for {who} in Windows Credential Manager (\"{}\").",
                target_name(&config.mqtt.username, &config.mqtt.host)
            );
            0
        }
        Err(err) => {
            eprintln!("error: {err}");
            1
        }
    }
}

fn quit() -> i32 {
    if signal_running_instance(Signal::Quit) {
        println!("Asked the running bridge to stop.");
        0
    } else {
        println!("icue-mqtt-bridge is not running.");
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn commands_from_the_spec_parse() {
        for args in [
            vec!["x"],
            vec!["x", "run"],
            vec!["x", "run", "--minimized"],
            vec!["x", "run", "--headless"],
            vec!["x", "doctor"],
            vec!["x", "install"],
            vec!["x", "uninstall"],
            vec!["x", "set-password"],
            vec!["x", "set-password", "--password-stdin"],
            vec!["x", "fetch-sdk"],
            vec!["x", "fetch-sdk", "--from", "C:\\dl\\sdk.zip"],
            vec!["x", "quit"],
            vec!["x", "--config", "C:\\a\\b.toml", "doctor"],
            vec!["x", "doctor", "--config", "C:\\a\\b.toml"],
        ] {
            assert!(Cli::try_parse_from(&args).is_ok(), "{args:?}");
        }
        assert!(Cli::try_parse_from(["x", "frobnicate"]).is_err());
    }

    #[test]
    fn config_flag_is_global() {
        let cli = Cli::try_parse_from(["x", "doctor", "--config", "c.toml"]).unwrap();
        assert_eq!(cli.config, Some(PathBuf::from("c.toml")));
        assert!(matches!(cli.command, Some(Command::Doctor)));
    }
}
