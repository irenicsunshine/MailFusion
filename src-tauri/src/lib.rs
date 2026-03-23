// MailFusion — Gmail backend
//
// ALL Gmail interaction is through spawned `gws` child processes.
// Zero direct HTTP calls to any Google endpoint.
// Zero googleapis / google-auth-library imports.
// gws CLI docs: https://github.com/google/gws

use std::sync::Mutex;
use base64::{engine::general_purpose, Engine as _};
use serde::{Deserialize, Serialize};
use tauri::Emitter;

// ─── Platform binary names ────────────────────────────────────────────────────
// On Windows, npm and gws are installed as .cmd batch scripts.

#[cfg(windows)]
const GWS_BIN: &str = "gws.cmd";
#[cfg(not(windows))]
const GWS_BIN: &str = "gws";

#[cfg(windows)]
const NPM_BIN: &str = "npm.cmd";
#[cfg(not(windows))]
const NPM_BIN: &str = "npm";

// ─── Azure / Outlook constants (still compile-time for Outlook REST) ──────────
const AZURE_TENANT_ID: &str = env!("AZURE_TENANT_ID");
const AZURE_CLIENT_ID: &str = env!("AZURE_CLIENT_ID");
const AZURE_CLIENT_SECRET: &str = env!("AZURE_CLIENT_SECRET");
const GRAPH_API_BASE: &str = "https://graph.microsoft.com/v1.0";

// ─── gcloud CLI detection + auto-install ─────────────────────────────────────
//
// Authentication is handled entirely by `gws auth setup` which uses the
// gcloud CLI to create a Google Cloud project + OAuth credentials on the
// user's machine automatically. No client_secret.json is needed.

/// Returns the directory where we install gcloud when it is not already present.
fn gcloud_install_dir() -> std::path::PathBuf {
    #[cfg(windows)]
    {
        let base = std::env::var("LOCALAPPDATA")
            .or_else(|_| std::env::var("USERPROFILE").map(|p| format!("{}/AppData/Local", p)))
            .unwrap_or_else(|_| ".".to_string());
        std::path::PathBuf::from(base)
            .join("Google")
            .join("Cloud SDK")
            .join("google-cloud-sdk")
    }
    #[cfg(not(windows))]
    {
        dirs::home_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("google-cloud-sdk")
    }
}

/// Returns the bin directory of the installed gcloud SDK.
fn gcloud_bin_dir() -> std::path::PathBuf {
    gcloud_install_dir().join("bin")
}

/// Checks whether gcloud is available (on PATH or at the known install location).
fn gcloud_is_installed() -> bool {
    #[cfg(windows)]
    let exe = "gcloud.cmd";
    #[cfg(not(windows))]
    let exe = "gcloud";

    // Check PATH first
    let in_path = std::process::Command::new(exe)
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if in_path {
        return true;
    }
    // Fall back to the known local install location
    gcloud_bin_dir().join(exe).exists()
}

/// Builds a PATH string that prepends the locally-installed gcloud bin dir
/// so that gws can find gcloud even before the user's shell has been reloaded.
fn augmented_path() -> String {
    let gcloud_bin = gcloud_bin_dir();
    let existing = std::env::var("PATH").unwrap_or_default();
    if gcloud_bin.exists() {
        #[cfg(windows)]
        { format!("{};{}", gcloud_bin.display(), existing) }
        #[cfg(not(windows))]
        { format!("{}:{}", gcloud_bin.display(), existing) }
    } else {
        existing
    }
}

/// Downloads and silently installs the Google Cloud SDK.
#[cfg(windows)]
fn install_gcloud() -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let temp = std::env::var("TEMP").unwrap_or_else(|_| "C:\\Windows\\Temp".to_string());
    let installer = format!("{}\\gcloud_installer.exe", temp);
    let url = "https://dl.google.com/dl/cloudsdk/channels/rapid/GoogleCloudSDKInstaller.exe";

    // Download via PowerShell
    let dl = std::process::Command::new("powershell")
        .creation_flags(0x08000000)
        .args([
            "-NoProfile", "-ExecutionPolicy", "Bypass", "-Command",
            &format!(
                "Invoke-WebRequest -Uri '{}' -OutFile '{}' -UseBasicParsing",
                url, installer
            ),
        ])
        .output()
        .map_err(|e| format!("PowerShell download failed: {}", e))?;
    if !dl.status.success() {
        return Err(format!(
            "Failed to download gcloud installer: {}",
            String::from_utf8_lossy(&dl.stderr).trim()
        ));
    }

    // Silent install (/S = silent, /noreporting = no usage stats)
    let install = std::process::Command::new(&installer)
        .creation_flags(0x08000000)
        .args(["/S", "/noreporting"])
        .output()
        .map_err(|e| format!("gcloud installer failed to launch: {}", e))?;
    if install.status.success() {
        Ok(())
    } else {
        Err("Google Cloud SDK installation failed. Install manually from https://cloud.google.com/sdk/docs/install".to_string())
    }
}

#[cfg(not(windows))]
fn install_gcloud() -> Result<(), String> {
    let home = dirs::home_dir().ok_or("Cannot determine home directory")?;

    // Detect OS + arch
    #[cfg(target_os = "macos")]
    let os = "darwin";
    #[cfg(target_os = "linux")]
    let os = "linux";

    let arch_raw = std::process::Command::new("uname")
        .arg("-m")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|_| "x86_64".to_string());
    let arch = if arch_raw.contains("arm") || arch_raw.contains("aarch64") { "arm" } else { "x86_64" };

    let archive = format!("google-cloud-cli-{}-{}.tar.gz", os, arch);
    let url = format!("https://dl.google.com/dl/cloudsdk/channels/rapid/downloads/{}", archive);
    let archive_path = home.join(&archive);

    // Download
    let dl = std::process::Command::new("curl")
        .args(["-fsSL", "-o", archive_path.to_str().unwrap_or(""), &url])
        .output()
        .map_err(|e| format!("curl not found — cannot download gcloud: {}", e))?;
    if !dl.status.success() {
        return Err(format!(
            "Failed to download gcloud: {}",
            String::from_utf8_lossy(&dl.stderr).trim()
        ));
    }

    // Extract into home dir
    let extract = std::process::Command::new("tar")
        .args(["-xzf", archive_path.to_str().unwrap_or(""), "-C", home.to_str().unwrap_or(".")])
        .output()
        .map_err(|e| format!("tar failed: {}", e))?;
    if !extract.status.success() {
        return Err("Failed to extract gcloud archive".to_string());
    }
    let _ = std::fs::remove_file(&archive_path);

    // Run install.sh to register PATH entries in shell configs
    let install_sh = home.join("google-cloud-sdk").join("install.sh");
    let install = std::process::Command::new("bash")
        .args([
            install_sh.to_str().unwrap_or(""),
            "--quiet",
            "--usage-reporting=false",
        ])
        .output()
        .map_err(|e| format!("Failed to run install.sh: {}", e))?;
    if !install.status.success() {
        return Err(format!(
            "gcloud install.sh failed: {}",
            String::from_utf8_lossy(&install.stderr).trim()
        ));
    }
    Ok(())
}


// ─── App state ────────────────────────────────────────────────────────────────

pub struct AppState {
    current_account: Mutex<Option<String>>,
    http_client: reqwest::Client,
}

// ─── Shared data types ────────────────────────────────────────────────────────

#[derive(Serialize, Deserialize, Clone)]
pub struct EmailHeader {
    pub id: String,
    pub subject: String,
    pub from: String,
    pub date: String,
    pub snippet: String,
    pub is_read: bool,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct AttachmentInfo {
    pub id: String,
    pub name: String,
    pub size: i64,
    pub content_type: String,
}

#[derive(Serialize, Deserialize)]
pub struct EmailBody {
    pub html: Option<String>,
    pub plain: Option<String>,
    pub attachments: Vec<AttachmentInfo>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct ComposeAttachment {
    pub name: String,
    pub data: String,         // base64-encoded file bytes
    pub content_type: String,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct OutlookEmail {
    pub id: String,
    pub subject: String,
    pub from: String,
    pub to: String,
    pub date: String,
    pub snippet: String,
    pub is_read: bool,
    pub conversation_id: String,
}

#[derive(Serialize, Deserialize)]
struct SessionInfo {
    email: String,
    logged_in_at: String,
    gws_config_dir: String,
}

// ─── Per-user folder layout ───────────────────────────────────────────────────
//
//  ~/.config/mailfusion/
//  └── users/
//      └── alice_at_gmail_dot_com/
//          ├── gws_config/
//          │   ├── client_secret.json  ← generated by `gws auth setup` per user
//          │   ├── config.yaml         ← tells gws which account
//          │   └── credentials/        ← gws stores OAuth tokens here
//          └── session.json            ← written after successful login

fn mailfusion_config_dir() -> std::path::PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("mailfusion")
}

fn sanitize_email(email: &str) -> String {
    email.replace('@', "_at_").replace('.', "_dot_")
}

fn user_dir(email: &str) -> std::path::PathBuf {
    mailfusion_config_dir()
        .join("users")
        .join(sanitize_email(email))
}

fn gws_config_dir(email: &str) -> std::path::PathBuf {
    user_dir(email).join("gws_config")
}

fn session_file(email: &str) -> std::path::PathBuf {
    user_dir(email).join("session.json")
}

fn accounts_file() -> std::path::PathBuf {
    mailfusion_config_dir().join("accounts.json")
}

fn load_accounts() -> Vec<String> {
    std::fs::read_to_string(accounts_file())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_accounts(accounts: &[String]) -> Result<(), String> {
    let path = accounts_file();
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    std::fs::write(
        &path,
        serde_json::to_string(accounts).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

fn add_account(email: &str) -> Result<(), String> {
    let mut list = load_accounts();
    if !list.iter().any(|a| a == email) {
        list.push(email.to_string());
        save_accounts(&list)?;
    }
    Ok(())
}

fn remove_account(email: &str) -> Result<(), String> {
    let list: Vec<String> = load_accounts()
        .into_iter()
        .filter(|a| a != email)
        .collect();
    save_accounts(&list)
}

fn write_session(email: &str) -> Result<(), String> {
    let path = session_file(email);
    let info = SessionInfo {
        email: email.to_string(),
        logged_in_at: chrono::Utc::now().to_rfc3339(),
        gws_config_dir: gws_config_dir(email).to_string_lossy().to_string(),
    };
    std::fs::write(
        &path,
        serde_json::to_string_pretty(&info).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}


// ─── gws subprocess helpers ───────────────────────────────────────────────────

/// Suppress the console window on Windows for every child process.
#[cfg(windows)]
fn no_window(cmd: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x08000000);
}
#[cfg(not(windows))]
fn no_window(_cmd: &mut std::process::Command) {}

fn emit_status(app: &tauri::AppHandle, msg: &str) {
    let _ = app.emit("auth-status", msg);
}

fn gws_is_installed() -> bool {
    let mut cmd = std::process::Command::new(GWS_BIN);
    cmd.arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    no_window(&mut cmd);
    cmd.status().map(|s| s.success()).unwrap_or(false)
}

fn install_gws() -> Result<(), String> {
    let mut cmd = std::process::Command::new(NPM_BIN);
    cmd.args(["install", "-g", "@googleworkspace/cli"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    no_window(&mut cmd);

    let out = cmd.output().map_err(|_| {
        "Node.js / npm not found. Install Node.js 18+ from https://nodejs.org".to_string()
    })?;

    if out.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr);
        Err(format!("npm install failed: {}", stderr.trim()))
    }
}

/// Runs a gws command that returns JSON on stdout.
/// GOOGLE_WORKSPACE_CLI_CONFIG_DIR isolates this user's tokens from every other account.
fn run_gws_json(
    config_dir: &std::path::Path,
    args: &[&str],
) -> Result<serde_json::Value, String> {
    let mut cmd = std::process::Command::new(GWS_BIN);
    cmd.args(args)
        .env("PATH", augmented_path())
        .env("GOOGLE_WORKSPACE_CLI_CONFIG_DIR", config_dir)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    no_window(&mut cmd);

    let output = cmd.output().map_err(|_| {
        "gws CLI not found. It will be installed automatically on next sign-in.".to_string()
    })?;

    match output.status.code() {
        Some(0) => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            if stdout.trim().is_empty() {
                return Ok(serde_json::json!({}));
            }
            serde_json::from_str(&stdout)
                .map_err(|e| format!("Failed to parse gws response: {}", e))
        }
        Some(2) => Err("Not authenticated with Google. Please sign in.".to_string()),
        _ => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let msg = if !stderr.trim().is_empty() { stderr } else { stdout };
            Err(format!("gws error: {}", msg.trim()))
        }
    }
}

/// Opens the system browser without spawning a visible terminal.
fn open_in_browser(url: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("cmd")
            .args(["/c", "start", "", url])
            .creation_flags(0x08000000)
            .spawn();
    }
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

/// Spawns `gws auth login` with stdout piped.
///
/// A background thread reads gws output line by line.  The moment a line
/// containing `https://` appears (the Google OAuth URL), it is opened in the
/// system browser via `open_in_browser()` and an `auth-status` event is
/// emitted.  The calling thread blocks until gws exits — i.e. until the user
/// finishes the OAuth flow in the browser and gws writes the token to disk.
///
/// `BROWSER=echo` is set so gws calls `echo <url>` instead of trying to open
/// the browser itself, guaranteeing the URL lands on stdout regardless of
/// which platform / browser-opener gws uses internally.
/// Spawns a gws auth command (`auth setup` or `auth login`) and handles the
/// browser OAuth URL automatically. Both stdout and stderr are drained
/// concurrently to avoid pipe buffer deadlocks. The first `https://` URL
/// seen on either stream is opened in the system browser.
fn run_gws_auth_cmd(
    args: &[&str],
    config_dir: &std::path::Path,
    app: &tauri::AppHandle,
) -> Result<(), String> {
    use std::io::BufRead;
    use std::process::Stdio;
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

    let mut cmd = std::process::Command::new(GWS_BIN);
    cmd.args(args)
        .env("PATH", augmented_path())
        .env("GOOGLE_WORKSPACE_CLI_CONFIG_DIR", config_dir)
        // BROWSER=echo: when gws tries to open the browser it runs
        // `echo <url>`, which prints the OAuth URL to stdout for us to capture.
        .env("BROWSER", "echo")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    no_window(&mut cmd);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start gws {}: {}", args.join(" "), e))?;

    // Track whether we have already opened the browser so we don't do it twice
    // if the URL appears on both stdout and stderr.
    let browser_opened = Arc::new(AtomicBool::new(false));

    // Helper closure: open browser on first URL seen, emit status event.
    let make_url_handler = |stream_name: &'static str, app_h: tauri::AppHandle, opened: Arc<AtomicBool>| {
        move |reader: Box<dyn std::io::Read + Send>| {
            let buf = std::io::BufReader::new(reader);
            for line in buf.lines() {
                let line = line.unwrap_or_default();
                // Look for the OAuth URL anywhere in the line (gws may prefix it).
                let url_start = line.find("https://");
                if let Some(pos) = url_start {
                    let url = line[pos..].split_whitespace().next().unwrap_or("").to_string();
                    if !url.is_empty() && !opened.swap(true, Ordering::SeqCst) {
                        eprintln!("[gws {}] OAuth URL captured", stream_name);
                        open_in_browser(&url);
                        let _ = app_h.emit(
                            "auth-status",
                            "Browser opened — please complete Google sign-in in your browser…",
                        );
                    }
                }
            }
        }
    };

    // Drain both stdout and stderr concurrently so neither pipe buffer blocks.
    let stdout = child.stdout.take().ok_or("Failed to capture gws stdout")?;
    let stderr = child.stderr.take().ok_or("Failed to capture gws stderr")?;

    let opened_for_stdout = Arc::clone(&browser_opened);
    let app_for_stdout = app.clone();
    let stdout_thread = std::thread::spawn(move || {
        make_url_handler("stdout", app_for_stdout, opened_for_stdout)(Box::new(stdout));
    });

    let opened_for_stderr = Arc::clone(&browser_opened);
    let app_for_stderr = app.clone();
    let stderr_thread = std::thread::spawn(move || {
        make_url_handler("stderr", app_for_stderr, opened_for_stderr)(Box::new(stderr));
    });

    // Block until the OAuth round-trip is done and gws exits.
    let status = child.wait().map_err(|e| e.to_string())?;
    let _ = stdout_thread.join();
    let _ = stderr_thread.join();

    if status.success() {
        Ok(())
    } else {
        Err("Authentication failed or was cancelled. Please try again.".to_string())
    }
}

/// `gws auth setup` — creates a GCP project, enables the Gmail API, and logs in.
/// This is the one-time setup step; it does not require a client_secret.json.
fn run_gws_auth_setup(config_dir: &std::path::Path, app: &tauri::AppHandle) -> Result<(), String> {
    run_gws_auth_cmd(&["auth", "setup"], config_dir, app)
}

/// `gws auth login -s gmail` — re-authenticates using credentials already created
/// by a prior `gws auth setup` run.
#[allow(dead_code)]
fn run_gws_auth_login(config_dir: &std::path::Path, app: &tauri::AppHandle) -> Result<(), String> {
    run_gws_auth_cmd(&["auth", "login", "-s", "gmail"], config_dir, app)
}

// ─── Inbox fetch helper (reused by authenticate + fetch_inbox) ────────────────

async fn fetch_gws_inbox(
    email: &str,
    label: &'static str,
    max: u32,
) -> Result<Vec<EmailHeader>, String> {
    let config = gws_config_dir(email);

    // List message IDs
    let cfg = config.clone();
    let list_params = serde_json::json!({
        "userId": "me",
        "maxResults": max,
        "labelIds": [label]
    })
    .to_string();

    let list = tokio::task::spawn_blocking(move || {
        run_gws_json(
            &cfg,
            &["gmail", "users", "messages", "list", "--params", &list_params],
        )
    })
    .await
    .map_err(|e| e.to_string())??;

    let ids: Vec<String> = list["messages"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|m| m["id"].as_str().map(|s| s.to_string()))
        .collect();

    // Fetch metadata concurrently (10 at a time)
    let mut emails: Vec<EmailHeader> = Vec::new();
    for chunk in ids.chunks(10) {
        let handles: Vec<_> = chunk
            .iter()
            .map(|id| {
                let id = id.clone();
                let cfg = config.clone();
                tokio::task::spawn_blocking(move || {
                    let params = serde_json::json!({
                        "userId": "me",
                        "id": id,
                        "format": "metadata",
                        "metadataHeaders": ["Subject", "From", "Date"]
                    })
                    .to_string();
                    run_gws_json(
                        &cfg,
                        &["gmail", "users", "messages", "get", "--params", &params],
                    )
                    .map(|msg| parse_email_header(msg, id))
                })
            })
            .collect();

        for h in handles {
            if let Ok(Ok(header)) = h.await {
                emails.push(header);
            }
        }
    }

    sort_emails_by_date(&mut emails);
    Ok(emails)
}

// ─── Tauri command: authenticate ─────────────────────────────────────────────
//
// 7-step flow:
//   1. Install gws CLI (npm, one-time)
//   2. Install gcloud SDK (one-time, ~400 MB)
//   3. Create staging config dir
//   4. `gws auth setup` — opens browser for gcloud auth + creates GCP project,
//      enables Gmail API, generates OAuth credentials, runs Gmail consent flow
//   5. Verify access + read authenticated email via `gmail users getProfile`
//   6. Move staging dir → per-user config location
//   7. Persist session + account list + fetch inbox

#[tauri::command]
async fn authenticate(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<EmailHeader>, String> {

    // ── Step 1: check / install gws CLI ──────────────────────────────────────
    emit_status(&app, "Checking Google Workspace CLI…");
    let gws_ok = tokio::task::spawn_blocking(gws_is_installed)
        .await
        .unwrap_or(false);
    if !gws_ok {
        emit_status(&app, "Installing Google Workspace CLI (one-time)…");
        tokio::task::spawn_blocking(install_gws)
            .await
            .map_err(|e| e.to_string())??;
        emit_status(&app, "Google Workspace CLI installed.");
    }

    // ── Step 2: check / install gcloud SDK ───────────────────────────────────
    emit_status(&app, "Checking Google Cloud SDK…");
    let gcloud_ok = tokio::task::spawn_blocking(gcloud_is_installed)
        .await
        .unwrap_or(false);
    if !gcloud_ok {
        emit_status(&app, "Installing Google Cloud SDK (one-time, ~400 MB)…");
        tokio::task::spawn_blocking(install_gcloud)
            .await
            .map_err(|e| e.to_string())??;
        emit_status(&app, "Google Cloud SDK installed.");
    }

    // ── Step 3: create staging config dir ────────────────────────────────────
    // Use a timestamp-based name since we don't know the email yet.
    // Renamed to the final per-user location after step 5 verifies the email.
    emit_status(&app, "Preparing workspace…");
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let staging_dir = mailfusion_config_dir()
        .join("users")
        .join(format!("_pending_{}", ts));
    let staging_clone = staging_dir.clone();
    tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&staging_clone).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())??;

    // ── Step 4: gws auth setup ────────────────────────────────────────────────
    // gws auth setup handles everything in one browser flow:
    //   - authenticates with gcloud (Google account chooser opens in browser)
    //   - creates a GCP project
    //   - enables the Gmail API
    //   - generates OAuth client credentials (client_secret.json)
    //   - runs the Gmail OAuth consent flow
    // No separate gcloud auth login is needed.
    emit_status(&app, "Opening browser — sign in with Google to set up your account…");
    let staging_for_setup = staging_dir.clone();
    let app_for_setup = app.clone();
    tokio::task::spawn_blocking(move || {
        run_gws_auth_setup(&staging_for_setup, &app_for_setup)
    })
    .await
    .map_err(|e| e.to_string())??;
    emit_status(&app, "Google Cloud app and credentials ready.");

    // ── Step 6: verify Gmail access and confirm the authenticated email ───────
    emit_status(&app, "Verifying Gmail access…");
    let staging_for_verify = staging_dir.clone();
    let params = serde_json::json!({ "userId": "me" }).to_string();
    let profile = tokio::task::spawn_blocking(move || {
        run_gws_json(
            &staging_for_verify,
            &["gmail", "users", "getProfile", "--params", &params],
        )
    })
    .await
    .map_err(|e| e.to_string())??;

    let verified_email = profile["emailAddress"]
        .as_str()
        .ok_or("Could not read email address from Google.")?
        .to_string();

    // ── Step 7: move staging dir → final per-user location ───────────────────
    emit_status(&app, "Saving account configuration…");
    let final_cfg = gws_config_dir(&verified_email);
    if let Some(parent) = final_cfg.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if final_cfg.exists() {
        let _ = std::fs::remove_dir_all(&final_cfg);
    }
    std::fs::rename(&staging_dir, &final_cfg)
        .map_err(|e| format!("Failed to move auth config: {}", e))?;

    // ── Step 8: write session.json + persist account list ────────────────────
    emit_status(&app, "Saving session…");
    let ve = verified_email.clone();
    tokio::task::spawn_blocking(move || write_session(&ve))
        .await
        .map_err(|e| e.to_string())??;

    add_account(&verified_email)?;
    *state.current_account.lock().unwrap() = Some(verified_email.clone());

    // ── Step 9: fetch inbox ───────────────────────────────────────────────────
    emit_status(&app, "Loading your inbox…");
    let inbox = fetch_gws_inbox(&verified_email, "INBOX", 25).await?;

    Ok(inbox)
}

// ─── Tauri command: restore_session ──────────────────────────────────────────

#[tauri::command]
async fn restore_session(
    _app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<String, String> {
    let accounts = load_accounts();
    for email in &accounts {
        let cfg = gws_config_dir(email);
        if !cfg.exists() {
            continue;
        }
        let params = serde_json::json!({ "userId": "me" }).to_string();
        let cfg_clone = cfg.clone();
        let result = tokio::task::spawn_blocking(move || {
            run_gws_json(&cfg_clone, &["gmail", "users", "getProfile", "--params", &params])
        })
        .await
        .map_err(|e| e.to_string())?;

        if let Ok(profile) = result {
            if let Some(addr) = profile["emailAddress"].as_str() {
                *state.current_account.lock().unwrap() = Some(addr.to_string());
                return Ok(addr.to_string());
            }
        }
    }

    Err("no_session".to_string())
}

// ─── Tauri command: sign_out ──────────────────────────────────────────────────

#[tauri::command]
async fn sign_out(
    email: String,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let cfg = gws_config_dir(&email);

    if cfg.exists() {
        let cfg_clone = cfg.clone();
        // Best-effort gws auth logout — don't fail if gws is unavailable
        let _ = tokio::task::spawn_blocking(move || {
            run_gws_json(&cfg_clone, &["auth", "logout"])
        })
        .await;

        // Remove the gws_config dir (deletes all stored tokens)
        let _ = std::fs::remove_dir_all(&cfg);
    }

    // Remove session.json
    let sf = session_file(&email);
    if sf.exists() {
        let _ = std::fs::remove_file(&sf);
    }

    remove_account(&email)?;

    let mut current = state.current_account.lock().unwrap();
    if current.as_deref() == Some(email.as_str()) {
        *current = None;
    }

    Ok(())
}

// ─── Tauri command: account helpers ──────────────────────────────────────────

#[tauri::command]
async fn get_current_account(
    state: tauri::State<'_, AppState>,
) -> Result<Option<String>, String> {
    Ok(state.current_account.lock().unwrap().clone())
}

#[tauri::command]
async fn get_logged_in_accounts() -> Result<Vec<String>, String> {
    Ok(load_accounts())
}

#[tauri::command]
async fn switch_account(
    email: String,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let cfg = gws_config_dir(&email);
    if !cfg.exists() {
        return Err(format!("No saved session for {}. Please sign in again.", email));
    }
    *state.current_account.lock().unwrap() = Some(email);
    Ok(())
}

// ─── Tauri command: fetch_inbox ───────────────────────────────────────────────

#[tauri::command]
async fn fetch_inbox(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<EmailHeader>, String> {
    let email = current_email(&state)?;
    fetch_gws_inbox(&email, "INBOX", 50).await
}

// ─── Tauri command: fetch_sent ────────────────────────────────────────────────

#[tauri::command]
async fn fetch_sent(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<EmailHeader>, String> {
    let email = current_email(&state)?;
    fetch_gws_inbox(&email, "SENT", 50).await
}

// Keep old names as aliases so ComposeModal and other components still compile
#[tauri::command]
async fn fetch_emails(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<EmailHeader>, String> {
    fetch_inbox(state).await
}

#[tauri::command]
async fn fetch_gmail_sent_emails(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<EmailHeader>, String> {
    fetch_sent(state).await
}

// ─── Tauri command: fetch_email_body ─────────────────────────────────────────

#[tauri::command]
async fn fetch_email_body(
    message_id: String,
    state: tauri::State<'_, AppState>,
) -> Result<EmailBody, String> {
    let email = current_email(&state)?;
    let cfg = gws_config_dir(&email);

    let params = serde_json::json!({
        "userId": "me",
        "id": message_id,
        "format": "full"
    })
    .to_string();

    let msg = tokio::task::spawn_blocking(move || {
        run_gws_json(
            &cfg,
            &["gmail", "users", "messages", "get", "--params", &params],
        )
    })
    .await
    .map_err(|e| e.to_string())??;

    let html = find_body(&msg["payload"], "text/html").map(wrap_html_light);
    let plain = find_body(&msg["payload"], "text/plain")
        .or_else(|| msg["snippet"].as_str().map(|s| s.to_string()));

    let mut attachments = vec![];
    find_attachments(&msg["payload"], &mut attachments);

    Ok(EmailBody { html, plain, attachments })
}

// ─── Tauri command: download_gmail_attachment ────────────────────────────────

#[tauri::command]
async fn download_gmail_attachment(
    message_id: String,
    attachment_id: String,
    state: tauri::State<'_, AppState>,
) -> Result<String, String> {
    let email = current_email(&state)?;
    let cfg = gws_config_dir(&email);
    let params = serde_json::json!({
        "userId": "me",
        "messageId": message_id,
        "id": attachment_id,
    })
    .to_string();

    let result = tokio::task::spawn_blocking(move || {
        run_gws_json(
            &cfg,
            &["gmail", "users", "messages", "attachments", "get", "--params", &params],
        )
    })
    .await
    .map_err(|e| e.to_string())??;

    // Gmail returns URL-safe base64 (- and _); convert to standard base64 for atob()
    let url_safe = result["data"].as_str().unwrap_or("").to_string();
    Ok(url_safe.replace('-', "+").replace('_', "/"))
}

// ─── Tauri command: download_outlook_attachment ───────────────────────────────

#[tauri::command]
async fn download_outlook_attachment(
    message_id: String,
    attachment_id: String,
    mailbox: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<String, String> {
    let token = get_graph_token(&state.http_client).await?;
    let mb = mailbox
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or("No mailbox specified")?
        .to_string();

    let resp: serde_json::Value = state
        .http_client
        .get(format!(
            "{}/users/{}/messages/{}/attachments/{}",
            GRAPH_API_BASE, mb, message_id, attachment_id
        ))
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;

    if let Some(err) = resp["error"]["message"].as_str() {
        return Err(format!("Graph API error: {}", err));
    }

    Ok(resp["contentBytes"].as_str().unwrap_or("").to_string())
}

// ─── Tauri command: mark_as_read ─────────────────────────────────────────────

#[tauri::command]
async fn mark_as_read(
    message_id: String,
    is_read: bool,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let email = current_email(&state)?;
    let cfg = gws_config_dir(&email);

    let path_params = serde_json::json!({ "userId": "me", "id": message_id }).to_string();
    let body = if is_read {
        serde_json::json!({ "removeLabelIds": ["UNREAD"] })
    } else {
        serde_json::json!({ "addLabelIds": ["UNREAD"] })
    }
    .to_string();

    tokio::task::spawn_blocking(move || {
        run_gws_json(
            &cfg,
            &[
                "gmail", "users", "messages", "modify",
                "--params", &path_params,
                "--json", &body,
            ],
        )
    })
    .await
    .map_err(|e| e.to_string())??;

    Ok(())
}

// Keep old name as alias
#[tauri::command]
async fn mark_gmail_email_read(
    message_id: String,
    is_read: bool,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    mark_as_read(message_id, is_read, state).await
}

// ─── Tauri command: send_email ────────────────────────────────────────────────

#[tauri::command]
async fn send_gmail_email(
    to: String,
    subject: String,
    body: String,
    cc: Option<String>,
    attachments: Option<Vec<ComposeAttachment>>,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let email = current_email(&state)?;
    let cfg = gws_config_dir(&email);

    let atts = attachments.unwrap_or_default();
    let mut raw = format!("To: {to}\r\nSubject: {subject}\r\n");
    if let Some(ref c) = cc {
        if !c.trim().is_empty() {
            raw.push_str(&format!("Cc: {}\r\n", c.trim()));
        }
    }
    raw.push_str("MIME-Version: 1.0\r\n");

    if atts.is_empty() {
        raw.push_str("Content-Type: text/html; charset=UTF-8\r\n");
        raw.push_str(&format!("\r\n{}", body));
    } else {
        let boundary = "==_MailFusion_Boundary==";
        raw.push_str(&format!("Content-Type: multipart/mixed; boundary=\"{}\"\r\n\r\n", boundary));
        // HTML body part
        let body_b64 = general_purpose::STANDARD.encode(body.as_bytes());
        raw.push_str(&format!("--{}\r\n", boundary));
        raw.push_str("Content-Type: text/html; charset=UTF-8\r\n");
        raw.push_str("Content-Transfer-Encoding: base64\r\n\r\n");
        for chunk in body_b64.as_bytes().chunks(76) {
            raw.push_str(std::str::from_utf8(chunk).unwrap_or(""));
            raw.push_str("\r\n");
        }
        raw.push_str("\r\n");
        // Attachment parts
        for att in &atts {
            raw.push_str(&format!("--{}\r\n", boundary));
            raw.push_str(&format!("Content-Type: {}\r\n", att.content_type));
            raw.push_str("Content-Transfer-Encoding: base64\r\n");
            raw.push_str(&format!("Content-Disposition: attachment; filename=\"{}\"\r\n\r\n", att.name));
            for chunk in att.data.as_bytes().chunks(76) {
                raw.push_str(std::str::from_utf8(chunk).unwrap_or(""));
                raw.push_str("\r\n");
            }
            raw.push_str("\r\n");
        }
        raw.push_str(&format!("--{}--\r\n", boundary));
    }

    let encoded = general_purpose::URL_SAFE_NO_PAD.encode(raw.as_bytes());

    let path_params = serde_json::json!({ "userId": "me" }).to_string();
    let body_json = serde_json::json!({ "raw": encoded }).to_string();

    tokio::task::spawn_blocking(move || {
        run_gws_json(
            &cfg,
            &[
                "gmail", "users", "messages", "send",
                "--params", &path_params,
                "--json", &body_json,
            ],
        )
    })
    .await
    .map_err(|e| e.to_string())??;

    Ok(())
}

// ─── Tauri command: trash_email ───────────────────────────────────────────────

#[tauri::command]
async fn trash_email(
    message_id: String,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let email = current_email(&state)?;
    let cfg = gws_config_dir(&email);
    let params = serde_json::json!({ "userId": "me", "id": message_id }).to_string();

    tokio::task::spawn_blocking(move || {
        run_gws_json(
            &cfg,
            &["gmail", "users", "messages", "trash", "--params", &params],
        )
    })
    .await
    .map_err(|e| e.to_string())??;

    Ok(())
}

// ─── Gmail helpers ────────────────────────────────────────────────────────────

fn current_email(state: &tauri::State<'_, AppState>) -> Result<String, String> {
    state
        .current_account
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "No Gmail account active. Please sign in first.".to_string())
}

fn parse_email_header(msg: serde_json::Value, id: String) -> EmailHeader {
    let empty = vec![];
    let hdrs = msg["payload"]["headers"].as_array().unwrap_or(&empty);
    let get = |name: &str| -> String {
        hdrs.iter()
            .find(|h| {
                h["name"]
                    .as_str()
                    .map(|n| n.eq_ignore_ascii_case(name))
                    .unwrap_or(false)
            })
            .and_then(|h| h["value"].as_str())
            .unwrap_or("")
            .to_string()
    };
    let label_ids: Vec<&str> = msg["labelIds"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();

    EmailHeader {
        id,
        subject: get("Subject"),
        from: get("From"),
        date: get("Date"),
        snippet: msg["snippet"].as_str().unwrap_or("").to_string(),
        is_read: !label_ids.contains(&"UNREAD"),
    }
}

fn find_attachments(part: &serde_json::Value, out: &mut Vec<AttachmentInfo>) {
    let filename = part["filename"].as_str().unwrap_or("");
    let att_id = part["body"]["attachmentId"].as_str().unwrap_or("");
    if !filename.is_empty() && !att_id.is_empty() {
        out.push(AttachmentInfo {
            id: att_id.to_string(),
            name: filename.to_string(),
            size: part["body"]["size"].as_i64().unwrap_or(0),
            content_type: part["mimeType"].as_str().unwrap_or("application/octet-stream").to_string(),
        });
    }
    if let Some(parts) = part["parts"].as_array() {
        for p in parts {
            find_attachments(p, out);
        }
    }
}

fn find_body(part: &serde_json::Value, mime: &str) -> Option<String> {
    if part["mimeType"].as_str() == Some(mime) {
        if let Some(data) = part["body"]["data"].as_str() {
            let decoded = general_purpose::URL_SAFE_NO_PAD.decode(data).ok()?;
            return String::from_utf8(decoded).ok();
        }
    }
    part["parts"]
        .as_array()?
        .iter()
        .find_map(|p| find_body(p, mime))
}

fn sort_emails_by_date(emails: &mut Vec<EmailHeader>) {
    emails.sort_by(|a, b| {
        let ts = |s: &str| {
            chrono::DateTime::parse_from_rfc2822(s)
                .or_else(|_| chrono::DateTime::parse_from_rfc3339(s))
                .map(|d| d.timestamp())
                .unwrap_or(0)
        };
        ts(&b.date).cmp(&ts(&a.date))
    });
}

fn wrap_html_light(html: String) -> String {
    let style =
        "<style>html,body{background:#ffffff !important;color:#202124 !important;overflow-x:hidden !important;}img,table{max-width:100%;}*{box-sizing:border-box;}</style>";
    if let Some(pos) = html.to_lowercase().find("</head>") {
        let mut out = html.clone();
        out.insert_str(pos, style);
        out
    } else if let Some(pos) = html.to_lowercase().find("<body") {
        let mut out = html.clone();
        out.insert_str(pos, &format!("<head>{}</head>", style));
        out
    } else {
        format!("<html><head>{}</head><body>{}</body></html>", style, html)
    }
}

// ─── Microsoft Graph token (Outlook only) ────────────────────────────────────

async fn get_graph_token(client: &reqwest::Client) -> Result<String, String> {
    let url = format!(
        "https://login.microsoftonline.com/{}/oauth2/v2.0/token",
        AZURE_TENANT_ID
    );
    let resp: serde_json::Value = client
        .post(&url)
        .form(&[
            ("client_id", AZURE_CLIENT_ID),
            ("client_secret", AZURE_CLIENT_SECRET),
            ("grant_type", "client_credentials"),
            ("scope", "https://graph.microsoft.com/.default"),
        ])
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;

    if let Some(err) = resp["error"].as_str() {
        return Err(format!(
            "Graph auth failed: {} — {}",
            err,
            resp["error_description"].as_str().unwrap_or("")
        ));
    }
    resp["access_token"]
        .as_str()
        .ok_or("Missing access_token from Microsoft".to_string())
        .map(|s| s.to_string())
}

// ─── Outlook commands (REST API — unchanged) ──────────────────────────────────

#[tauri::command]
async fn send_outlook_email(
    to: String,
    subject: String,
    body: String,
    cc: Option<String>,
    mailbox: Option<String>,
    attachments: Option<Vec<ComposeAttachment>>,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let token = get_graph_token(&state.http_client).await?;
    let mb_owned = mailbox.as_deref().filter(|s| !s.trim().is_empty())
        .ok_or("No mailbox specified. Please enter your Outlook email address.")?
        .to_string();
    let mb = mb_owned.as_str();

    let mut message = serde_json::json!({
        "subject": subject,
        "body": { "contentType": "HTML", "content": body },
        "toRecipients": [{ "emailAddress": { "address": to } }]
    });
    if let Some(c) = cc {
        if !c.trim().is_empty() {
            message["ccRecipients"] =
                serde_json::json!([{ "emailAddress": { "address": c.trim() } }]);
        }
    }
    if let Some(atts) = attachments {
        if !atts.is_empty() {
            let att_json: Vec<serde_json::Value> = atts.iter().map(|a| serde_json::json!({
                "@odata.type": "#microsoft.graph.fileAttachment",
                "name": a.name,
                "contentType": a.content_type,
                "contentBytes": a.data,
            })).collect();
            message["attachments"] = serde_json::json!(att_json);
        }
    }
    let resp = state
        .http_client
        .post(format!("{}/users/{}/sendMail", GRAPH_API_BASE, mb))
        .bearer_auth(&token)
        .json(&serde_json::json!({ "message": message }))
        .send()
        .await
        .map_err(|e| e.to_string())?;

    if !resp.status().is_success() {
        let err: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
        return Err(format!(
            "Send failed: {}",
            err["error"]["message"].as_str().unwrap_or("Unknown")
        ));
    }
    Ok(())
}

#[tauri::command]
async fn fetch_outlook_emails(
    mailbox: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<OutlookEmail>, String> {
    let token = get_graph_token(&state.http_client).await?;
    let mb_owned = mailbox.as_deref().filter(|s| !s.trim().is_empty())
        .ok_or("No mailbox specified. Please enter your Outlook email address.")?
        .to_string();
    let mb = mb_owned.as_str();
    let mut url = format!(
        "{}/users/{}/mailFolders/inbox/messages?$top=999\
         &$select=id,subject,from,toRecipients,receivedDateTime,bodyPreview,isRead,conversationId",
        GRAPH_API_BASE, mb
    );
    let mut all: Vec<OutlookEmail> = Vec::new();
    loop {
        let resp: serde_json::Value = state
            .http_client.get(&url).bearer_auth(&token).send().await
            .map_err(|e| e.to_string())?.json().await.map_err(|e| e.to_string())?;
        if let Some(err) = resp["error"]["message"].as_str() {
            if all.is_empty() {
                return Err(format!("Graph API error: {}", err));
            }
            break; // partial data already collected — return what we have
        }
        if let Some(messages) = resp["value"].as_array() {
            for m in messages {
                let fn_ = m["from"]["emailAddress"]["name"].as_str().unwrap_or("");
                let fe = m["from"]["emailAddress"]["address"].as_str().unwrap_or("");
                let from = if fn_.is_empty() { fe.to_string() } else { format!("{} <{}>", fn_, fe) };
                let to = m["toRecipients"].as_array()
                    .map(|arr| arr.iter()
                        .filter_map(|r| r["emailAddress"]["address"].as_str())
                        .collect::<Vec<_>>().join(", "))
                    .unwrap_or_default();
                all.push(OutlookEmail {
                    id: m["id"].as_str().unwrap_or("").to_string(),
                    subject: m["subject"].as_str().unwrap_or("(no subject)").to_string(),
                    from,
                    to,
                    date: m["receivedDateTime"].as_str().unwrap_or("").to_string(),
                    snippet: m["bodyPreview"].as_str().unwrap_or("").to_string(),
                    is_read: m["isRead"].as_bool().unwrap_or(true),
                    conversation_id: m["conversationId"].as_str().unwrap_or("").to_string(),
                });
            }
        }
        match resp["@odata.nextLink"].as_str() {
            Some(next) => url = next.to_string(),
            None => break,
        }
    }
    Ok(all)
}

#[tauri::command]
async fn fetch_outlook_sent_emails(
    mailbox: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<OutlookEmail>, String> {
    let token = get_graph_token(&state.http_client).await?;
    let mb_owned = mailbox.as_deref().filter(|s| !s.trim().is_empty())
        .ok_or("No mailbox specified. Please enter your Outlook email address.")?
        .to_string();
    let mb = mb_owned.as_str();
    let url = format!(
        "{}/users/{}/mailFolders/sentItems/messages?$top=50\
         &$select=id,subject,from,toRecipients,sentDateTime,bodyPreview,isRead,conversationId",
        GRAPH_API_BASE, mb
    );
    let resp: serde_json::Value = state.http_client.get(&url).bearer_auth(&token)
        .send().await.map_err(|e| e.to_string())?
        .json().await.map_err(|e| e.to_string())?;
    if let Some(err) = resp["error"]["message"].as_str() {
        return Err(format!("Graph API error: {}", err));
    }
    let mut emails = Vec::new();
    if let Some(messages) = resp["value"].as_array() {
        for m in messages {
            let fn_ = m["from"]["emailAddress"]["name"].as_str().unwrap_or("");
            let fe = m["from"]["emailAddress"]["address"].as_str().unwrap_or("");
            let from = if fn_.is_empty() { fe.to_string() } else { format!("{} <{}>", fn_, fe) };
            let to = m["toRecipients"].as_array()
                .map(|arr| arr.iter()
                    .filter_map(|r| r["emailAddress"]["address"].as_str())
                    .collect::<Vec<_>>().join(", "))
                .unwrap_or_default();
            emails.push(OutlookEmail {
                id: m["id"].as_str().unwrap_or("").to_string(),
                subject: m["subject"].as_str().unwrap_or("(no subject)").to_string(),
                from,
                to,
                date: m["sentDateTime"].as_str().unwrap_or("").to_string(),
                snippet: m["bodyPreview"].as_str().unwrap_or("").to_string(),
                is_read: true,
                conversation_id: m["conversationId"].as_str().unwrap_or("").to_string(),
            });
        }
    }
    Ok(emails)
}

#[tauri::command]
async fn fetch_outlook_email_body(
    message_id: String,
    mailbox: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<EmailBody, String> {
    let token = get_graph_token(&state.http_client).await?;
    let mb_owned = mailbox.as_deref().filter(|s| !s.trim().is_empty())
        .ok_or("No mailbox specified. Please enter your Outlook email address.")?
        .to_string();
    let mb = mb_owned.as_str();
    let resp: serde_json::Value = state.http_client
        .get(format!("{}/users/{}/messages/{}", GRAPH_API_BASE, mb, message_id))
        .bearer_auth(&token)
        .query(&[("$expand", "attachments")])
        .send().await.map_err(|e| e.to_string())?
        .json().await.map_err(|e| e.to_string())?;

    if let Some(err) = resp["error"]["message"].as_str() {
        return Err(format!("Graph API error: {}", err));
    }

    let mut file_attachments: Vec<AttachmentInfo> = Vec::new();
    let mut inline_map: std::collections::HashMap<String, String> = Default::default();

    if let Some(atts) = resp["attachments"].as_array() {
        for att in atts {
            let is_inline = att["isInline"].as_bool().unwrap_or(false);
            let ct = att["contentType"].as_str().unwrap_or("application/octet-stream").to_string();
            let cb = att["contentBytes"].as_str().unwrap_or("").to_string();
            let cid = att["contentId"].as_str().unwrap_or("").to_string();
            if is_inline && !cid.is_empty() && !cb.is_empty() {
                let data_url = format!("data:{};base64,{}", ct, cb);
                let clean = cid.trim_matches(|c| c == '<' || c == '>').to_string();
                inline_map.insert(cid, data_url.clone());
                inline_map.insert(clean, data_url);
            } else if !is_inline {
                let name = att["name"].as_str().unwrap_or("attachment").to_string();
                if !name.is_empty() {
                    file_attachments.push(AttachmentInfo {
                        id: att["id"].as_str().unwrap_or("").to_string(),
                        name,
                        size: att["size"].as_i64().unwrap_or(0),
                        content_type: ct,
                    });
                }
            }
        }
    }

    let ct = resp["body"]["contentType"].as_str().unwrap_or("text");
    let mut content = resp["body"]["content"].as_str().unwrap_or("").to_string();
    for (cid, data_url) in &inline_map {
        content = content.replace(&format!("cid:{}", cid), data_url);
    }
    let is_html = ct == "html"
        || content.trim_start().starts_with("<!DOCTYPE")
        || content.trim_start().starts_with("<html")
        || (content.contains("</") && content.contains('<'));

    if is_html {
        Ok(EmailBody { html: Some(wrap_html_light(content)), plain: None, attachments: file_attachments })
    } else {
        Ok(EmailBody { html: None, plain: Some(content), attachments: file_attachments })
    }
}

#[tauri::command]
async fn mark_outlook_email_read(
    message_id: String,
    is_read: bool,
    mailbox: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let token = get_graph_token(&state.http_client).await?;
    let mb_owned = mailbox.as_deref().filter(|s| !s.trim().is_empty())
        .ok_or("No mailbox specified. Please enter your Outlook email address.")?
        .to_string();
    let mb = mb_owned.as_str();
    let resp = state.http_client
        .patch(format!("{}/users/{}/messages/{}", GRAPH_API_BASE, mb, message_id))
        .bearer_auth(&token)
        .json(&serde_json::json!({ "isRead": is_read }))
        .send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        let err: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
        return Err(format!("Mark read failed: {}",
            err["error"]["message"].as_str().unwrap_or("Unknown")));
    }
    Ok(())
}

#[tauri::command]
async fn fetch_outlook_thread(
    conversation_id: String,
    mailbox: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<OutlookEmail>, String> {
    let token = get_graph_token(&state.http_client).await?;
    let mb_owned = mailbox.as_deref().filter(|s| !s.trim().is_empty())
        .ok_or("No mailbox specified. Please enter your Outlook email address.")?
        .to_string();
    let mb = mb_owned.as_str();
    // Note: $filter and $orderby cannot be combined on many Exchange Online mailboxes
    // ("restriction or sort order is too complex"). Sort in Rust instead.
    let filter = format!("conversationId eq '{}'", conversation_id);
    let resp: serde_json::Value = state.http_client
        .get(format!("{}/users/{}/messages", GRAPH_API_BASE, mb))
        .bearer_auth(&token)
        .query(&[
            ("$filter", filter.as_str()),
            ("$select", "id,subject,from,toRecipients,receivedDateTime,bodyPreview,isRead,conversationId"),
            ("$top", "50"),
        ])
        .send().await.map_err(|e| e.to_string())?
        .json().await.map_err(|e| e.to_string())?;
    if let Some(err) = resp["error"]["message"].as_str() {
        return Err(format!("Graph API error: {}", err));
    }
    let mut emails = Vec::new();
    if let Some(messages) = resp["value"].as_array() {
        for m in messages {
            let fn_ = m["from"]["emailAddress"]["name"].as_str().unwrap_or("");
            let fe = m["from"]["emailAddress"]["address"].as_str().unwrap_or("");
            let from = if fn_.is_empty() { fe.to_string() } else { format!("{} <{}>", fn_, fe) };
            let to = m["toRecipients"].as_array()
                .map(|arr| arr.iter()
                    .filter_map(|r| r["emailAddress"]["address"].as_str())
                    .collect::<Vec<_>>().join(", "))
                .unwrap_or_default();
            emails.push(OutlookEmail {
                id: m["id"].as_str().unwrap_or("").to_string(),
                subject: m["subject"].as_str().unwrap_or("(no subject)").to_string(),
                from,
                to,
                date: m["receivedDateTime"].as_str().unwrap_or("").to_string(),
                snippet: m["bodyPreview"].as_str().unwrap_or("").to_string(),
                is_read: m["isRead"].as_bool().unwrap_or(true),
                conversation_id: m["conversationId"].as_str().unwrap_or("").to_string(),
            });
        }
    }
    // Sort oldest → newest (frontend shows newest auto-expanded at bottom)
    emails.sort_by(|a, b| a.date.cmp(&b.date));
    Ok(emails)
}

// ─── Notes ────────────────────────────────────────────────────────────────────

#[tauri::command]
async fn read_note(path: String) -> Result<String, String> {
    tokio::fs::read_to_string(&path).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn write_note(path: String, content: String) -> Result<(), String> {
    tokio::fs::write(&path, content).await.map_err(|e| e.to_string())
}

// ─── Entry point ──────────────────────────────────────────────────────────────

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(AppState {
            current_account: Mutex::new(None),
            http_client: reqwest::Client::new(),
        })
        .invoke_handler(tauri::generate_handler![
            // Gmail — 100% gws CLI
            restore_session,
            authenticate,
            get_current_account,
            get_logged_in_accounts,
            switch_account,
            sign_out,
            fetch_inbox,
            fetch_sent,
            fetch_emails,           // alias
            fetch_gmail_sent_emails, // alias
            fetch_email_body,
            download_gmail_attachment,
            mark_as_read,
            mark_gmail_email_read,  // alias
            send_gmail_email,
            trash_email,
            // Outlook — Microsoft Graph REST API
            fetch_outlook_emails,
            fetch_outlook_email_body,
            send_outlook_email,
            fetch_outlook_sent_emails,
            fetch_outlook_thread,
            mark_outlook_email_read,
            download_outlook_attachment,
            // Misc
            read_note,
            write_note,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
