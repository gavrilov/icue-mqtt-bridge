//! `fetch-sdk`: download the iCUE SDK DLL from Corsair's official release.
//!
//! The DLL is not shipped with this project because the SDK licence does not
//! allow redistribution. The download runs through Windows' own PowerShell
//! (no extra HTTP / zip dependencies in the exe); the file is only accepted
//! when its SHA-256 matches the known release and it carries a valid Corsair
//! signature.

use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;

use icue_sdk::{user_sdk_dir, DLL_NAME, SDK_DLL_SHA256, SDK_DOWNLOAD_URL, SDK_VERSION};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$tmp = Join-Path $env:TEMP ("icue-sdk-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
    if ($env:ICUE_FETCH_ZIP) {
        $zip = $env:ICUE_FETCH_ZIP
    } else {
        $zip = Join-Path $tmp 'sdk.zip'
        [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
        Invoke-WebRequest -UseBasicParsing -Uri $env:ICUE_FETCH_URL -OutFile $zip
    }
    # .NET directly: Expand-Archive breaks when this Windows PowerShell is
    # started from PowerShell 7 and inherits its module path.
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [IO.Compression.ZipFile]::ExtractToDirectory($zip, (Join-Path $tmp 'x'))
    $dll = Get-ChildItem -Path (Join-Path $tmp 'x') -Recurse -Filter $env:ICUE_FETCH_DLL |
        Where-Object { $_.FullName -match 'x64' } | Select-Object -First 1
    if (-not $dll) { throw "the archive does not contain $($env:ICUE_FETCH_DLL)" }
    $hash = (Get-FileHash -Algorithm SHA256 -Path $dll.FullName).Hash.ToLowerInvariant()
    if ($hash -ne $env:ICUE_FETCH_SHA256) { throw "unexpected SHA-256 $hash" }
    $sig = Get-AuthenticodeSignature -FilePath $dll.FullName
    if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Subject -notmatch 'Corsair') {
        throw "the DLL is not signed by Corsair (status $($sig.Status))"
    }
    New-Item -ItemType Directory -Force -Path $env:ICUE_FETCH_DEST | Out-Null
    Copy-Item -Force -Path $dll.FullName -Destination (Join-Path $env:ICUE_FETCH_DEST $env:ICUE_FETCH_DLL)
} finally {
    Remove-Item -Recurse -Force -Path $tmp -ErrorAction SilentlyContinue
}
"#;

/// `from`: an already downloaded SDK release zip to use instead of downloading.
pub fn run(from: Option<&Path>) -> i32 {
    let Some(dest) = user_sdk_dir() else {
        eprintln!("error: %LOCALAPPDATA% is not set");
        return 1;
    };
    match from {
        Some(zip) => println!("Installing the iCUE SDK DLL from {}", zip.display()),
        None => {
            println!("Downloading iCUE SDK {SDK_VERSION} from Corsair:");
            println!("  {SDK_DOWNLOAD_URL}");
        }
    }
    println!("The SDK is Corsair's software; by downloading it you accept Corsair's SDK licence");
    println!("(https://corsairofficial.github.io/cue-sdk/ - End User License Agreement).");
    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            SCRIPT,
        ])
        .env("ICUE_FETCH_URL", SDK_DOWNLOAD_URL)
        .env("ICUE_FETCH_DLL", DLL_NAME)
        .env("ICUE_FETCH_SHA256", SDK_DLL_SHA256)
        .env("ICUE_FETCH_DEST", &dest)
        // Windows PowerShell must load its own modules, not those of a
        // PowerShell 7 session this exe may have been started from.
        .env_remove("PSModulePath")
        .env(
            "ICUE_FETCH_ZIP",
            from.map(|p| p.as_os_str()).unwrap_or_default(),
        )
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    match output {
        Ok(out) if out.status.success() => {
            println!("Saved {}", dest.join(DLL_NAME).display());
            println!("SHA-256 and Corsair signature verified.");
            0
        }
        Ok(out) => {
            let text = String::from_utf8_lossy(&out.stderr);
            let first = text
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("unknown error");
            eprintln!("error: could not get the DLL: {}", first.trim());
            eprintln!(
                "Download {SDK_DOWNLOAD_URL} yourself and run `icue-mqtt-bridge fetch-sdk --from <zip>`, or copy redist\\x64\\{DLL_NAME} to {}",
                dest.display()
            );
            1
        }
        Err(err) => {
            eprintln!("error: could not start PowerShell: {err}");
            1
        }
    }
}
