//! Build script of the app:
//!
//! 1. embeds the git commit, commit date and build date for the About tab,
//! 2. builds the window frontend (`ui/`, TypeScript -> `ui/dist`),
//! 3. runs `tauri-build` (Windows resources, icons, config validation).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// Days since 1970-01-01 to (year, month, day); Howard Hinnant's algorithm.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

fn build_date() -> String {
    // SOURCE_DATE_EPOCH keeps reproducible builds reproducible.
    let secs = std::env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0)
        });
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    let rem = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        rem / 3600,
        rem % 3600 / 60
    )
}

fn embed_build_info(root: &Path) {
    let mut commit =
        git(root, &["rev-parse", "--short=7", "HEAD"]).unwrap_or_else(|| "unknown".into());
    let dirty = git(root, &["status", "--porcelain", "--untracked-files=no"]).is_some();
    if dirty && commit != "unknown" {
        commit.push_str("-dirty");
    }
    let commit_date = git(root, &["log", "-1", "--format=%cs"]).unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=ICUE_GIT_COMMIT={commit}");
    println!("cargo:rustc-env=ICUE_GIT_COMMIT_DATE={commit_date}");
    println!("cargo:rustc-env=ICUE_BUILD_DATE={}", build_date());
    // Re-run when the checked-out commit changes.
    for path in [".git/HEAD", ".git/index"] {
        let p = root.join(path);
        if p.exists() {
            println!("cargo:rerun-if-changed={}", p.display());
        }
    }
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");
}

fn npm(ui: &Path, args: &[&str]) {
    let status = Command::new("cmd")
        .args(["/C", "npm"])
        .args(args)
        .current_dir(ui)
        .status();
    match status {
        Ok(s) if s.success() => {}
        Ok(s) => panic!("`npm {}` failed in {} ({s})", args.join(" "), ui.display()),
        Err(e) => panic!(
            "could not run npm ({e}). Node.js is required to build the window frontend in {}",
            ui.display()
        ),
    }
}

fn build_ui(root: &Path) {
    let ui = root.join("ui");
    for file in [
        "src",
        "index.html",
        "styles.css",
        "build.mjs",
        "tsconfig.json",
        "package.json",
    ] {
        println!("cargo:rerun-if-changed={}", ui.join(file).display());
    }
    if !ui.join("node_modules").join("typescript").exists() {
        let lock = ui.join("package-lock.json").exists();
        npm(
            &ui,
            &[
                if lock { "ci" } else { "install" },
                "--no-audit",
                "--no-fund",
            ],
        );
    }
    npm(&ui, &["run", "build"]);
}

fn main() {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("manifest dir"))
        .parent()
        .expect("workspace root")
        .to_path_buf();
    embed_build_info(&root);
    build_ui(&root);
    tauri_build::build();
}
