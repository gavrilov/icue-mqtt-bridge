//! Console-subsystem entry point for development: the same CLI as the
//! release exe, without building the Tauri app. `run` only works with
//! `--headless` here.
//!
//! `cargo run -p icue-cli --example devcli -- doctor`

fn main() {
    let build = icue_cli::BuildInfo {
        version: env!("CARGO_PKG_VERSION"),
        commit: "dev",
        commit_date: "dev",
        build_date: "dev",
    };
    match icue_cli::dispatch(build) {
        icue_cli::Outcome::Exit(code) => std::process::exit(code),
        icue_cli::Outcome::RunTray { .. } => {
            eprintln!("the tray needs the real app; use `run --headless` with devcli");
            std::process::exit(2);
        }
    }
}
