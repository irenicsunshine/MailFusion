// MailFusion — Gmail backend
//
// ALL Gmail interaction is through spawned `gws` child processes.
// Zero direct HTTP calls to any Google endpoint.
// Zero googleapis / google-auth-library imports.
// gws CLI docs: https://github.com/google/gws

use std::sync::Mutex;
use base64::{engine::general_purpose, Engine as _};
use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager};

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
const DEFAULT_MAILBOX: &str = "agentzeusacs@ie.gt.com";
const GRAPH_API_BASE: &str = "https://graph.microsoft.com/v1.0";

// ─── Gmail credentials — loaded at runtime from client_secret.json ────────────
// Never hardcoded. The developer places their credentials file at
// src-tauri/resources/client_secret.json before building.

#[derive(Clone, Deserialize)]
struct GmailCredentials {
    client_id: String,
    client_secret: String,
}

#[derive(Deserialize)]
struct ClientSecretFile {
    installed: ClientSecretInstalled,
}

#[derive(Deserialize)]
struct ClientSecretInstalled {
    client_id: String,
    client_secret: String,
}

fn load_client_secret(path: &std::path::Path) -> Result<GmailCredentials, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|_| "client_secret.json not found in app resources. See scripts/setup.md for setup instructions.".to_string())?;
    let parsed: ClientSecretFile =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid client_secret.json: {}", e))?;
    if parsed.installed.client_id.is_empty() || parsed.installed.client_secret.is_empty() {
        return Err(
            "client_secret.json contains empty credentials. \
             Replace src-tauri/resources/client_secret.json with your real \
             Google OAuth Desktop App credentials. See scripts/setup.md."
                .to_string(),
        );
    }
    Ok(GmailCredentials {
        client_id: parsed.installed.client_id,
        client_secret: parsed.installed.client_secret,
    })
}

/// Finds client_secret.json in the app resource dir.
/// Tries both `resources/client_secret.json` and `client_secret.json`
/// because different platforms place bundled files differently.
fn find_client_secret(resource_dir: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let candidates = [
        resource_dir.join("resources").join("client_secret.json"),
        resource_dir.join("client_secret.json"),
    ];
    for p in &candidates {
        if p.exists() {
            return Ok(p.clone());
        }
    }
    Err(
        "client_secret.json not found in app resources. \
         Place your Google OAuth credentials at src-tauri/resources/client_secret.json. \
         See scripts/setup.md for full instructions."
            .to_string(),
    )
}

// ─── App state ────────────────────────────────────────────────────────────────

pub struct AppState {
    current_account: Mutex<Option<String>>,
    /// Cached Gmail OAuth credentials loaded from client_secret.json.
    gmail_creds: Mutex<Option<GmailCredentials>>,
    http_client: reqwest::Client,
}

fn get_creds(state: &tauri::State<'_, AppState>) -> Result<GmailCredentials, String> {
    state
        .gmail_creds
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "Gmail not signed in. Please sign in first.".to_string())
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
pub struct OutlookEmail {
    pub id: String,
    pub subject: String,
    pub from: String,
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
//          │   ├── client_secret.json  ← copied from app resources
//          │   ├── config.yaml         ← tells gws which account
//          │   └── credentials/        ← gws stores tokens here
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

/// Temporary dir used during auth before we know which Google account signed in.
/// After auth, getProfile discovers the email and the dir is renamed to the
/// proper per-user location.
fn staging_dir() -> std::path::PathBuf {
    mailfusion_config_dir().join("staging")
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
    creds: &GmailCredentials,
    args: &[&str],
) -> Result<serde_json::Value, String> {
    let mut cmd = std::process::Command::new(GWS_BIN);
    cmd.args(args)
        .env("GOOGLE_WORKSPACE_CLI_CONFIG_DIR", config_dir)
        .env("GOOGLE_WORKSPACE_CLI_KEYRING_BACKEND", "file")
        .env("GOOGLE_WORKSPACE_CLI_CLIENT_ID", &creds.client_id)
        .env("GOOGLE_WORKSPACE_CLI_CLIENT_SECRET", &creds.client_secret)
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
        // cmd.exe interprets `&` in URLs as a command separator, so we use
        // PowerShell's Start-Process which handles query strings correctly.
        let ps_cmd = format!("Start-Process '{}'", url.replace('\'', "''"));
        let _ = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &ps_cmd])
            .creation_flags(0x08000000)
            .spawn();
    }
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

/// Spawns `gws auth login` with both stdout and stderr piped.
///
/// Two background threads read every output line from gws.
/// The moment a line containing `https://` appears in either stream,
/// `open_in_browser()` is called once (AtomicBool guard) and an
/// `auth-status` event is emitted to the frontend.
///
/// On Linux/macOS `BROWSER=echo` is set so gws calls `echo <url>` which
/// guarantees the URL lands on stdout.  On Windows `echo` is a cmd.exe
/// built-in (not an executable), so we skip that env var and instead let
/// gws open the browser via ShellExecute while we watch stderr for the URL.
fn run_gws_auth_login(
    config_dir: &std::path::Path,
    creds: &GmailCredentials,
    app: &tauri::AppHandle,
) -> Result<(), String> {
    use std::io::BufRead;
    use std::process::Stdio;
    use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

    let mut cmd = std::process::Command::new(GWS_BIN);
    cmd.args(["auth", "login", "-s", "gmail"])
        .env("GOOGLE_WORKSPACE_CLI_CONFIG_DIR", config_dir)
        .env("GOOGLE_WORKSPACE_CLI_KEYRING_BACKEND", "file")
        .env("GOOGLE_WORKSPACE_CLI_CLIENT_ID", &creds.client_id)
        .env("GOOGLE_WORKSPACE_CLI_CLIENT_SECRET", &creds.client_secret)
        // Close stdin so any interactive scope-picker or prompt immediately
        // receives EOF and gws can proceed without blocking on terminal input.
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    // On Linux/macOS: BROWSER=echo makes gws print the URL to stdout instead
    // of opening the browser itself — we then open it with open_in_browser().
    // On Windows: echo is a shell built-in and cannot be used as BROWSER;
    // gws opens the browser via ShellExecute on its own. We still watch both
    // stdout and stderr so we can emit the status event when the URL appears.
    #[cfg(not(windows))]
    cmd.env("BROWSER", "echo");

    no_window(&mut cmd);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start gws auth login: {}", e))?;

    let stdout = child.stdout.take().ok_or("Failed to capture gws stdout")?;
    let stderr_stream = child.stderr.take().ok_or("Failed to capture gws stderr")?;

    // Only open the browser once, even if the URL appears in both streams.
    let browser_opened = Arc::new(AtomicBool::new(false));

    // Thread 1 — stdout
    let app1 = app.clone();
    let opened1 = Arc::clone(&browser_opened);
    std::thread::spawn(move || {
        let reader = std::io::BufReader::new(stdout);
        for line in reader.lines() {
            let trimmed = line.unwrap_or_default();
            let trimmed = trimmed.trim().to_string();
            if trimmed.starts_with("https://")
                && !opened1.swap(true, Ordering::SeqCst)
            {
                open_in_browser(&trimmed);
                let _ = app1.emit(
                    "auth-status",
                    "Browser opened — please complete Google sign-in in your browser…",
                );
            }
        }
    });

    // Thread 2 — stderr (gws writes the URL here on Windows / some versions)
    let app2 = app.clone();
    let opened2 = Arc::clone(&browser_opened);
    std::thread::spawn(move || {
        let reader = std::io::BufReader::new(stderr_stream);
        for line in reader.lines() {
            let trimmed = line.unwrap_or_default();
            let trimmed = trimmed.trim().to_string();
            if trimmed.starts_with("https://")
                && !opened2.swap(true, Ordering::SeqCst)
            {
                open_in_browser(&trimmed);
                let _ = app2.emit(
                    "auth-status",
                    "Browser opened — please complete Google sign-in in your browser…",
                );
            }
        }
    });

    // Block until OAuth is complete and gws exits.
    // Meanwhile emit a heartbeat every 5 s so the frontend shows the app is alive.
    let app_hb = app.clone();
    let opened_hb = Arc::clone(&browser_opened);
    let child_id = child.id();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(5));
            if opened_hb.load(Ordering::SeqCst) {
                let _ = app_hb.emit(
                    "auth-status",
                    "Waiting for you to complete sign-in in the browser…",
                );
            }
            // Stop the heartbeat thread once the child exits.
            // (We detect this by trying to send signal 0 — harmless on all platforms.)
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                let alive = std::process::Command::new("tasklist")
                    .args(["/FI", &format!("PID eq {}", child_id)])
                    .creation_flags(0x08000000)
                    .output()
                    .map(|o| String::from_utf8_lossy(&o.stdout).contains(&child_id.to_string()))
                    .unwrap_or(false);
                if !alive { break; }
            }
            #[cfg(not(windows))]
            break; // On Unix the thread just exits after one tick
        }
    });

    let status = child.wait().map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err("Authentication failed or was cancelled. Please try again.".to_string())
    }
}

// ─── Inbox fetch helper (reused by authenticate + fetch_inbox) ────────────────

async fn fetch_gws_inbox(
    email: &str,
    creds: GmailCredentials,
    label: &'static str,
    max: u32,
) -> Result<Vec<EmailHeader>, String> {
    let config = gws_config_dir(email);

    // List message IDs
    let cfg = config.clone();
    let c = creds.clone();
    let list_params = serde_json::json!({
        "userId": "me",
        "maxResults": max,
        "labelIds": [label]
    })
    .to_string();

    let list = tokio::task::spawn_blocking(move || {
        run_gws_json(
            &cfg,
            &c,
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
                let c = creds.clone();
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
                        &c,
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
// Standard OAuth flow — no email address required upfront.
// The user picks their Google account inside the browser; we discover the
// email afterwards via getProfile.
//
// Step 1  Check / silently install gws CLI
// Step 2  Load bundled client_secret.json
// Step 3  Prepare a clean staging config dir (email unknown yet)
// Step 4  Run `gws auth login --scopes gmail` — browser opens automatically
// Step 5  Call getProfile to discover which account authenticated
// Step 6  Rename staging dir → per-user config dir (keys stay intact)
// Step 7  Write session.json + register account
// Step 8  Fetch inbox and return to frontend

#[tauri::command]
async fn authenticate(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<EmailHeader>, String> {

    // ── Step 1: check / install gws CLI ──────────────────────────────────────
    emit_status(&app, "Checking Google Workspace CLI…");
    let installed = tokio::task::spawn_blocking(gws_is_installed)
        .await
        .unwrap_or(false);

    if !installed {
        emit_status(&app, "Installing Google Workspace CLI (one-time, ~30 s)…");
        tokio::task::spawn_blocking(install_gws)
            .await
            .map_err(|e| e.to_string())??;
        emit_status(&app, "CLI installed successfully…");
    }

    // ── Step 2: load app OAuth credentials from bundled client_secret.json ───
    let resource_dir = app.path().resource_dir().map_err(|e| e.to_string())?;
    let secret_src = find_client_secret(&resource_dir)?;
    let creds = load_client_secret(&secret_src)?;

    // ── Step 3: prepare a clean staging config dir ────────────────────────────
    // We use a staging dir because we don't know the email yet.
    // gws stores auth tokens + .encryption_key here during the OAuth flow.
    emit_status(&app, "Preparing sign-in…");
    let staging = staging_dir();
    if staging.exists() {
        std::fs::remove_dir_all(&staging).ok();
    }
    std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;

    // Copy client_secret.json into staging so gws finds app credentials there.
    std::fs::copy(&secret_src, staging.join("client_secret.json"))
        .map_err(|e| format!("Failed to stage credentials: {}", e))?;

    // ── Step 4: run gws auth login — Google account picker opens in browser ──
    emit_status(&app, "Opening Google sign-in in your browser…");
    let staging_for_login = staging.clone();
    let creds_for_login = creds.clone();
    let app_for_login = app.clone();
    tokio::task::spawn_blocking(move || {
        run_gws_auth_login(&staging_for_login, &creds_for_login, &app_for_login)
    })
    .await
    .map_err(|e| e.to_string())??;

    // ── Step 5: discover which account just authenticated ─────────────────────
    emit_status(&app, "Verifying your Google account…");
    let staging_for_profile = staging.clone();
    let creds_for_profile = creds.clone();
    let params = serde_json::json!({ "userId": "me" }).to_string();
    let profile = tokio::task::spawn_blocking(move || {
        run_gws_json(
            &staging_for_profile,
            &creds_for_profile,
            &["gmail", "users", "getProfile", "--params", &params],
        )
    })
    .await
    .map_err(|e| e.to_string())??;

    let email = profile["emailAddress"]
        .as_str()
        .ok_or("Could not read your email address from Google")?
        .trim()
        .to_lowercase();

    // ── Step 6: rename staging dir → per-user config dir ─────────────────────
    // Renaming keeps .encryption_key next to credentials.json so gws can
    // still decrypt the stored tokens after the move.
    emit_status(&app, "Setting up your account…");
    let user_cfg = gws_config_dir(&email);
    if let Some(parent) = user_cfg.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    if user_cfg.exists() {
        std::fs::remove_dir_all(&user_cfg).ok();
    }
    std::fs::rename(&staging, &user_cfg)
        .map_err(|e| format!("Failed to save account config: {}", e))?;

    // ── Step 7: write session.json + register account ─────────────────────────
    emit_status(&app, "Saving session…");
    let email_for_session = email.clone();
    tokio::task::spawn_blocking(move || write_session(&email_for_session))
        .await
        .map_err(|e| e.to_string())??;

    add_account(&email)?;
    *state.gmail_creds.lock().unwrap() = Some(creds.clone());
    *state.current_account.lock().unwrap() = Some(email.clone());

    // ── Step 8: fetch inbox so the UI renders immediately ─────────────────────
    emit_status(&app, "Loading your inbox…");
    fetch_gws_inbox(&email, creds, "INBOX", 25).await
}

// ─── Tauri command: restore_session ──────────────────────────────────────────

#[tauri::command]
async fn restore_session(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<String, String> {
    // If gws is not installed there are no saved sessions to restore.
    // Skip immediately to avoid hanging on a missing binary.
    let installed = tokio::task::spawn_blocking(gws_is_installed)
        .await
        .unwrap_or(false);
    if !installed {
        return Err("no_session".to_string());
    }

    // Load credentials from bundled resources so we can verify each session
    let resource_dir = app.path().resource_dir().map_err(|e| e.to_string())?;
    let secret_path = find_client_secret(&resource_dir)?;
    let creds = load_client_secret(&secret_path)?;

    let accounts = load_accounts();
    for email in &accounts {
        let cfg = gws_config_dir(email);
        if !cfg.exists() {
            continue;
        }
        let c = creds.clone();
        let params = serde_json::json!({ "userId": "me" }).to_string();

        let result = tokio::task::spawn_blocking(move || {
            run_gws_json(&cfg, &c, &["gmail", "users", "getProfile", "--params", &params])
        })
        .await
        .map_err(|e| e.to_string())?;

        if let Ok(profile) = result {
            if let Some(addr) = profile["emailAddress"].as_str() {
                *state.gmail_creds.lock().unwrap() = Some(creds.clone());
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
        let creds = get_creds(&state)?;
        let c = creds.clone();
        let cfg_clone = cfg.clone();
        // Best-effort gws auth logout — don't fail if gws is unavailable
        let _ = tokio::task::spawn_blocking(move || {
            run_gws_json(&cfg_clone, &c, &["auth", "logout"])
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
        *state.gmail_creds.lock().unwrap() = None;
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
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let cfg = gws_config_dir(&email);
    if !cfg.exists() {
        return Err(format!("No saved session for {}. Please sign in again.", email));
    }

    // Re-load credentials (they should be the same file for all accounts)
    let resource_dir = app.path().resource_dir().map_err(|e| e.to_string())?;
    let secret_path = find_client_secret(&resource_dir)?;
    let creds = load_client_secret(&secret_path)?;

    *state.gmail_creds.lock().unwrap() = Some(creds);
    *state.current_account.lock().unwrap() = Some(email);
    Ok(())
}

// ─── Tauri command: fetch_inbox ───────────────────────────────────────────────

#[tauri::command]
async fn fetch_inbox(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<EmailHeader>, String> {
    let email = current_email(&state)?;
    let creds = get_creds(&state)?;
    fetch_gws_inbox(&email, creds, "INBOX", 50).await
}

// ─── Tauri command: fetch_sent ────────────────────────────────────────────────

#[tauri::command]
async fn fetch_sent(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<EmailHeader>, String> {
    let email = current_email(&state)?;
    let creds = get_creds(&state)?;
    fetch_gws_inbox(&email, creds, "SENT", 50).await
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
    let creds = get_creds(&state)?;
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
            &creds,
            &["gmail", "users", "messages", "get", "--params", &params],
        )
    })
    .await
    .map_err(|e| e.to_string())??;

    let html = find_body(&msg["payload"], "text/html").map(wrap_html_light);
    let plain = find_body(&msg["payload"], "text/plain")
        .or_else(|| msg["snippet"].as_str().map(|s| s.to_string()));

    Ok(EmailBody { html, plain, attachments: vec![] })
}

// ─── Tauri command: mark_as_read ─────────────────────────────────────────────

#[tauri::command]
async fn mark_as_read(
    message_id: String,
    is_read: bool,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let email = current_email(&state)?;
    let creds = get_creds(&state)?;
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
            &creds,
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
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let email = current_email(&state)?;
    let creds = get_creds(&state)?;
    let cfg = gws_config_dir(&email);

    let mut raw = format!(
        "To: {to}\r\nSubject: {subject}\r\n\
         MIME-Version: 1.0\r\nContent-Type: text/html; charset=UTF-8\r\n"
    );
    if let Some(ref c) = cc {
        if !c.trim().is_empty() {
            raw.push_str(&format!("Cc: {}\r\n", c.trim()));
        }
    }
    raw.push_str(&format!("\r\n{}", body));
    let encoded = general_purpose::URL_SAFE_NO_PAD.encode(raw.as_bytes());

    let path_params = serde_json::json!({ "userId": "me" }).to_string();
    let body_json = serde_json::json!({ "raw": encoded }).to_string();

    tokio::task::spawn_blocking(move || {
        run_gws_json(
            &cfg,
            &creds,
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
    let creds = get_creds(&state)?;
    let cfg = gws_config_dir(&email);
    let params = serde_json::json!({ "userId": "me", "id": message_id }).to_string();

    tokio::task::spawn_blocking(move || {
        run_gws_json(
            &cfg,
            &creds,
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
        "<style>html,body{background:#ffffff !important;color:#202124 !important;}</style>";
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
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let token = get_graph_token(&state.http_client).await?;
    let mb = mailbox.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or(DEFAULT_MAILBOX);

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
    let mb = mailbox.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or(DEFAULT_MAILBOX);
    let mut url = format!(
        "{}/users/{}/messages?$top=999&$orderby=receivedDateTime desc\
         &$select=id,subject,from,receivedDateTime,bodyPreview,isRead,conversationId",
        GRAPH_API_BASE, mb
    );
    let mut all: Vec<OutlookEmail> = Vec::new();
    loop {
        let resp: serde_json::Value = state
            .http_client.get(&url).bearer_auth(&token).send().await
            .map_err(|e| e.to_string())?.json().await.map_err(|e| e.to_string())?;
        if let Some(err) = resp["error"]["message"].as_str() {
            return Err(format!("Graph API error: {}", err));
        }
        if let Some(messages) = resp["value"].as_array() {
            for m in messages {
                let fn_ = m["from"]["emailAddress"]["name"].as_str().unwrap_or("");
                let fe = m["from"]["emailAddress"]["address"].as_str().unwrap_or("");
                let from = if fn_.is_empty() { fe.to_string() } else { format!("{} <{}>", fn_, fe) };
                all.push(OutlookEmail {
                    id: m["id"].as_str().unwrap_or("").to_string(),
                    subject: m["subject"].as_str().unwrap_or("(no subject)").to_string(),
                    from,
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
    let mb = mailbox.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or(DEFAULT_MAILBOX);
    let url = format!(
        "{}/users/{}/mailFolders/sentItems/messages?$top=50\
         &$orderby=sentDateTime desc\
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
            let tn = m["toRecipients"][0]["emailAddress"]["name"].as_str().unwrap_or("");
            let te = m["toRecipients"][0]["emailAddress"]["address"].as_str().unwrap_or("");
            let to = if tn.is_empty() { te.to_string() } else { format!("{} <{}>", tn, te) };
            emails.push(OutlookEmail {
                id: m["id"].as_str().unwrap_or("").to_string(),
                subject: m["subject"].as_str().unwrap_or("(no subject)").to_string(),
                from: to,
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
    let mb = mailbox.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or(DEFAULT_MAILBOX);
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
    let mb = mailbox.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or(DEFAULT_MAILBOX);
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
    let mb = mailbox.as_deref().filter(|s| !s.trim().is_empty()).unwrap_or(DEFAULT_MAILBOX);
    let filter = format!("conversationId eq '{}'", conversation_id);
    let resp: serde_json::Value = state.http_client
        .get(format!("{}/users/{}/messages", GRAPH_API_BASE, mb))
        .bearer_auth(&token)
        .query(&[
            ("$filter", filter.as_str()),
            ("$orderby", "receivedDateTime asc"),
            ("$select", "id,subject,from,receivedDateTime,bodyPreview,isRead,conversationId"),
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
            emails.push(OutlookEmail {
                id: m["id"].as_str().unwrap_or("").to_string(),
                subject: m["subject"].as_str().unwrap_or("(no subject)").to_string(),
                from,
                date: m["receivedDateTime"].as_str().unwrap_or("").to_string(),
                snippet: m["bodyPreview"].as_str().unwrap_or("").to_string(),
                is_read: m["isRead"].as_bool().unwrap_or(true),
                conversation_id: m["conversationId"].as_str().unwrap_or("").to_string(),
            });
        }
    }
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
            gmail_creds: Mutex::new(None),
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
            // Misc
            read_note,
            write_note,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
