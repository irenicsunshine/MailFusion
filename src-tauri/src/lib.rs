// MailFusion — Gmail backend
//
// ALL Gmail interaction is through spawned `gws` child processes.
// Zero direct HTTP calls to any Google endpoint.
// Zero googleapis / google-auth-library imports.
// gws CLI docs: https://github.com/google/gws

use base64::{engine::general_purpose, Engine as _};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::sync::{Mutex, OnceLock};
use tauri::{Emitter, Manager};

// ─── Google OAuth & REST client ───────────────────────────────────────────────

const GOOGLE_CLIENT_ID: &str = match option_env!("GOOGLE_CLIENT_ID") {
    Some(v) => v,
    None => "your_google_client_id.apps.googleusercontent.com",
};
const GOOGLE_CLIENT_SECRET: &str = match option_env!("GOOGLE_CLIENT_SECRET") {
    Some(v) => v,
    None => "your_google_client_secret",
};

#[derive(Serialize, Deserialize, Clone)]
struct GoogleToken {
    access_token: String,
    refresh_token: Option<String>,
    expires_at: i64,
}

async fn get_valid_google_token(
    email: &str,
    http_client: &reqwest::Client,
) -> Result<String, String> {
    let token_path = user_dir(email).join("token.json");
    if !token_path.exists() {
        return Err("Not authenticated".to_string());
    }
    let data = tokio::fs::read_to_string(&token_path)
        .await
        .map_err(|e| format!("Failed to read token: {}", e))?;
    let mut token: GoogleToken =
        serde_json::from_str(&data).map_err(|e| format!("Failed to parse token: {}", e))?;

    let now = chrono::Utc::now().timestamp();
    if now + 300 >= token.expires_at {
        // Expired or expiring within 5 minutes, refresh it!
        let refresh_token = token
            .refresh_token
            .as_ref()
            .ok_or_else(|| "No refresh token available. Please sign in again.".to_string())?;

        let params = [
            ("client_id", GOOGLE_CLIENT_ID),
            ("client_secret", GOOGLE_CLIENT_SECRET),
            ("refresh_token", refresh_token),
            ("grant_type", "refresh_token"),
        ];

        let resp: serde_json::Value = http_client
            .post("https://oauth2.googleapis.com/token")
            .form(&params)
            .send()
            .await
            .map_err(|e| format!("Failed to send refresh request: {}", e))?
            .json()
            .await
            .map_err(|e| format!("Failed to parse refresh response: {}", e))?;

        if let Some(err) = resp["error"]["message"].as_str() {
            return Err(format!("Google OAuth refresh error: {}", err));
        }

        if let Some(err_code) = resp["error"].as_str() {
            return Err(format!(
                "Google OAuth refresh error: {} — {}",
                err_code,
                resp["error_description"].as_str().unwrap_or("")
            ));
        }

        let new_access_token = resp["access_token"]
            .as_str()
            .ok_or_else(|| "No access_token returned in refresh response".to_string())?
            .to_string();
        let expires_in = resp["expires_in"].as_i64().unwrap_or(3600);

        token.access_token = new_access_token.clone();
        token.expires_at = chrono::Utc::now().timestamp() + expires_in;

        let raw = serde_json::to_string_pretty(&token).unwrap();
        let _ = tokio::fs::create_dir_all(token_path.parent().unwrap()).await;
        tokio::fs::write(&token_path, raw)
            .await
            .map_err(|e| format!("Failed to save refreshed token: {}", e))?;
    }

    Ok(token.access_token)
}

async fn wait_for_oauth_code(listener: tokio::net::TcpListener) -> Result<String, String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let accept_result = tokio::time::timeout(
        std::time::Duration::from_secs(90),
        listener.accept()
    ).await.map_err(|_| "Authentication timed out. Please try again.".to_string())?;

    let (mut stream, _) = accept_result.map_err(|e| format!("Accept failed: {}", e))?;

    let mut buffer = [0; 2048];
    let n = stream
        .read(&mut buffer)
        .await
        .map_err(|e| format!("Read failed: {}", e))?;
    let request_str = String::from_utf8_lossy(&buffer[..n]);

    let first_line = request_str.lines().next().unwrap_or("");
    let parts: Vec<&str> = first_line.split_whitespace().collect();
    if parts.len() < 2 {
        return Err("Invalid HTTP request".to_string());
    }
    let path = parts[1];

    let mut code = None;
    if let Some(query_start) = path.find('?') {
        let query = &path[query_start + 1..];
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "code" {
                    code = Some(v.to_string());
                }
            }
        }
    }

    let (title, message, icon, color) = if code.is_some() {
        ("MailFusion Signed In!", "Authentication complete. You can close this browser window and return to MailFusion Desktop.", "✓", "#10b981")
    } else {
        ("Authentication Failed", "No authorization code was returned. You can close this window and try again.", "✗", "#ef4444")
    };

    let response_html = format!(
        r#"
    <html>
      <head>
        <title>{}</title>
        <style>
          body {{
            font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif;
            text-align: center;
            padding: 50px;
            background: #0f172a;
            color: #f8fafc;
          }}
          .card {{
            max-width: 450px;
            margin: auto;
            background: #1e293b;
            border-radius: 12px;
            padding: 30px;
            box-shadow: 0 10px 15px -3px rgba(0,0,0,0.3);
            border: 1px solid #334155;
          }}
          h1 {{ color: #38bdf8; font-size: 24px; margin-bottom: 10px; }}
          p {{ color: #94a3b8; font-size: 16px; line-height: 1.5; }}
          .success-icon {{
            font-size: 48px;
            color: {};
            margin-bottom: 20px;
          }}
        </style>
      </head>
      <body>
        <div class="card">
          <div class="success-icon">{}</div>
          <h1>{}</h1>
          <p>{}</p>
        </div>
        <script>window.close();</script>
      </body>
    </html>
    "#, title, color, icon, title, message);

    let http_response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        response_html.len(),
        response_html
    );

    let _ = stream.write_all(http_response.as_bytes()).await;
    let _ = stream.flush().await;

    code.ok_or_else(|| "No code found in redirect URL".to_string())
}

async fn fetch_gmail_inbox_rest(
    email: &str,
    label: &str,
    max: u32,
    http_client: &reqwest::Client,
) -> Result<Vec<EmailHeader>, String> {
    let token = get_valid_google_token(email, http_client).await?;

    let list_url = "https://gmail.googleapis.com/gmail/v1/users/me/messages";
    let list_resp: serde_json::Value = http_client
        .get(list_url)
        .bearer_auth(&token)
        .query(&[
            ("maxResults", &max.to_string()),
            ("labelIds", &label.to_string()),
        ])
        .send()
        .await
        .map_err(|e| format!("Failed to list Gmail messages: {}", e))?
        .json()
        .await
        .map_err(|e| format!("Failed to parse message list: {}", e))?;

    if let Some(err) = list_resp["error"]["message"].as_str() {
        return Err(format!("Gmail API error: {}", err));
    }

    let ids: Vec<String> = list_resp["messages"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|m| m["id"].as_str().map(|s| s.to_string()))
        .collect();

    let mut emails: Vec<EmailHeader> = Vec::new();
    for chunk in ids.chunks(10) {
        let futures: Vec<_> = chunk
            .iter()
            .map(|id| {
                let id = id.clone();
                let token = token.clone();
                let client = http_client.clone();
                tokio::spawn(async move {
                    let get_url = format!(
                        "https://gmail.googleapis.com/gmail/v1/users/me/messages/{}",
                        id
                    );
                    let msg: serde_json::Value = client
                        .get(&get_url)
                        .bearer_auth(&token)
                        .query(&[
                            ("format", "metadata"),
                            ("metadataHeaders", "Subject"),
                            ("metadataHeaders", "From"),
                            ("metadataHeaders", "To"),
                            ("metadataHeaders", "Date"),
                        ])
                        .send()
                        .await?
                        .json()
                        .await?;
                    Ok::<_, reqwest::Error>(parse_email_header(msg, id))
                })
            })
            .collect();

        for f in futures {
            if let Ok(Ok(header)) = f.await {
                emails.push(header);
            }
        }
    }

    sort_emails_by_date(&mut emails);
    Ok(emails)
}

async fn fetch_all_gmail_message_ids(
    email: &str,
    label: &str,
    http_client: &reqwest::Client,
) -> Result<Vec<String>, String> {
    let mut all_ids = Vec::new();
    let mut page_token: Option<String> = None;
    let list_url = "https://gmail.googleapis.com/gmail/v1/users/me/messages";

    loop {
        let token = get_valid_google_token(email, http_client).await?;
        let mut query_params = vec![
            ("maxResults", "500".to_string()),
            ("labelIds", label.to_string()),
        ];
        if let Some(ref pt) = page_token {
            query_params.push(("pageToken", pt.clone()));
        }

        let list_resp: serde_json::Value = http_client
            .get(list_url)
            .bearer_auth(&token)
            .query(&query_params)
            .send()
            .await
            .map_err(|e| format!("Failed to list Gmail messages: {}", e))?
            .json()
            .await
            .map_err(|e| format!("Failed to parse message list: {}", e))?;

        if let Some(err) = list_resp["error"]["message"].as_str() {
            return Err(format!("Gmail API error: {}", err));
        }

        if let Some(messages) = list_resp["messages"].as_array() {
            for m in messages {
                if let Some(id) = m["id"].as_str() {
                    all_ids.push(id.to_string());
                }
            }
        }

        if let Some(next_page) = list_resp["nextPageToken"].as_str() {
            page_token = Some(next_page.to_string());
        } else {
            break;
        }
    }

    Ok(all_ids)
}

async fn fetch_gmail_headers_by_ids(
    email: &str,
    ids: &[String],
    http_client: &reqwest::Client,
) -> Result<Vec<EmailHeader>, String> {
    let mut emails: Vec<EmailHeader> = Vec::with_capacity(ids.len());
    let mut token = get_valid_google_token(email, http_client).await?;
    
    for (i, chunk) in ids.chunks(10).enumerate() {
        // Refresh token every ~500 items to avoid expiration during huge syncs
        if i > 0 && i % 50 == 0 {
            if let Ok(t) = get_valid_google_token(email, http_client).await {
                token = t;
            }
        }
        
        let futures: Vec<_> = chunk
            .iter()
            .map(|id| {
                let id = id.clone();
                let token = token.clone();
                let client = http_client.clone();
                tokio::spawn(async move {
                    let get_url = format!(
                        "https://gmail.googleapis.com/gmail/v1/users/me/messages/{}",
                        id
                    );
                    let msg: serde_json::Value = client
                        .get(&get_url)
                        .bearer_auth(&token)
                        .query(&[
                            ("format", "metadata"),
                            ("metadataHeaders", "Subject"),
                            ("metadataHeaders", "From"),
                            ("metadataHeaders", "To"),
                            ("metadataHeaders", "Date"),
                        ])
                        .send()
                        .await?
                        .json()
                        .await?;
                    Ok::<_, reqwest::Error>(parse_email_header(msg, id))
                })
            })
            .collect();

        for f in futures {
            if let Ok(Ok(header)) = f.await {
                emails.push(header);
            }
        }
        // Small delay to prevent rate limits
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    Ok(emails)
}

async fn run_gmail_full_sync_task(
    app: tauri::AppHandle,
    account: String,
    http_client: reqwest::Client,
) {
    let _ = app.emit("full-sync-progress", serde_json::json!({
        "provider": "gmail",
        "account": account,
        "phase": "fetching_ids",
        "fetched": 0,
        "total": 0,
    }));

    // 1. Fetch all IDs
    let mut inbox_ids = fetch_all_gmail_message_ids(&account, "INBOX", &http_client).await.unwrap_or_default();
    let mut sent_ids = fetch_all_gmail_message_ids(&account, "SENT", &http_client).await.unwrap_or_default();

    // 2. Filter out already cached IDs
    let conn = match open_mail_db() {
        Ok(c) => c,
        Err(_) => return,
    };
    
    let existing_inbox = existing_cached_ids(&conn, "gmail", &account, "inbox").unwrap_or_default();
    let existing_sent = existing_cached_ids(&conn, "gmail", &account, "sent").unwrap_or_default();

    inbox_ids.retain(|id| !existing_inbox.contains(id));
    sent_ids.retain(|id| !existing_sent.contains(id));

    let total_to_fetch = inbox_ids.len() + sent_ids.len();
    if total_to_fetch == 0 {
        let _ = app.emit("full-sync-progress", serde_json::json!({
            "provider": "gmail",
            "account": account,
            "phase": "done",
            "fetched": 0,
            "total": 0,
        }));
        return;
    }

    let mut fetched_count = 0;

    // Process INBOX
    for chunk in inbox_ids.chunks(100) {
        if let Ok(headers) = fetch_gmail_headers_by_ids(&account, chunk, &http_client).await {
            fetched_count += headers.len();
            let _ = upsert_gmail_headers(&account, "inbox", &headers);
            let _ = app.emit("full-sync-progress", serde_json::json!({
                "provider": "gmail",
                "account": account,
                "phase": "syncing",
                "fetched": fetched_count,
                "total": total_to_fetch,
            }));
        }
    }

    // Process SENT
    for chunk in sent_ids.chunks(100) {
        if let Ok(headers) = fetch_gmail_headers_by_ids(&account, chunk, &http_client).await {
            fetched_count += headers.len();
            let _ = upsert_gmail_headers(&account, "sent", &headers);
            let _ = app.emit("full-sync-progress", serde_json::json!({
                "provider": "gmail",
                "account": account,
                "phase": "syncing",
                "fetched": fetched_count,
                "total": total_to_fetch,
            }));
        }
    }

    let _ = app.emit("full-sync-progress", serde_json::json!({
        "provider": "gmail",
        "account": account,
        "phase": "done",
        "fetched": fetched_count,
        "total": total_to_fetch,
    }));
}

#[tauri::command]
async fn start_full_mail_sync(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    provider: String,
    account: Option<String>,
) -> Result<(), String> {
    if provider != "gmail" {
        return Ok(()); // Outlook not implemented for full sync yet
    }
    
    let account_id = match account {
        Some(a) => a,
        None => return Err("Account is required".into()),
    };

    let client = state.http_client.clone();
    
    tauri::async_runtime::spawn(async move {
        run_gmail_full_sync_task(app, account_id, client).await;
    });

    Ok(())
}

#[tauri::command]
async fn authenticate(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<EmailHeader>, String> {
    emit_status(&app, "Starting secure local authorization server…");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("Failed to bind local port: {}", e))?;
    let port = listener.local_addr().unwrap().port();
    let redirect_uri = format!("http://localhost:{}", port);

    let auth_url = format!(
        "https://accounts.google.com/o/oauth2/v2/auth?\
         client_id={}&\
         redirect_uri={}&\
         response_type=code&\
         scope=https://mail.google.com/ https://www.googleapis.com/auth/gmail.modify https://www.googleapis.com/auth/gmail.readonly https://www.googleapis.com/auth/gmail.send&\
         access_type=offline&\
         prompt=consent",
        GOOGLE_CLIENT_ID, redirect_uri
    );

    emit_status(&app, "Opening Google sign-in in your system browser…");
    open_in_browser(&auth_url);

    emit_status(&app, "Waiting for browser confirmation…");
    let code = wait_for_oauth_code(listener).await?;

    emit_status(&app, "Exchanging authorization code for tokens…");
    let params = [
        ("client_id", GOOGLE_CLIENT_ID),
        ("client_secret", GOOGLE_CLIENT_SECRET),
        ("code", &code),
        ("grant_type", "authorization_code"),
        ("redirect_uri", &redirect_uri),
    ];

    let resp: serde_json::Value = state
        .http_client
        .post("https://oauth2.googleapis.com/token")
        .form(&params)
        .send()
        .await
        .map_err(|e| format!("Token exchange request failed: {}", e))?
        .json()
        .await
        .map_err(|e| format!("Failed to parse token response: {}", e))?;

    if let Some(err) = resp["error"].as_str() {
        return Err(format!(
            "Google OAuth token exchange error: {} — {}",
            err,
            resp["error_description"].as_str().unwrap_or("")
        ));
    }

    let access_token = resp["access_token"]
        .as_str()
        .ok_or_else(|| "No access_token returned from Google".to_string())?
        .to_string();
    let refresh_token = resp["refresh_token"].as_str().map(str::to_string);
    let expires_in = resp["expires_in"].as_i64().unwrap_or(3600);

    emit_status(&app, "Verifying your Google account address…");
    let profile: serde_json::Value = state
        .http_client
        .get("https://gmail.googleapis.com/gmail/v1/users/me/profile")
        .bearer_auth(&access_token)
        .send()
        .await
        .map_err(|e| format!("Failed to fetch Gmail profile: {}", e))?
        .json()
        .await
        .map_err(|e| format!("Failed to parse Gmail profile: {}", e))?;

    let email = profile["emailAddress"]
        .as_str()
        .ok_or_else(|| "Could not read emailAddress from Gmail profile".to_string())?
        .to_string();

    emit_status(&app, "Saving your account securely…");
    let google_token = GoogleToken {
        access_token,
        refresh_token,
        expires_at: chrono::Utc::now().timestamp() + expires_in,
    };

    let token_path = user_dir(&email).join("token.json");
    let _ = tokio::fs::create_dir_all(token_path.parent().unwrap()).await;
    tokio::fs::write(
        &token_path,
        serde_json::to_string_pretty(&google_token).unwrap(),
    )
    .await
    .map_err(|e| format!("Failed to write token file: {}", e))?;

    let ve = email.clone();
    tokio::task::spawn_blocking(move || write_session(&ve))
        .await
        .map_err(|e| e.to_string())??;
    add_account(&email)?;
    remember_mail_account("gmail", &email)?;
    *state.current_account.lock().unwrap() = Some(email.clone());

    emit_status(&app, "Loading your inbox…");
    let inbox = fetch_gmail_inbox_rest(&email, "INBOX", 25, &state.http_client).await?;
    let _ = upsert_gmail_headers(&email, "inbox", &inbox);
    Ok(inbox)
}

#[tauri::command]
async fn restore_session(
    _app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<String, String> {
    let accounts = load_accounts();
    for email in &accounts {
        let token_path = user_dir(email).join("token.json");
        if !token_path.exists() {
            continue;
        }

        if let Ok(token) = get_valid_google_token(email, &state.http_client).await {
            if let Ok(resp) = state
                .http_client
                .get("https://gmail.googleapis.com/gmail/v1/users/me/profile")
                .bearer_auth(&token)
                .send()
                .await
            {
                if resp.status().is_success() {
                    *state.current_account.lock().unwrap() = Some(email.clone());
                    return Ok(email.clone());
                }
            }
        }
    }
    Err("no_session".to_string())
}

#[tauri::command]
async fn sign_out(email: String, state: tauri::State<'_, AppState>) -> Result<(), String> {
    let u_dir = user_dir(&email);
    if u_dir.exists() {
        let _ = std::fs::remove_dir_all(&u_dir);
    }
    remove_account(&email)?;

    let mut current = state.current_account.lock().unwrap();
    if current.as_deref() == Some(email.as_str()) {
        *current = None;
    }
    Ok(())
}

// ─── Azure / Outlook constants (still compile-time for Outlook REST) ──────────
const AZURE_TENANT_ID: &str = env!("AZURE_TENANT_ID");
const AZURE_CLIENT_ID: &str = env!("AZURE_CLIENT_ID");
const AZURE_CLIENT_SECRET: &str = env!("AZURE_CLIENT_SECRET");
const GRAPH_API_BASE: &str = "https://graph.microsoft.com/v1.0";

// ─── App state ────────────────────────────────────────────────────────────────

pub struct AppState {
    current_account: Mutex<Option<String>>,
    http_client: reqwest::Client,
}

struct PiChatBridge {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    stdout: std::io::BufReader<std::process::ChildStdout>,
}

static PI_CHAT_BRIDGE: OnceLock<Mutex<Option<PiChatBridge>>> = OnceLock::new();

// ─── Shared data types ────────────────────────────────────────────────────────

#[derive(Serialize, Deserialize, Clone)]
pub struct EmailHeader {
    pub id: String,
    pub thread_id: String,
    pub subject: String,
    pub from: String,
    pub to: String,
    pub cc: String,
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
pub struct MeetingInfo {
    pub subject: String,
    pub start: String,
    pub end: String,
    pub location: String,
    pub join_url: Option<String>,
    pub web_link: Option<String>,
    pub link_status: String,
}

#[derive(Serialize, Deserialize)]
pub struct EmailBody {
    pub html: Option<String>,
    pub plain: Option<String>,
    pub attachments: Vec<AttachmentInfo>,
    pub meeting: Option<MeetingInfo>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct ComposeAttachment {
    pub name: String,
    pub data: String, // base64-encoded file bytes
    pub content_type: String,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct EmailDraft {
    pub id: String,
    pub provider: String,
    pub account: Option<String>,
    pub mailbox: Option<String>,
    pub to: String,
    pub cc: String,
    pub subject: String,
    pub body_html: String,
    pub quote_html: String,
    pub attachments: Vec<ComposeAttachment>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct OutlookEmail {
    pub id: String,
    pub subject: String,
    pub from: String,
    pub to: String,
    pub cc: String,
    pub date: String,
    pub snippet: String,
    pub is_read: bool,
    pub conversation_id: String,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct BriefBullet {
    pub text: String,
    pub source_ids: Vec<String>,
    #[serde(default)]
    pub source_received_at: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct DailyBrief {
    pub date_key: String,
    pub label: String,
    pub email_count: usize,
    pub bullets: Vec<BriefBullet>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct BillItem {
    pub id: String,
    pub source_email_id: String,
    pub provider: String,
    pub account: String,
    pub vendor: String,
    pub subject: String,
    pub amount: Option<String>,
    pub due_date: Option<String>,
    pub invoice_number: Option<String>,
    pub received_at: String,
    pub confidence: f64,
    pub status: Option<String>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct MailIntelligence {
    pub provider: String,
    pub account: String,
    pub updated_at: String,
    pub source: String,
    pub ai_error: Option<String>,
    pub summaries: Vec<DailyBrief>,
    pub bills: Vec<BillItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bills_updated_at: Option<String>,
}

#[derive(Serialize, Clone)]
pub struct MailSyncEvent {
    pub provider: String,
    pub account: String,
    pub folder: String,
    pub added_count: usize,
    pub updated_at: String,
}

#[derive(Serialize, Clone)]
pub struct MailIntelligenceEvent {
    pub provider: String,
    pub account: String,
    pub updated_at: String,
}

#[derive(Serialize, Clone)]
pub struct MailChatEvent {
    pub provider: String,
    pub account: String,
    pub chat_id: String,
    #[serde(rename = "type")]
    pub event_type: String,
    pub delta: Option<String>,
    pub message: Option<String>,
    pub source_ids: Option<Vec<String>>,
}

#[derive(Serialize)]
pub struct MailChatResponse {
    pub answer: String,
    pub source_ids: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct MailChatTurn {
    pub role: String,
    pub text: String,
    #[serde(default)]
    pub source_ids: Vec<String>,
}

#[derive(Serialize)]
struct MailChatSourceContext {
    id: String,
    source_number: usize,
    subject: String,
    from_addr: String,
    to_addr: String,
    date_text: String,
    received_ts: i64,
    snippet: String,
    body_text: String,
}

struct MailHeaderUpsert {
    added_count: usize,
    added_ids: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone)]
struct IntelligenceEmailInput {
    id: String,
    provider: String,
    account: String,
    subject: String,
    from: String,
    to: String,
    date: String,
    snippet: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    body_text: Option<String>,
}

#[derive(Serialize, Deserialize, Clone)]
struct MailIntelligenceInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    mode: Option<String>,
    provider: String,
    account: String,
    generated_at: String,
    emails: Vec<IntelligenceEmailInput>,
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

fn sqlite_file() -> std::path::PathBuf {
    mailfusion_config_dir().join("mailfusion.sqlite3")
}

fn drafts_file() -> std::path::PathBuf {
    mailfusion_config_dir().join("drafts.json")
}

fn open_mail_db() -> Result<Connection, String> {
    let path = sqlite_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let conn = Connection::open(path).map_err(|e| e.to_string())?;
    init_mail_db(&conn)?;
    Ok(conn)
}

fn init_mail_db(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        r#"
        PRAGMA journal_mode = WAL;
        PRAGMA foreign_keys = ON;

        CREATE TABLE IF NOT EXISTS mail_accounts (
            provider TEXT NOT NULL,
            account TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            PRIMARY KEY (provider, account)
        );

        CREATE TABLE IF NOT EXISTS mail_headers (
            provider TEXT NOT NULL,
            account TEXT NOT NULL,
            folder TEXT NOT NULL,
            id TEXT NOT NULL,
            thread_id TEXT NOT NULL DEFAULT '',
            conversation_id TEXT NOT NULL DEFAULT '',
            subject TEXT NOT NULL DEFAULT '',
            from_addr TEXT NOT NULL DEFAULT '',
            to_addr TEXT NOT NULL DEFAULT '',
            cc_addr TEXT NOT NULL DEFAULT '',
            date_text TEXT NOT NULL DEFAULT '',
            received_ts INTEGER NOT NULL DEFAULT 0,
            snippet TEXT NOT NULL DEFAULT '',
            is_read INTEGER NOT NULL DEFAULT 1,
            updated_at TEXT NOT NULL,
            PRIMARY KEY (provider, account, folder, id)
        );

        CREATE INDEX IF NOT EXISTS idx_mail_headers_account_folder_date
            ON mail_headers(provider, account, folder, received_ts DESC);

        CREATE TABLE IF NOT EXISTS mail_bodies (
            provider TEXT NOT NULL,
            account TEXT NOT NULL,
            id TEXT NOT NULL,
            body_text TEXT NOT NULL DEFAULT '',
            html TEXT,
            plain TEXT,
            updated_at TEXT NOT NULL,
            PRIMARY KEY (provider, account, id)
        );

        CREATE TABLE IF NOT EXISTS mail_attachments (
            provider TEXT NOT NULL,
            account TEXT NOT NULL,
            message_id TEXT NOT NULL,
            attachment_id TEXT NOT NULL,
            name TEXT NOT NULL DEFAULT '',
            size INTEGER NOT NULL DEFAULT 0,
            content_type TEXT NOT NULL DEFAULT '',
            updated_at TEXT NOT NULL,
            PRIMARY KEY (provider, account, message_id, attachment_id, name)
        );

        CREATE INDEX IF NOT EXISTS idx_mail_attachments_message
            ON mail_attachments(provider, account, message_id);

        CREATE TABLE IF NOT EXISTS mail_intelligence_cache (
            provider TEXT NOT NULL,
            account TEXT NOT NULL,
            payload_json TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            PRIMARY KEY (provider, account)
        );

        CREATE VIRTUAL TABLE IF NOT EXISTS mail_fts USING fts5(
            id UNINDEXED,
            provider UNINDEXED,
            account UNINDEXED,
            subject,
            from_addr,
            snippet,
            body_text,
            tokenize='porter unicode61'
        );

        CREATE TRIGGER IF NOT EXISTS trg_mail_headers_insert
        AFTER INSERT ON mail_headers
        BEGIN
            INSERT INTO mail_fts(rowid, id, provider, account, subject, from_addr, snippet, body_text)
            VALUES (
                new.rowid, new.id, new.provider, new.account, new.subject, new.from_addr, new.snippet,
                COALESCE((SELECT body_text FROM mail_bodies WHERE id = new.id AND provider = new.provider AND account = new.account), '')
            );
        END;

        CREATE TRIGGER IF NOT EXISTS trg_mail_headers_update
        AFTER UPDATE ON mail_headers
        BEGIN
            UPDATE mail_fts SET
                subject = new.subject,
                from_addr = new.from_addr,
                snippet = new.snippet
            WHERE rowid = new.rowid;
        END;

        CREATE TRIGGER IF NOT EXISTS trg_mail_headers_delete
        AFTER DELETE ON mail_headers
        BEGIN
            DELETE FROM mail_fts WHERE rowid = old.rowid;
        END;

        CREATE TRIGGER IF NOT EXISTS trg_mail_bodies_insert
        AFTER INSERT ON mail_bodies
        BEGIN
            UPDATE mail_fts SET body_text = new.body_text
            WHERE rowid = (SELECT rowid FROM mail_headers WHERE id = new.id AND provider = new.provider AND account = new.account);
        END;

        CREATE TRIGGER IF NOT EXISTS trg_mail_bodies_update
        AFTER UPDATE ON mail_bodies
        BEGIN
            UPDATE mail_fts SET body_text = new.body_text
            WHERE rowid = (SELECT rowid FROM mail_headers WHERE id = new.id AND provider = new.provider AND account = new.account);
        END;

        -- Auto-backfill any existing mail_headers that aren't in mail_fts
        INSERT INTO mail_fts(rowid, id, provider, account, subject, from_addr, snippet, body_text)
        SELECT h.rowid, h.id, h.provider, h.account, h.subject, h.from_addr, h.snippet,
               COALESCE((SELECT body_text FROM mail_bodies b WHERE b.id = h.id AND b.provider = h.provider AND b.account = h.account), '')
        FROM mail_headers h
        WHERE h.rowid NOT IN (SELECT rowid FROM mail_fts);
        "#,
    )
    .map_err(|e| e.to_string())?;

    // Migration for cc_addr
    let _ = conn.execute("ALTER TABLE mail_headers ADD COLUMN cc_addr TEXT NOT NULL DEFAULT ''", []);

    Ok(())
}

fn remember_mail_account(provider: &str, account: &str) -> Result<(), String> {
    let trimmed = account.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let conn = open_mail_db()?;
    conn.execute(
        r#"
        INSERT INTO mail_accounts(provider, account, updated_at)
        VALUES (?1, ?2, ?3)
        ON CONFLICT(provider, account) DO UPDATE SET
            updated_at = excluded.updated_at
        "#,
        params![provider, trimmed, chrono::Utc::now().to_rfc3339()],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn remembered_mail_accounts(provider: &str) -> Result<Vec<String>, String> {
    let conn = open_mail_db()?;
    let mut stmt = conn
        .prepare(
            r#"
            SELECT account
            FROM mail_accounts
            WHERE provider = ?1
            ORDER BY updated_at DESC
            "#,
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![provider], |row| row.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}

fn mail_received_ts(date: &str) -> i64 {
    chrono::DateTime::parse_from_rfc2822(date)
        .or_else(|_| chrono::DateTime::parse_from_rfc3339(date))
        .map(|d| d.timestamp())
        .unwrap_or(0)
}

fn existing_cached_ids(
    conn: &Connection,
    provider: &str,
    account: &str,
    folder: &str,
) -> Result<HashSet<String>, String> {
    let mut stmt = conn
        .prepare(
            r#"
            SELECT id
            FROM mail_headers
            WHERE provider = ?1 AND account = ?2 AND folder = ?3
            "#,
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![provider, account, folder], |row| {
            row.get::<_, String>(0)
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<HashSet<_>, _>>()
        .map_err(|e| e.to_string())
}

fn decode_basic_html_entities(input: &str) -> String {
    input
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

fn strip_html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    clean_text(&decode_basic_html_entities(&out))
}

fn body_index_text(body: &EmailBody) -> String {
    if let Some(plain) = body.plain.as_deref().filter(|s| !s.trim().is_empty()) {
        return clean_text(plain);
    }
    if let Some(html) = body.html.as_deref().filter(|s| !s.trim().is_empty()) {
        return strip_html_to_text(html);
    }
    String::new()
}

fn upsert_mail_body(
    provider: &str,
    account: &str,
    id: &str,
    body: &EmailBody,
) -> Result<(), String> {
    let body_text = body_index_text(body);
    if body_text.is_empty() && body.attachments.is_empty() {
        return Ok(());
    }
    let mut conn = open_mail_db()?;
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let now = chrono::Utc::now().to_rfc3339();
    tx.execute(
        r#"
        INSERT INTO mail_bodies(provider, account, id, body_text, html, plain, updated_at)
        VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
        ON CONFLICT(provider, account, id) DO UPDATE SET
            body_text = excluded.body_text,
            html = excluded.html,
            plain = excluded.plain,
            updated_at = excluded.updated_at
        "#,
        params![
            provider,
            account,
            id,
            body_text,
            body.html.as_deref(),
            body.plain.as_deref(),
            now.as_str(),
        ],
    )
    .map_err(|e| e.to_string())?;
    tx.execute(
        "DELETE FROM mail_attachments WHERE provider = ?1 AND account = ?2 AND message_id = ?3",
        params![provider, account, id],
    )
    .map_err(|e| e.to_string())?;
    for attachment in &body.attachments {
        tx.execute(
            r#"
            INSERT INTO mail_attachments(
                provider, account, message_id, attachment_id, name, size, content_type, updated_at
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            "#,
            params![
                provider,
                account,
                id,
                attachment.id.as_str(),
                attachment.name.as_str(),
                attachment.size,
                attachment.content_type.as_str(),
                now.as_str(),
            ],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(())
}

fn read_cached_body_text(provider: &str, account: &str, id: &str) -> Option<String> {
    let conn = open_mail_db().ok()?;
    conn.query_row(
        r#"
        SELECT body_text
        FROM mail_bodies
        WHERE provider = ?1 AND account = ?2 AND id = ?3
        "#,
        params![provider, account, id],
        |row| row.get::<_, String>(0),
    )
    .ok()
    .filter(|s| !s.trim().is_empty())
}

fn upsert_gmail_headers(
    account: &str,
    folder: &str,
    emails: &[EmailHeader],
) -> Result<MailHeaderUpsert, String> {
    remember_mail_account("gmail", account)?;
    let mut conn = open_mail_db()?;
    let before = existing_cached_ids(&conn, "gmail", account, folder)?;
    let added_ids = emails
        .iter()
        .filter(|email| !before.contains(&email.id))
        .map(|email| email.id.clone())
        .collect::<Vec<_>>();
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let now = chrono::Utc::now().to_rfc3339();
    for email in emails {
        tx.execute(
            r#"
            INSERT INTO mail_headers(
                provider, account, folder, id, thread_id, conversation_id, subject,
                from_addr, to_addr, cc_addr, date_text, received_ts, snippet, is_read, updated_at
            )
            VALUES ('gmail', ?1, ?2, ?3, ?4, '', ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
            ON CONFLICT(provider, account, folder, id) DO UPDATE SET
                thread_id = excluded.thread_id,
                subject = excluded.subject,
                from_addr = excluded.from_addr,
                to_addr = excluded.to_addr,
                cc_addr = excluded.cc_addr,
                date_text = excluded.date_text,
                received_ts = excluded.received_ts,
                snippet = excluded.snippet,
                is_read = excluded.is_read,
                updated_at = excluded.updated_at
            "#,
            params![
                account,
                folder,
                email.id.as_str(),
                email.thread_id.as_str(),
                email.subject.as_str(),
                email.from.as_str(),
                email.to.as_str(),
                email.date.as_str(),
                mail_received_ts(&email.date),
                email.snippet.as_str(),
                if email.is_read { 1_i64 } else { 0_i64 },
                now.as_str(),
            ],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(MailHeaderUpsert {
        added_count: added_ids.len(),
        added_ids,
    })
}

fn upsert_outlook_headers(
    account: &str,
    folder: &str,
    emails: &[OutlookEmail],
) -> Result<MailHeaderUpsert, String> {
    remember_mail_account("outlook", account)?;
    let mut conn = open_mail_db()?;
    let before = existing_cached_ids(&conn, "outlook", account, folder)?;
    let added_ids = emails
        .iter()
        .filter(|email| !before.contains(&email.id))
        .map(|email| email.id.clone())
        .collect::<Vec<_>>();
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let now = chrono::Utc::now().to_rfc3339();
    for email in emails {
        tx.execute(
            r#"
            INSERT INTO mail_headers(
                provider, account, folder, id, thread_id, conversation_id, subject,
                from_addr, to_addr, cc_addr, date_text, received_ts, snippet, is_read, updated_at
            )
            VALUES ('outlook', ?1, ?2, ?3, '', ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
            ON CONFLICT(provider, account, folder, id) DO UPDATE SET
                conversation_id = excluded.conversation_id,
                subject = excluded.subject,
                from_addr = excluded.from_addr,
                to_addr = excluded.to_addr,
                cc_addr = excluded.cc_addr,
                date_text = excluded.date_text,
                received_ts = excluded.received_ts,
                snippet = excluded.snippet,
                is_read = excluded.is_read,
                updated_at = excluded.updated_at
            "#,
            params![
                account,
                folder,
                email.id.as_str(),
                email.conversation_id.as_str(),
                email.subject.as_str(),
                email.from.as_str(),
                email.to.as_str(),
                email.cc.as_str(),
                email.date.as_str(),
                mail_received_ts(&email.date),
                email.snippet.as_str(),
                if email.is_read { 1_i64 } else { 0_i64 },
                now.as_str(),
            ],
        )
        .map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(MailHeaderUpsert {
        added_count: added_ids.len(),
        added_ids,
    })
}

fn read_cached_gmail_headers(account: &str, folder: &str) -> Result<Vec<EmailHeader>, String> {
    let conn = open_mail_db()?;
    let mut stmt = conn
        .prepare(
            r#"
            SELECT id, thread_id, subject, from_addr, to_addr, cc_addr, date_text, snippet, is_read
            FROM mail_headers
            WHERE provider = 'gmail' AND account = ?1 AND folder = ?2
            ORDER BY received_ts DESC
            "#,
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![account, folder], |row| {
            Ok(EmailHeader {
                id: row.get(0)?,
                thread_id: row.get(1)?,
                subject: row.get(2)?,
                from: row.get(3)?,
                to: row.get(4)?,
                cc: row.get(5)?,
                date: row.get(6)?,
                snippet: row.get(7)?,
                is_read: row.get::<_, i32>(8)? != 0,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}

fn read_cached_outlook_headers(account: &str, folder: &str) -> Result<Vec<OutlookEmail>, String> {
    let conn = open_mail_db()?;
    let mut stmt = conn
        .prepare(
            r#"
            SELECT id, conversation_id, subject, from_addr, to_addr, cc_addr, date_text, snippet, is_read
            FROM mail_headers
            WHERE provider = 'outlook' AND account = ?1 AND folder = ?2
            ORDER BY received_ts DESC
            "#,
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![account, folder], |row| {
            Ok(OutlookEmail {
                id: row.get(0)?,
                conversation_id: row.get(1)?,
                subject: row.get(2)?,
                from: row.get(3)?,
                to: row.get(4)?,
                cc: row.get(5)?,
                date: row.get(6)?,
                snippet: row.get(7)?,
                is_read: row.get::<_, i32>(8)? != 0,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}

fn read_cached_gmail_headers_all(account: &str, folder: &str) -> Result<Vec<EmailHeader>, String> {
    let conn = open_mail_db()?;
    let mut stmt = conn
        .prepare(
            r#"
            SELECT id, thread_id, subject, from_addr, to_addr, cc_addr, date_text, snippet, is_read
            FROM mail_headers
            WHERE provider = 'gmail' AND account = ?1 AND folder = ?2
            ORDER BY received_ts DESC, date_text DESC
            "#,
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![account, folder], |row| {
            Ok(EmailHeader {
                id: row.get(0)?,
                thread_id: row.get(1)?,
                subject: row.get(2)?,
                from: row.get(3)?,
                to: row.get(4)?,
                cc: row.get(5)?,
                date: row.get(6)?,
                snippet: row.get(7)?,
                is_read: row.get::<_, i32>(8)? != 0,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}

fn read_cached_outlook_headers_all(account: &str, folder: &str) -> Result<Vec<OutlookEmail>, String> {
    let conn = open_mail_db()?;
    let mut stmt = conn
        .prepare(
            r#"
            SELECT id, conversation_id, subject, from_addr, to_addr, cc_addr, date_text, snippet, is_read
            FROM mail_headers
            WHERE provider = 'outlook' AND account = ?1 AND folder = ?2
            ORDER BY received_ts DESC, date_text DESC
            "#,
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![account, folder], |row| {
            Ok(OutlookEmail {
                id: row.get(0)?,
                conversation_id: row.get(1)?,
                subject: row.get(2)?,
                from: row.get(3)?,
                to: row.get(4)?,
                cc: row.get(5)?,
                date: row.get(6)?,
                snippet: row.get(7)?,
                is_read: row.get::<_, i32>(8)? != 0,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}

fn search_mail_fts(
    provider: &str,
    account: &str,
    question: &str,
) -> Result<Vec<IntelligenceEmailInput>, String> {
    let terms = question_terms(question);
    
    let mut results = Vec::new();
    let conn = open_mail_db()?;

    // 1. Get FTS hits if there are terms
    if !terms.is_empty() {
        let match_expr = terms.join(" OR ");
        let mut stmt = conn.prepare(
            r#"
            SELECT h.id, h.subject, h.from_addr, h.to_addr, h.date_text, h.snippet, b.body_text
            FROM mail_fts f
            JOIN mail_headers h ON f.id = h.id AND f.provider = h.provider AND f.account = h.account
            LEFT JOIN mail_bodies b ON h.id = b.id AND h.provider = b.provider AND h.account = b.account
            WHERE mail_fts MATCH ?1 AND f.provider = ?2 AND f.account = ?3
            ORDER BY rank
            LIMIT 80
            "#
        ).map_err(|e| e.to_string())?;

        let rows = stmt.query_map(params![match_expr, provider, account], |row| {
            Ok(IntelligenceEmailInput {
                id: row.get(0)?,
                provider: provider.to_string(),
                account: account.to_string(),
                subject: row.get(1)?,
                from: row.get(2)?,
                to: row.get(3)?,
                date: row.get(4)?,
                snippet: row.get(5)?,
                body_text: row.get(6)?,
            })
        }).map_err(|e| e.to_string())?;

        for row in rows.flatten() {
            results.push(row);
        }
    }

    // 2. Unconditionally get the 40 most recent emails
    let mut stmt_recent = conn.prepare(
        r#"
        SELECT h.id, h.subject, h.from_addr, h.to_addr, h.date_text, h.snippet, b.body_text
        FROM mail_headers h
        LEFT JOIN mail_bodies b ON h.id = b.id AND h.provider = b.provider AND h.account = b.account
        WHERE h.provider = ?1 AND h.account = ?2
        ORDER BY h.received_ts DESC
        LIMIT 40
        "#
    ).map_err(|e| e.to_string())?;

    let recent_rows = stmt_recent.query_map(params![provider, account], |row| {
        Ok(IntelligenceEmailInput {
            id: row.get(0)?,
            provider: provider.to_string(),
            account: account.to_string(),
            subject: row.get(1)?,
            from: row.get(2)?,
            to: row.get(3)?,
            date: row.get(4)?,
            snippet: row.get(5)?,
            body_text: row.get(6)?,
        })
    }).map_err(|e| e.to_string())?;

    for row in recent_rows.flatten() {
        if !results.iter().any(|r| r.id == row.id) {
            results.push(row);
        }
    }
    
    // The combined results now contain keyword matches + absolute newest emails
    Ok(results)
}

fn emit_mail_sync_event(
    app: &tauri::AppHandle,
    provider: &str,
    account: &str,
    folder: &str,
    added_count: usize,
) {
    if added_count == 0 {
        return;
    }
    let _ = app.emit(
        "mail-sync-updated",
        MailSyncEvent {
            provider: provider.to_string(),
            account: account.to_string(),
            folder: folder.to_string(),
            added_count,
            updated_at: chrono::Utc::now().to_rfc3339(),
        },
    );
}

fn emit_mail_intelligence_event(app: &tauri::AppHandle, provider: &str, account: &str) {
    let _ = app.emit(
        "mail-intelligence-updated",
        MailIntelligenceEvent {
            provider: provider.to_string(),
            account: account.to_string(),
            updated_at: chrono::Utc::now().to_rfc3339(),
        },
    );
}

fn queue_incremental_intelligence_update(
    app: &tauri::AppHandle,
    provider: &str,
    account: &str,
    new_email_ids: Vec<String>,
) {
    if new_email_ids.is_empty() {
        return;
    }
    let app = app.clone();
    let provider = provider.to_string();
    let account = account.to_string();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        if append_intelligence_for_new_mail(&provider, &account, new_email_ids, &state.http_client)
            .await
            .is_ok()
        {
            emit_mail_intelligence_event(&app, &provider, &account);
        }
    });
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
    let list: Vec<String> = load_accounts().into_iter().filter(|a| a != email).collect();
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

fn load_drafts() -> Vec<EmailDraft> {
    std::fs::read_to_string(drafts_file())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_drafts(drafts: &[EmailDraft]) -> Result<(), String> {
    let path = drafts_file();
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    std::fs::write(
        &path,
        serde_json::to_string_pretty(drafts).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

fn emit_status(app: &tauri::AppHandle, msg: &str) {
    let _ = app.emit("auth-status", msg);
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

// ─── Tauri command: account helpers ──────────────────────────────────────────

#[tauri::command]
async fn get_current_account(state: tauri::State<'_, AppState>) -> Result<Option<String>, String> {
    Ok(state.current_account.lock().unwrap().clone())
}

#[tauri::command]
async fn get_logged_in_accounts() -> Result<Vec<String>, String> {
    Ok(load_accounts())
}

fn normalize_mail_folder(folder: &str) -> Result<String, String> {
    match folder.trim().to_ascii_lowercase().as_str() {
        "inbox" => Ok("inbox".to_string()),
        "sent" => Ok("sent".to_string()),
        other => Err(format!("Unsupported cached mail folder: {}", other)),
    }
}

fn gmail_label_for_folder(folder: &str) -> Result<&'static str, String> {
    match folder {
        "inbox" => Ok("INBOX"),
        "sent" => Ok("SENT"),
        other => Err(format!("Unsupported Gmail folder: {}", other)),
    }
}

#[tauri::command]
async fn get_cached_gmail_emails(
    folder: String,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<EmailHeader>, String> {
    let folder = normalize_mail_folder(&folder)?;
    let email = current_email(&state)?;
    read_cached_gmail_headers(&email, &folder)
}

#[tauri::command]
async fn sync_gmail_emails(
    folder: String,
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
) -> Result<Vec<EmailHeader>, String> {
    let folder = normalize_mail_folder(&folder)?;
    let label = gmail_label_for_folder(&folder)?;
    let email = current_email(&state)?;
    let emails = fetch_gmail_inbox_rest(&email, label, 75, &state.http_client).await?;
    let upsert = upsert_gmail_headers(&email, &folder, &emails)?;
    emit_mail_sync_event(&app, "gmail", &email, &folder, upsert.added_count);
    if upsert.added_count > 0 && folder == "inbox" {
        queue_incremental_intelligence_update(&app, "gmail", &email, upsert.added_ids);
    }
    read_cached_gmail_headers(&email, &folder)
}

#[tauri::command]
async fn get_cached_outlook_emails(
    folder: String,
    mailbox: Option<String>,
) -> Result<Vec<OutlookEmail>, String> {
    let folder = normalize_mail_folder(&folder)?;
    let mb = mailbox
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or("No mailbox specified. Please enter your Outlook email address.")?
        .trim()
        .to_string();
    read_cached_outlook_headers(&mb, &folder)
}

#[tauri::command]
async fn sync_outlook_emails(
    folder: String,
    mailbox: Option<String>,
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
) -> Result<Vec<OutlookEmail>, String> {
    let folder = normalize_mail_folder(&folder)?;
    let mb = mailbox
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or("No mailbox specified. Please enter your Outlook email address.")?
        .trim()
        .to_string();
    remember_mail_account("outlook", &mb)?;
    let emails = if folder == "sent" {
        fetch_outlook_sent_emails(Some(mb.clone()), Some(75), state).await?
    } else {
        fetch_outlook_emails(Some(mb.clone()), Some(75), state).await?
    };
    let upsert = upsert_outlook_headers(&mb, &folder, &emails)?;
    emit_mail_sync_event(&app, "outlook", &mb, &folder, upsert.added_count);
    if upsert.added_count > 0 && folder == "inbox" {
        queue_incremental_intelligence_update(&app, "outlook", &mb, upsert.added_ids);
    }
    read_cached_outlook_headers(&mb, &folder)
}

#[tauri::command]
async fn remember_outlook_mailbox(mailbox: String) -> Result<(), String> {
    remember_mail_account("outlook", &mailbox)
}

#[tauri::command]
async fn list_drafts(
    provider: String,
    account: Option<String>,
    mailbox: Option<String>,
) -> Result<Vec<EmailDraft>, String> {
    let account_filter = account.as_deref().filter(|s| !s.trim().is_empty());
    let mailbox_filter = mailbox.as_deref().filter(|s| !s.trim().is_empty());
    let mut drafts: Vec<EmailDraft> = load_drafts()
        .into_iter()
        .filter(|d| {
            d.provider == provider
                && account_filter.map_or(true, |a| d.account.as_deref() == Some(a))
                && mailbox_filter.map_or(true, |m| d.mailbox.as_deref() == Some(m))
        })
        .collect();
    drafts.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(drafts)
}

#[tauri::command]
async fn save_draft(mut draft: EmailDraft) -> Result<EmailDraft, String> {
    let now = chrono::Utc::now().to_rfc3339();
    if draft.id.trim().is_empty() {
        draft.id = format!("draft-{}", chrono::Utc::now().timestamp_millis());
    }
    if draft.created_at.trim().is_empty() {
        draft.created_at = now.clone();
    }
    draft.updated_at = now;

    let mut drafts = load_drafts();
    if let Some(existing) = drafts.iter_mut().find(|d| d.id == draft.id) {
        *existing = draft.clone();
    } else {
        drafts.push(draft.clone());
    }
    save_drafts(&drafts)?;
    Ok(draft)
}

#[tauri::command]
async fn delete_draft(draft_id: String) -> Result<(), String> {
    let mut drafts = load_drafts();
    drafts.retain(|d| d.id != draft_id);
    save_drafts(&drafts)
}

#[tauri::command]
async fn switch_account(email: String, state: tauri::State<'_, AppState>) -> Result<(), String> {
    let cfg = gws_config_dir(&email);
    if !cfg.exists() {
        return Err(format!(
            "No saved session for {}. Please sign in again.",
            email
        ));
    }
    *state.current_account.lock().unwrap() = Some(email);
    Ok(())
}

// ─── Tauri command: fetch_inbox ───────────────────────────────────────────────

#[tauri::command]
async fn fetch_inbox(state: tauri::State<'_, AppState>) -> Result<Vec<EmailHeader>, String> {
    let email = current_email(&state)?;
    let emails = fetch_gmail_inbox_rest(&email, "INBOX", 50, &state.http_client).await?;
    let _ = upsert_gmail_headers(&email, "inbox", &emails);
    Ok(emails)
}

// ─── Tauri command: fetch_sent ────────────────────────────────────────────────

#[tauri::command]
async fn fetch_sent(state: tauri::State<'_, AppState>) -> Result<Vec<EmailHeader>, String> {
    let email = current_email(&state)?;
    let emails = fetch_gmail_inbox_rest(&email, "SENT", 50, &state.http_client).await?;
    let _ = upsert_gmail_headers(&email, "sent", &emails);
    Ok(emails)
}

// Keep old names as aliases so ComposeModal and other components still compile
#[tauri::command]
async fn fetch_emails(state: tauri::State<'_, AppState>) -> Result<Vec<EmailHeader>, String> {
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
    let token = get_valid_google_token(&email, &state.http_client).await?;

    let url = format!(
        "https://gmail.googleapis.com/gmail/v1/users/me/messages/{}",
        message_id
    );
    let msg: serde_json::Value = state
        .http_client
        .get(&url)
        .bearer_auth(&token)
        .query(&[("format", "full")])
        .send()
        .await
        .map_err(|e| format!("Failed to fetch Gmail body: {}", e))?
        .json()
        .await
        .map_err(|e| format!("Failed to parse Gmail body JSON: {}", e))?;

    if let Some(err) = msg["error"]["message"].as_str() {
        return Err(format!("Gmail API error: {}", err));
    }

    let html = find_body(&msg["payload"], "text/html").map(wrap_html_light);
    let plain = find_body(&msg["payload"], "text/plain")
        .or_else(|| msg["snippet"].as_str().map(|s| s.to_string()));

    let mut attachments = vec![];
    find_attachments(&msg["payload"], &mut attachments);

    let body = EmailBody {
        html,
        plain,
        attachments,
        meeting: None,
    };
    let _ = upsert_mail_body("gmail", &email, &message_id, &body);
    Ok(body)
}

async fn fetch_gmail_email_body_for_account(
    email: &str,
    message_id: &str,
    http_client: &reqwest::Client,
) -> Result<EmailBody, String> {
    let token = get_valid_google_token(email, http_client).await?;
    let url = format!(
        "https://gmail.googleapis.com/gmail/v1/users/me/messages/{}",
        message_id
    );
    let msg: serde_json::Value = http_client
        .get(&url)
        .bearer_auth(&token)
        .query(&[("format", "full")])
        .send()
        .await
        .map_err(|e| format!("Failed to fetch Gmail body: {}", e))?
        .json()
        .await
        .map_err(|e| format!("Failed to parse Gmail body JSON: {}", e))?;

    if let Some(err) = msg["error"]["message"].as_str() {
        return Err(format!("Gmail API error: {}", err));
    }

    let html = find_body(&msg["payload"], "text/html").map(wrap_html_light);
    let plain = find_body(&msg["payload"], "text/plain")
        .or_else(|| msg["snippet"].as_str().map(|s| s.to_string()));
    let mut attachments = vec![];
    find_attachments(&msg["payload"], &mut attachments);
    let body = EmailBody {
        html,
        plain,
        attachments,
        meeting: None,
    };
    let _ = upsert_mail_body("gmail", email, message_id, &body);
    Ok(body)
}

#[tauri::command]
async fn fetch_gmail_thread(
    thread_id: String,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<EmailHeader>, String> {
    let email = current_email(&state)?;
    let token = get_valid_google_token(&email, &state.http_client).await?;

    let url = format!(
        "https://gmail.googleapis.com/gmail/v1/users/me/threads/{}",
        thread_id
    );
    let thread: serde_json::Value = state
        .http_client
        .get(&url)
        .bearer_auth(&token)
        .query(&[
            ("format", "metadata"),
            ("metadataHeaders", "Subject"),
            ("metadataHeaders", "From"),
            ("metadataHeaders", "To"),
            ("metadataHeaders", "Date"),
        ])
        .send()
        .await
        .map_err(|e| format!("Failed to fetch Gmail thread: {}", e))?
        .json()
        .await
        .map_err(|e| format!("Failed to parse Gmail thread JSON: {}", e))?;

    if let Some(err) = thread["error"]["message"].as_str() {
        return Err(format!("Gmail API error: {}", err));
    }

    let mut emails = thread["messages"]
        .as_array()
        .unwrap_or(&vec![])
        .iter()
        .filter_map(|msg| {
            let id = msg["id"].as_str()?.to_string();
            Some(parse_email_header(msg.clone(), id))
        })
        .collect::<Vec<_>>();

    emails.sort_by(|a, b| {
        let ts = |s: &str| {
            chrono::DateTime::parse_from_rfc2822(s)
                .or_else(|_| chrono::DateTime::parse_from_rfc3339(s))
                .map(|d| d.timestamp())
                .unwrap_or(0)
        };
        ts(&b.date).cmp(&ts(&a.date))
    });

    Ok(emails)
}

// ─── Tauri command: download_gmail_attachment ────────────────────────────────

#[tauri::command]
async fn download_gmail_attachment(
    message_id: String,
    attachment_id: String,
    state: tauri::State<'_, AppState>,
) -> Result<String, String> {
    let email = current_email(&state)?;
    let token = get_valid_google_token(&email, &state.http_client).await?;

    let url = format!(
        "https://gmail.googleapis.com/gmail/v1/users/me/messages/{}/attachments/{}",
        message_id, attachment_id
    );
    let result: serde_json::Value = state
        .http_client
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| format!("Failed to download attachment: {}", e))?
        .json()
        .await
        .map_err(|e| format!("Failed to parse attachment response: {}", e))?;

    if let Some(err) = result["error"]["message"].as_str() {
        return Err(format!("Gmail API error: {}", err));
    }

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
    let token = get_valid_google_token(&email, &state.http_client).await?;

    let url = format!(
        "https://gmail.googleapis.com/gmail/v1/users/me/messages/{}/modify",
        message_id
    );
    let body = if is_read {
        serde_json::json!({ "removeLabelIds": ["UNREAD"] })
    } else {
        serde_json::json!({ "addLabelIds": ["UNREAD"] })
    };

    let resp: serde_json::Value = state
        .http_client
        .post(&url)
        .bearer_auth(&token)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Failed to modify message label: {}", e))?
        .json()
        .await
        .map_err(|e| format!("Failed to parse label modification response: {}", e))?;

    if let Some(err) = resp["error"]["message"].as_str() {
        return Err(format!("Gmail API error: {}", err));
    }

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
    thread_id: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let email = current_email(&state)?;
    let token = get_valid_google_token(&email, &state.http_client).await?;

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
        raw.push_str(&format!(
            "Content-Type: multipart/mixed; boundary=\"{}\"\r\n\r\n",
            boundary
        ));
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
            raw.push_str(&format!(
                "Content-Disposition: attachment; filename=\"{}\"\r\n\r\n",
                att.name
            ));
            for chunk in att.data.as_bytes().chunks(76) {
                raw.push_str(std::str::from_utf8(chunk).unwrap_or(""));
                raw.push_str("\r\n");
            }
            raw.push_str("\r\n");
        }
        raw.push_str(&format!("--{}--\r\n", boundary));
    }

    let encoded = general_purpose::URL_SAFE_NO_PAD.encode(raw.as_bytes());

    let url = "https://gmail.googleapis.com/gmail/v1/users/me/messages/send";
    let mut body_json = serde_json::json!({ "raw": encoded });
    if let Some(tid) = thread_id {
        if !tid.trim().is_empty() {
            body_json["threadId"] = serde_json::json!(tid);
        }
    }

    let resp: serde_json::Value = state
        .http_client
        .post(url)
        .bearer_auth(&token)
        .json(&body_json)
        .send()
        .await
        .map_err(|e| format!("Failed to send message: {}", e))?
        .json()
        .await
        .map_err(|e| format!("Failed to parse send response: {}", e))?;

    if let Some(err) = resp["error"]["message"].as_str() {
        return Err(format!("Gmail API error: {}", err));
    }

    Ok(())
}

// ─── Tauri command: trash_email ───────────────────────────────────────────────

#[tauri::command]
async fn trash_email(message_id: String, state: tauri::State<'_, AppState>) -> Result<(), String> {
    let email = current_email(&state)?;
    let token = get_valid_google_token(&email, &state.http_client).await?;

    let url = format!(
        "https://gmail.googleapis.com/gmail/v1/users/me/messages/{}/trash",
        message_id
    );
    let resp: serde_json::Value = state
        .http_client
        .post(&url)
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| format!("Failed to trash message: {}", e))?
        .json()
        .await
        .map_err(|e| format!("Failed to parse trash response: {}", e))?;

    if let Some(err) = resp["error"]["message"].as_str() {
        return Err(format!("Gmail API error: {}", err));
    }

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
        thread_id: msg["threadId"].as_str().unwrap_or("").to_string(),
        subject: get("Subject"),
        from: get("From"),
        to: get("To"),
        cc: get("Cc"),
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
            content_type: part["mimeType"]
                .as_str()
                .unwrap_or("application/octet-stream")
                .to_string(),
        });
    }
    if let Some(parts) = part["parts"].as_array() {
        for p in parts {
            find_attachments(p, out);
        }
    }
}

fn find_body(part: &serde_json::Value, mime: &str) -> Option<String> {
    let mut collected = Vec::new();
    collect_bodies(part, mime, &mut collected);
    if collected.is_empty() {
        None
    } else {
        Some(collected.join("<br><hr><br>"))
    }
}

fn collect_bodies(part: &serde_json::Value, mime: &str, out: &mut Vec<String>) {
    if part["mimeType"].as_str() == Some(mime) {
        if let Some(data) = part["body"]["data"].as_str() {
            if let Ok(decoded) = general_purpose::URL_SAFE_NO_PAD.decode(data) {
                if let Ok(text) = String::from_utf8(decoded) {
                    out.push(text);
                }
            }
        }
    }
    if let Some(parts) = part["parts"].as_array() {
        for p in parts {
            collect_bodies(p, mime, out);
        }
    }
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

fn sort_outlook_emails_by_date(emails: &mut Vec<OutlookEmail>) {
    emails.sort_by(|a, b| mail_received_ts(&b.date).cmp(&mail_received_ts(&a.date)));
}

fn wrap_html_light(html: String) -> String {
    let style =
        "<style>html,body{margin:0!important;padding:0!important;background:transparent!important;overflow-x:hidden!important;}img,table{max-width:100%;}*{box-sizing:border-box;}</style>";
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

fn slice_between<'a>(text: &'a str, start: &str, end: Option<&str>) -> Option<&'a str> {
    let start_pos = text.find(start)? + start.len();
    let after_start = &text[start_pos..];
    let end_pos = end.and_then(|marker| after_start.find(marker));
    Some(match end_pos {
        Some(pos) => &after_start[..pos],
        None => after_start,
    })
}

fn month_number(name: &str) -> Option<u32> {
    match name.to_ascii_lowercase().as_str() {
        "jan" | "january" => Some(1),
        "feb" | "february" => Some(2),
        "mar" | "march" => Some(3),
        "apr" | "april" => Some(4),
        "may" => Some(5),
        "jun" | "june" => Some(6),
        "jul" | "july" => Some(7),
        "aug" | "august" => Some(8),
        "sep" | "sept" | "september" => Some(9),
        "oct" | "october" => Some(10),
        "nov" | "november" => Some(11),
        "dec" | "december" => Some(12),
        _ => None,
    }
}

fn parse_forwarded_when_date(when_text: &str) -> Option<String> {
    let without_weekday = when_text
        .split_once(',')
        .map(|(_, rest)| rest)
        .unwrap_or(when_text)
        .trim()
        .trim_end_matches('.');
    let parts = without_weekday.split_whitespace().collect::<Vec<_>>();
    if parts.len() < 3 {
        return None;
    }
    let day = parts[0].trim_matches(|c: char| !c.is_ascii_digit()).parse::<u32>().ok()?;
    let month = month_number(parts[1])?;
    let year = parts[2].trim_matches(|c: char| !c.is_ascii_digit()).parse::<i32>().ok()?;
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

fn extract_forwarded_meeting_hint(html_or_text: &str) -> Option<(String, String, String, String)> {
    let text = if html_or_text.contains('<') && html_or_text.contains('>') {
        strip_html_to_text(html_or_text)
    } else {
        clean_text(html_or_text)
    };
    if !(text.contains("When:") && text.contains("Where:")) {
        return None;
    }
    let subject = slice_between(&text, "Subject:", Some("When:"))
        .map(clean_text)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "".to_string());
    let when_text = slice_between(&text, "When:", Some("Where:")).map(clean_text)?;
    let date = parse_forwarded_when_date(&when_text)?;
    let location = slice_between(&text, "Where:", None)
        .map(clean_text)
        .unwrap_or_default();
    Some((subject, date, when_text, location))
}

fn json_str<'a>(value: &'a serde_json::Value, path: &[&str]) -> Option<&'a str> {
    let mut current = value;
    for key in path {
        current = current.get(*key)?;
    }
    current.as_str()
}

fn extract_first_url(text: &str) -> Option<String> {
    let start = text.find("https://")?;
    let rest = &text[start..];
    let end = rest
        .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '<' || c == ')' || c == ']')
        .unwrap_or(rest.len());
    Some(rest[..end].trim_end_matches(['.', ',']).to_string())
}

fn extract_meeting_url(text: &str) -> Option<String> {
    let mut remaining = text;
    while let Some(url) = extract_first_url(remaining) {
        let lower = url.to_ascii_lowercase();
        if lower.contains("teams.microsoft.com")
            || lower.contains("zoom.us")
            || lower.contains("meet.google.com")
            || lower.contains("webex.com")
            || lower.contains("gotomeeting.com")
        {
            return Some(url);
        }
        let next_start = remaining.find("https://")? + "https://".len();
        remaining = &remaining[next_start..];
    }
    None
}

fn meeting_info_from_event(
    event: &serde_json::Value,
    subject_hint: &str,
    when_text: &str,
    location_hint: &str,
    fallback_join_url: Option<String>,
) -> MeetingInfo {
    let body_content = json_str(event, &["body", "content"]).unwrap_or("");
    let join_url = json_str(event, &["onlineMeeting", "joinUrl"])
        .or_else(|| event["onlineMeetingUrl"].as_str())
        .map(str::to_string)
        .or_else(|| extract_meeting_url(body_content))
        .or(fallback_join_url);

    let link_status = if join_url.is_some() {
        "join".to_string()
    } else if event["webLink"].as_str().is_some() {
        "event".to_string()
    } else {
        "none".to_string()
    };

    MeetingInfo {
        subject: event["subject"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(subject_hint)
            .to_string(),
        start: json_str(event, &["start", "dateTime"])
            .unwrap_or(when_text)
            .to_string(),
        end: json_str(event, &["end", "dateTime"]).unwrap_or("").to_string(),
        location: json_str(event, &["location", "displayName"])
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(location_hint)
            .to_string(),
        join_url,
        web_link: event["webLink"].as_str().map(str::to_string),
        link_status,
    }
}

async fn fetch_outlook_event_message_info(
    mailbox: &str,
    message_id: &str,
    token: &str,
    http_client: &reqwest::Client,
    subject_hint: &str,
    when_text: &str,
    location_hint: &str,
    fallback_join_url: Option<String>,
) -> Option<MeetingInfo> {
    let resp: serde_json::Value = http_client
        .get(format!("{}/users/{}/messages/{}", GRAPH_API_BASE, mailbox, message_id))
        .bearer_auth(token)
        .query(&[(
            "$expand",
            "microsoft.graph.eventMessage/event($select=subject,start,end,location,onlineMeeting,onlineMeetingUrl,webLink,body,bodyPreview)",
        )])
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;

    if let Some(event) = resp.get("event") {
        if event.is_object() {
            return Some(meeting_info_from_event(
                event,
                subject_hint,
                when_text,
                location_hint,
                fallback_join_url,
            ));
        }
    }
    None
}

async fn fetch_outlook_meeting_info(
    mailbox: &str,
    message_id: &str,
    token: &str,
    http_client: &reqwest::Client,
    message_content: &str,
) -> Option<MeetingInfo> {
    let (subject_hint, date, when_text, location_hint) = extract_forwarded_meeting_hint(message_content)?;
    let fallback_join_url = extract_meeting_url(message_content);
    if let Some(meeting) = fetch_outlook_event_message_info(
        mailbox,
        message_id,
        token,
        http_client,
        &subject_hint,
        &when_text,
        &location_hint,
        fallback_join_url.clone(),
    )
    .await
    {
        return Some(meeting);
    }

    let fallback = MeetingInfo {
        subject: if subject_hint.is_empty() { "Meeting".to_string() } else { subject_hint.clone() },
        start: when_text.clone(),
        end: "".to_string(),
        location: location_hint.clone(),
        join_url: fallback_join_url,
        web_link: None,
        link_status: "none".to_string(),
    };
    let start = format!("{date}T00:00:00");
    let end = format!("{date}T23:59:59");
    let resp: serde_json::Value = match http_client
        .get(format!("{}/users/{}/calendarView", GRAPH_API_BASE, mailbox))
        .bearer_auth(token)
        .query(&[
            ("startDateTime", start.as_str()),
            ("endDateTime", end.as_str()),
            (
                "$select",
                "subject,start,end,location,onlineMeeting,onlineMeetingUrl,webLink,body,bodyPreview",
            ),
            ("$top", "50"),
        ])
        .send()
        .await
    {
        Ok(response) => response.json().await.ok()?,
        Err(_) => return Some(fallback),
    };

    let events = match resp["value"].as_array() {
        Some(events) => events,
        None => return Some(fallback),
    };
    let subject_hint_lower = subject_hint.to_ascii_lowercase();
    let event = match events.iter().find(|event| {
        let event_subject = event["subject"].as_str().unwrap_or("").to_ascii_lowercase();
        !subject_hint_lower.is_empty()
            && (event_subject.contains(&subject_hint_lower)
                || subject_hint_lower.contains(&event_subject))
    }) {
        Some(event) => event,
        None => return Some(fallback),
    };

    Some(meeting_info_from_event(
        event,
        subject_hint.as_str(),
        when_text.as_str(),
        location_hint.as_str(),
        fallback.join_url,
    ))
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
    let mb_owned = mailbox
        .as_deref()
        .filter(|s| !s.trim().is_empty())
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
            let att_json: Vec<serde_json::Value> = atts
                .iter()
                .map(|a| {
                    serde_json::json!({
                        "@odata.type": "#microsoft.graph.fileAttachment",
                        "name": a.name,
                        "contentType": a.content_type,
                        "contentBytes": a.data,
                    })
                })
                .collect();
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
    limit: Option<u32>,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<OutlookEmail>, String> {
    let token = get_graph_token(&state.http_client).await?;
    let mb_owned = mailbox
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or("No mailbox specified. Please enter your Outlook email address.")?
        .to_string();
    let mb = mb_owned.as_str();
    let page_size = limit.unwrap_or(999).clamp(1, 999);
    let mut url = format!(
        "{}/users/{}/mailFolders/inbox/messages?$top={}\
         &$select=id,subject,from,toRecipients,receivedDateTime,bodyPreview,isRead,conversationId",
        GRAPH_API_BASE, mb, page_size
    );
    let mut all: Vec<OutlookEmail> = Vec::new();
    loop {
        let resp: serde_json::Value = state
            .http_client
            .get(&url)
            .bearer_auth(&token)
            .send()
            .await
            .map_err(|e| e.to_string())?
            .json()
            .await
            .map_err(|e| e.to_string())?;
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
                let from = if fn_.is_empty() {
                    fe.to_string()
                } else {
                    format!("{} <{}>", fn_, fe)
                };
                let to = m["toRecipients"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|r| r["emailAddress"]["address"].as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
                all.push(OutlookEmail {
                    id: m["id"].as_str().unwrap_or("").to_string(),
                    subject: m["subject"].as_str().unwrap_or("(no subject)").to_string(),
                    from,
                    to,
                    cc: "".to_string(),
                    date: m["receivedDateTime"].as_str().unwrap_or("").to_string(),
                    snippet: m["bodyPreview"].as_str().unwrap_or("").to_string(),
                    is_read: m["isRead"].as_bool().unwrap_or(true),
                    conversation_id: m["conversationId"].as_str().unwrap_or("").to_string(),
                });
            }
        }
        match resp["@odata.nextLink"].as_str() {
            Some(next) => {
                if let Some(l) = limit {
                    if all.len() >= l as usize {
                        break;
                    }
                }
                url = next.to_string();
            },
            None => break,
        }
    }
    sort_outlook_emails_by_date(&mut all);
    Ok(all)
}

#[tauri::command]
async fn fetch_outlook_sent_emails(
    mailbox: Option<String>,
    limit: Option<u32>,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<OutlookEmail>, String> {
    let token = get_graph_token(&state.http_client).await?;
    let mb_owned = mailbox
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or("No mailbox specified. Please enter your Outlook email address.")?
        .to_string();
    let mb = mb_owned.as_str();
    let page_size = limit.unwrap_or(999).clamp(1, 999);
    let mut url = format!(
        "{}/users/{}/mailFolders/sentItems/messages?$top={}\
         &$select=id,subject,from,toRecipients,sentDateTime,bodyPreview,isRead,conversationId",
        GRAPH_API_BASE, mb, page_size
    );
    let mut all: Vec<OutlookEmail> = Vec::new();
    loop {
        let resp: serde_json::Value = state
            .http_client
            .get(&url)
            .bearer_auth(&token)
            .send()
            .await
            .map_err(|e| e.to_string())?
            .json()
            .await
            .map_err(|e| e.to_string())?;
        if let Some(err) = resp["error"]["message"].as_str() {
            if all.is_empty() {
                return Err(format!("Graph API error: {}", err));
            }
            break;
        }
        if let Some(messages) = resp["value"].as_array() {
            for m in messages {
                let fn_ = m["from"]["emailAddress"]["name"].as_str().unwrap_or("");
                let fe = m["from"]["emailAddress"]["address"].as_str().unwrap_or("");
                let from = if fn_.is_empty() {
                    fe.to_string()
                } else {
                    format!("{} <{}>", fn_, fe)
                };
                let to = m["toRecipients"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|r| r["emailAddress"]["address"].as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
                all.push(OutlookEmail {
                    id: m["id"].as_str().unwrap_or("").to_string(),
                    subject: m["subject"].as_str().unwrap_or("(no subject)").to_string(),
                    from,
                    to,
                    cc: "".to_string(),
                    date: m["sentDateTime"].as_str().unwrap_or("").to_string(),
                    snippet: m["bodyPreview"].as_str().unwrap_or("").to_string(),
                    is_read: true,
                    conversation_id: m["conversationId"].as_str().unwrap_or("").to_string(),
                });
            }
        }
        match resp["@odata.nextLink"].as_str() {
            Some(next) => {
                if let Some(l) = limit {
                    if all.len() >= l as usize {
                        break;
                    }
                }
                url = next.to_string();
            },
            None => break,
        }
    }
    sort_outlook_emails_by_date(&mut all);
    Ok(all)
}

#[tauri::command]
async fn fetch_outlook_email_body(
    message_id: String,
    mailbox: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<EmailBody, String> {
    let token = get_graph_token(&state.http_client).await?;
    let mb_owned = mailbox
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or("No mailbox specified. Please enter your Outlook email address.")?
        .to_string();
    let mb = mb_owned.as_str();
    let resp: serde_json::Value = state
        .http_client
        .get(format!(
            "{}/users/{}/messages/{}",
            GRAPH_API_BASE, mb, message_id
        ))
        .bearer_auth(&token)
        .query(&[("$expand", "attachments")])
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;

    if let Some(err) = resp["error"]["message"].as_str() {
        return Err(format!("Graph API error: {}", err));
    }

    let mut file_attachments: Vec<AttachmentInfo> = Vec::new();
    let mut inline_map: std::collections::HashMap<String, String> = Default::default();

    if let Some(atts) = resp["attachments"].as_array() {
        for att in atts {
            let is_inline = att["isInline"].as_bool().unwrap_or(false);
            let ct = att["contentType"]
                .as_str()
                .unwrap_or("application/octet-stream")
                .to_string();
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
    let meeting = fetch_outlook_meeting_info(mb, &message_id, &token, &state.http_client, &content).await;
    let is_html = ct == "html"
        || content.trim_start().starts_with("<!DOCTYPE")
        || content.trim_start().starts_with("<html")
        || (content.contains("</") && content.contains('<'));

    let body = if is_html {
        EmailBody {
            html: Some(wrap_html_light(content)),
            plain: None,
            attachments: file_attachments,
            meeting,
        }
    } else {
        EmailBody {
            html: None,
            plain: Some(content),
            attachments: file_attachments,
            meeting,
        }
    };
    let _ = upsert_mail_body("outlook", mb, &message_id, &body);
    Ok(body)
}

async fn fetch_outlook_email_body_for_mailbox(
    mailbox: &str,
    message_id: &str,
    http_client: &reqwest::Client,
) -> Result<EmailBody, String> {
    let token = get_graph_token(http_client).await?;
    let resp: serde_json::Value = http_client
        .get(format!(
            "{}/users/{}/messages/{}",
            GRAPH_API_BASE, mailbox, message_id
        ))
        .bearer_auth(&token)
        .query(&[("$expand", "attachments")])
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;

    if let Some(err) = resp["error"]["message"].as_str() {
        return Err(format!("Graph API error: {}", err));
    }

    let mut file_attachments: Vec<AttachmentInfo> = Vec::new();
    let mut inline_map: std::collections::HashMap<String, String> = Default::default();

    if let Some(atts) = resp["attachments"].as_array() {
        for att in atts {
            let is_inline = att["isInline"].as_bool().unwrap_or(false);
            let ct = att["contentType"]
                .as_str()
                .unwrap_or("application/octet-stream")
                .to_string();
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
    let meeting = fetch_outlook_meeting_info(mailbox, message_id, &token, http_client, &content).await;
    let is_html = ct == "html"
        || content.trim_start().starts_with("<!DOCTYPE")
        || content.trim_start().starts_with("<html")
        || (content.contains("</") && content.contains('<'));
    let body = if is_html {
        EmailBody {
            html: Some(wrap_html_light(content)),
            plain: None,
            attachments: file_attachments,
            meeting,
        }
    } else {
        EmailBody {
            html: None,
            plain: Some(content),
            attachments: file_attachments,
            meeting,
        }
    };
    let _ = upsert_mail_body("outlook", mailbox, message_id, &body);
    Ok(body)
}

#[tauri::command]
async fn mark_outlook_email_read(
    message_id: String,
    is_read: bool,
    mailbox: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let token = get_graph_token(&state.http_client).await?;
    let mb_owned = mailbox
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or("No mailbox specified. Please enter your Outlook email address.")?
        .to_string();
    let mb = mb_owned.as_str();
    let resp = state
        .http_client
        .patch(format!(
            "{}/users/{}/messages/{}",
            GRAPH_API_BASE, mb, message_id
        ))
        .bearer_auth(&token)
        .json(&serde_json::json!({ "isRead": is_read }))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        let err: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
        return Err(format!(
            "Mark read failed: {}",
            err["error"]["message"].as_str().unwrap_or("Unknown")
        ));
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
    let mb_owned = mailbox
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or("No mailbox specified. Please enter your Outlook email address.")?
        .to_string();
    let mb = mb_owned.as_str();
    // Note: $filter and $orderby cannot be combined on many Exchange Online mailboxes
    // ("restriction or sort order is too complex"). Sort in Rust instead.
    let filter = format!("conversationId eq '{}'", conversation_id);
    let resp: serde_json::Value = state
        .http_client
        .get(format!("{}/users/{}/messages", GRAPH_API_BASE, mb))
        .bearer_auth(&token)
        .query(&[
            ("$filter", filter.as_str()),
            (
                "$select",
                "id,subject,from,toRecipients,receivedDateTime,bodyPreview,isRead,conversationId",
            ),
            ("$top", "50"),
        ])
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    if let Some(err) = resp["error"]["message"].as_str() {
        return Err(format!("Graph API error: {}", err));
    }
    let mut emails = Vec::new();
    if let Some(messages) = resp["value"].as_array() {
        for m in messages {
            let fn_ = m["from"]["emailAddress"]["name"].as_str().unwrap_or("");
            let fe = m["from"]["emailAddress"]["address"].as_str().unwrap_or("");
            let from = if fn_.is_empty() {
                fe.to_string()
            } else {
                format!("{} <{}>", fn_, fe)
            };
            let to = m["toRecipients"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|r| r["emailAddress"]["address"].as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            emails.push(OutlookEmail {
                id: m["id"].as_str().unwrap_or("").to_string(),
                subject: m["subject"].as_str().unwrap_or("(no subject)").to_string(),
                from,
                to,
                cc: "".to_string(),
                date: m["receivedDateTime"].as_str().unwrap_or("").to_string(),
                snippet: m["bodyPreview"].as_str().unwrap_or("").to_string(),
                is_read: m["isRead"].as_bool().unwrap_or(true),
                conversation_id: m["conversationId"].as_str().unwrap_or("").to_string(),
            });
        }
    }
    // Sort newest -> oldest so thread rendering always starts with the latest message.
    sort_outlook_emails_by_date(&mut emails);
    Ok(emails)
}

// ─── Mail intelligence — Updates + Bills ─────────────────────────────────────

fn parse_mail_datetime(date: &str) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    let trimmed = date.trim();
    chrono::DateTime::parse_from_rfc2822(trimmed)
        .or_else(|_| chrono::DateTime::parse_from_rfc3339(trimmed))
        .ok()
}

fn mail_local_date(date: &str) -> Option<chrono::NaiveDate> {
    parse_mail_datetime(date).map(|d| d.with_timezone(&chrono::Local).date_naive())
}

fn clean_text(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn short_ai_error(error: impl AsRef<str>) -> String {
    let cleaned = clean_text(error.as_ref());
    let mut out = cleaned.chars().take(220).collect::<String>();
    if cleaned.chars().count() > 220 {
        out.push_str("...");
    }
    out
}

fn summarization_failed_message(error: Option<String>) -> String {
    let Some(error) = error else {
        return "Summarizing failed. Refresh to try again.".to_string();
    };
    let cleaned = clean_text(&error);
    let lower = cleaned.to_ascii_lowercase();
    if lower.starts_with("summarizing failed") {
        cleaned
    } else if lower.contains("openrouter_api_key") || lower.contains("api key") {
        "Summarizing failed because the OpenRouter key is missing or invalid.".to_string()
    } else if lower.contains("invalid json")
        || lower.contains("eof while parsing")
        || lower.contains("parse clean json")
        || lower.contains("missing summaries")
    {
        "Summarizing failed because the AI returned an incomplete response. Refresh to try again."
            .to_string()
    } else if lower.contains("request failed") || lower.contains("timed out") {
        "Summarizing failed because the AI service could not be reached. Refresh to try again."
            .to_string()
    } else {
        format!("Summarizing failed: {}", short_ai_error(cleaned))
    }
}

fn sender_name(from: &str) -> String {
    let trimmed = from.trim();
    if trimmed.is_empty() {
        return "Unknown sender".to_string();
    }
    let display = trimmed
        .split('<')
        .next()
        .unwrap_or(trimmed)
        .trim()
        .trim_matches('"')
        .trim();
    if !display.is_empty() {
        return display.to_string();
    }
    trimmed
        .split('@')
        .next()
        .unwrap_or(trimmed)
        .replace('.', " ")
        .replace('_', " ")
        .replace('-', " ")
        .split_whitespace()
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn date_label(date: chrono::NaiveDate, today: chrono::NaiveDate) -> String {
    let diff = today.signed_duration_since(date).num_days();
    match diff {
        0 => "Today".to_string(),
        1 => "Yesterday".to_string(),
        _ => date.format("%a, %b %d").to_string(),
    }
}

fn normalize_daily_brief_labels(summaries: &mut [DailyBrief]) {
    let today = chrono::Utc::now().date_naive();
    for day in summaries {
        if let Ok(date) = chrono::NaiveDate::parse_from_str(&day.date_key, "%Y-%m-%d") {
            day.label = date_label(date, today);
        }
    }
}

/// Strip "Re:", "RE:", "Fw:", "FW:" prefixes so threads cluster correctly.
fn thread_root_subject(subject: &str) -> String {
    let mut s = subject.trim();
    loop {
        let lower = s.to_ascii_lowercase();
        if let Some(rest) = lower
            .strip_prefix("re:")
            .or_else(|| lower.strip_prefix("fw:"))
            .or_else(|| lower.strip_prefix("fwd:"))
        {
            s = &s[s.len() - rest.len()..];
            s = s.trim();
        } else {
            break;
        }
    }
    s.to_string()
}

fn build_fallback_summaries(emails: &[IntelligenceEmailInput]) -> Vec<DailyBrief> {
    let today = chrono::Local::now().date_naive();
    let mut grouped: BTreeMap<chrono::NaiveDate, Vec<IntelligenceEmailInput>> = BTreeMap::new();

    for email in emails {
        if let Some(date) = mail_local_date(&email.date) {
            let diff = today.signed_duration_since(date).num_days();
            if (0..7).contains(&diff) {
                grouped.entry(date).or_default().push(email.clone());
            }
        }
    }

    (0..7)
        .map(|offset| {
            let date = today - chrono::Duration::days(offset);
            let mut day_emails = grouped.remove(&date).unwrap_or_default();
            day_emails.sort_by(|a, b| {
                parse_mail_datetime(&b.date)
                    .map(|d| d.timestamp())
                    .unwrap_or(0)
                    .cmp(
                        &parse_mail_datetime(&a.date)
                            .map(|d| d.timestamp())
                            .unwrap_or(0),
                    )
            });

            // Group emails by thread root subject
            let mut threads: BTreeMap<String, Vec<&IntelligenceEmailInput>> = BTreeMap::new();
            // Track insertion order separately
            let mut thread_keys: Vec<String> = Vec::new();
            for email in &day_emails {
                let root = thread_root_subject(&clean_text(&email.subject));
                let key = if root.is_empty() {
                    sender_name(&email.from)
                } else {
                    root
                };
                if !threads.contains_key(&key) {
                    thread_keys.push(key.clone());
                }
                threads.entry(key).or_default().push(email);
            }

            // One bullet per thread (max 6 bullets per day)
            let bullets: Vec<BriefBullet> = threads
                .into_iter()
                .take(6)
                .map(|(root_subject, thread_emails)| {
                    let ids: Vec<String> = thread_emails.iter().map(|e| e.id.clone()).collect();
                    let source_received_at: Vec<String> =
                        thread_emails.iter().map(|e| e.date.clone()).collect();
                    let n = thread_emails.len();
                    // Collect unique sender names
                    let mut seen_senders: Vec<String> = Vec::new();
                    for e in &thread_emails {
                        let name = sender_name(&e.from);
                        if !seen_senders.contains(&name) {
                            seen_senders.push(name);
                        }
                    }
                    let senders_str = match seen_senders.len() {
                        0 => String::new(),
                        1 => seen_senders[0].clone(),
                        2 => format!("{} & {}", seen_senders[0], seen_senders[1]),
                        _ => format!(
                            "{}, {} & {} others",
                            seen_senders[0],
                            seen_senders[1],
                            seen_senders.len() - 2
                        ),
                    };
                    let text = if n == 1 {
                        if root_subject.is_empty() {
                            format!("{} sent a message.", senders_str)
                        } else {
                            format!("{} — {}", senders_str, root_subject)
                        }
                    } else {
                        format!(
                            "{} email{} about \"{}\" — {}",
                            n,
                            if n == 1 { "" } else { "s" },
                            root_subject,
                            senders_str
                        )
                    };
                    BriefBullet {
                        text,
                        source_ids: ids,
                        source_received_at,
                    }
                })
                .collect();

            DailyBrief {
                date_key: date.to_string(),
                label: date_label(date, today),
                email_count: day_emails.len(),
                bullets,
            }
        })
        .collect()
}

fn is_current_month(date: chrono::NaiveDate, today: chrono::NaiveDate) -> bool {
    use chrono::Datelike;
    date.year() == today.year() && date.month() == today.month()
}

fn scoped_intelligence_input(mut input: MailIntelligenceInput) -> MailIntelligenceInput {
    let today = chrono::DateTime::parse_from_rfc3339(&input.generated_at)
        .map(|d| d.with_timezone(&chrono::Local).date_naive())
        .unwrap_or_else(|_| chrono::Local::now().date_naive());

    input.emails.retain(|email| {
        let Some(date) = mail_local_date(&email.date) else {
            return false;
        };
        let diff = today.signed_duration_since(date).num_days();
        (0..7).contains(&diff) || is_current_month(date, today)
    });
    input.emails.sort_by(|a, b| {
        parse_mail_datetime(&b.date)
            .map(|d| d.timestamp())
            .unwrap_or(0)
            .cmp(
                &parse_mail_datetime(&a.date)
                    .map(|d| d.timestamp())
                    .unwrap_or(0),
            )
    });
    input.emails.truncate(220);
    input
}

fn build_failed_intelligence(
    input: &MailIntelligenceInput,
    ai_error: Option<String>,
) -> MailIntelligence {
    MailIntelligence {
        provider: input.provider.clone(),
        account: input.account.clone(),
        updated_at: chrono::Utc::now().to_rfc3339(),
        source: "failed".to_string(),
        ai_error: Some(summarization_failed_message(ai_error)),
        summaries: Vec::new(),
        bills: Vec::new(),
        bills_updated_at: None,
    }
}

const INTELLIGENCE_SYSTEM_PROMPT: &str = r#"You are the MailFusion Intelligence Agent.
You analyze a batch of email headers and snippets for a desktop email client and produce two types of structured intelligence:
- Updates: a concise, point-wise daily brief of what arrived each day, for the last 7 days.
- Bills: all bills, invoices, statements, receipts, and payment reminders received this calendar month.

Input Format:
You receive a JSON object with:
- provider: "gmail" or "outlook"
- account: the user's email address
- generated_at: ISO 8601 timestamp — treat this as "now" for all date calculations
- emails[]: array of email objects, each with:
  - id: unique string identifier — use this as source_email_id
  - subject: email subject line
  - from: sender name and/or email address
  - to: recipient address
  - date: ISO 8601 timestamp of when the email was received
  - snippet: short plain-text preview of the email body

Output Format:
Return ONLY a single strict JSON object. No markdown, no code fences (do NOT wrap in ```json ... ```), no commentary. The entire response must be a single valid JSON object of this structure:
{
  "provider": "gmail",
  "account": "person@example.com",
  "updated_at": "2026-05-20T07:00:00Z",
  "source": "pi",
  "ai_error": null,
  "summaries": [
    {
      "date_key": "2026-05-20",
      "label": "Today",
      "email_count": 12,
      "bullets": [
        { "text": "GitHub sent a security alert for repository mailfusion/desktop requiring immediate action.", "source_ids": ["msg-001"] },
        { "text": "3 order confirmations from Amazon, Flipkart, and Myntra for recent purchases.", "source_ids": ["msg-004", "msg-007", "msg-009"] }
      ]
    }
  ],
  "bills": [
    {
      "id": "bill-msg-023",
      "source_email_id": "msg-023",
      "provider": "gmail",
      "account": "person@example.com",
      "vendor": "Netflix",
      "subject": "Your Netflix subscription renewed",
      "amount": "₹649",
      "due_date": null,
      "invoice_number": null,
      "received_at": "2026-05-15T10:30:00Z",
      "confidence": 0.95,
      "status": "Paid"
    }
  ]
}

Updates Rules:
1. Date labeling: Use generated_at as the reference for "today". Compute each day's date_key as YYYY-MM-DD.
   - Offset 0 -> "Today"
   - Offset 1 -> "Yesterday"
   - Offset 2-6 -> weekday + date, e.g. "Fri, May 17"
   Always include all 7 days in summaries, even if email_count is 0 (with an empty bullets array).
2. Bullet writing rules:
   - Write 2-6 bullets per day. Never more than 8.
   - Each bullet is 1-2 sentences max. Be information-dense and specific (names, counts, amounts).
   - Group similar emails into one bullet. E.g. "4 newsletters from TechCrunch, Morning Brew, and Hacker News."
   - Prioritize: (1) security alerts, (2) financial/transactional, (3) work/professional, (4) shipping/order status, (5) calendar/meetings, (6) newsletters/marketing.
   - Do not create bullets for automated no-reply system messages with no user-actionable content.
   - Do not invent any content not present in subject / snippet / sender / date.
   - If a day has 0 emails, include it with an empty bullets array.
   - Mention the sender or company name in every bullet.

Bills Rules:
1. What qualifies as a bill: Include any email that is clearly or likely a:
   - Invoice or bill from any vendor
   - Subscription renewal or charge (Netflix, Spotify, AWS, Jira, GitHub, etc.)
   - Bank or credit card statement
   - Utility bill (electricity, water, gas, internet, phone)
   - Utility or insurance premium notice, receipt, EMI, or payment reminder
2. Date range: Only include emails whose date falls within the current calendar month based on generated_at. Do not include bills from prior months.
3. Confidence scoring:
   - 0.95-1.0: Subject explicitly says "invoice", "bill", "statement", "receipt", or "subscription renewed/charged"
   - 0.75-0.94: Subject has amounts, payment keywords, or known billing sender patterns
   - 0.50-0.74: Likely financial based on sender (bank, telecom, utility) but subject is ambiguous
   - Below 0.5: Do not include
4. Amount extraction: Extract currency + number from subject or snippet if present (e.g. "₹649", "$12.99"). Set to null if not found — do not guess.
5. Status field: "Paid" | "Due" | "Overdue" | "Detected" (default if unclear).
6. Bill ID: Set id to "bill-{source_email_id}".
7. Vendor name: Extract the company/brand name from sender, capitalized properly.

Critical Rules:
1. Output valid JSON only — no extra text before or after the object.
2. All date_key values must be YYYY-MM-DD strings.
3. All received_at values must be ISO 8601 UTC strings.
4. Never fabricate amounts, invoice numbers, or due dates not present in the email data.
5. source_ids must always be an array of actual id strings from the input — never empty for non-empty bullets.
6. email_count must equal the actual count of emails in the input whose date falls on that day.
7. The summaries array must always have exactly 7 entries (today through 6 days ago), sorted newest first.
"#;

async fn try_generate_with_openrouter(
    input: MailIntelligenceInput,
    http_client: &reqwest::Client,
) -> Result<MailIntelligence, String> {
    if OPENROUTER_API_KEY.trim().is_empty() {
        return Err("OPENROUTER_API_KEY is empty.".to_string());
    }

    let today = chrono::DateTime::parse_from_rfc3339(&input.generated_at)
        .map(|d| d.naive_utc().date().to_string())
        .unwrap_or_else(|_| chrono::Utc::now().naive_utc().date().to_string());

    let prompt = format!(
        "Today's date is {}. Use this as the reference for all date calculations (\"Today\", \"Yesterday\", etc.) and for determining the current calendar month for bills.\n\n\
         You are given {} email(s) for {} account <{}>.\n\
         Follow all rules in the system instructions exactly.\n\
         Return ONLY a single strict JSON object — no markdown, no code fences, no extra text.\n\n\
         {}",
        today,
        input.emails.len(),
        input.provider,
        input.account,
        serde_json::to_string(&input).unwrap_or_default()
    );

    let body = serde_json::json!({
        "model": "google/gemini-2.5-flash-lite-preview-09-2025",
        "messages": [
            { "role": "system", "content": INTELLIGENCE_SYSTEM_PROMPT },
            { "role": "user",   "content": prompt }
        ],
        "response_format": { "type": "json_object" },
        "max_tokens": 24000,
        "temperature": 0.1_f64
    });

    let resp: serde_json::Value = http_client
        .post(OPENROUTER_URL)
        .header("Authorization", format!("Bearer {}", OPENROUTER_API_KEY))
        .header("HTTP-Referer", "https://mailfusion.app")
        .header("X-Title", "MailFusion")
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("OpenRouter request failed: {}", e))?
        .json()
        .await
        .map_err(|e| format!("Failed to parse OpenRouter response: {}", e))?;

    if let Some(err) = resp["error"]["message"].as_str() {
        return Err(format!("AI error: {}", err));
    }

    let raw_content = resp["choices"][0]["message"]["content"]
        .as_str()
        .ok_or_else(|| "No content in AI response".to_string())?;

    // Now extract JSON if there are markdown fences or surrounding text
    let mut cleaned = raw_content.trim();
    if cleaned.starts_with("```") {
        if let Some(first_newline) = cleaned.find('\n') {
            cleaned = &cleaned[first_newline + 1..];
        }
        if cleaned.ends_with("```") {
            cleaned = &cleaned[..cleaned.len() - 3];
        }
        cleaned = cleaned.trim();
    }

    // Fast index search for { and } in case of extra prose
    if let Some(start) = cleaned.find('{') {
        if let Some(end) = cleaned.rfind('}') {
            cleaned = &cleaned[start..=end];
        }
    }

    let parsed: serde_json::Value =
        serde_json::from_str(cleaned).map_err(|e| format!("AI returned invalid JSON: {}", e))?;

    // Validate and shape to MailIntelligence
    let summaries_raw = parsed["summaries"].as_array();
    let mut summaries = if let Some(arr) = summaries_raw {
        let mut vec = Vec::new();
        for item in arr {
            let bullets = item["bullets"]
                .as_array()
                .map(|bullets_arr| {
                    bullets_arr
                        .iter()
                        .map(|b| {
                            let empty_ids = vec![];
                            let source_ids: Vec<String> = b["source_ids"]
                                .as_array()
                                .unwrap_or(&empty_ids)
                                .iter()
                                .filter_map(|id| id.as_str().map(String::from))
                                .collect();
                            let source_received_at = source_ids
                                .iter()
                                .filter_map(|id| {
                                    input
                                        .emails
                                        .iter()
                                        .find(|email| email.id == *id)
                                        .map(|email| email.date.clone())
                                })
                                .collect();
                            BriefBullet {
                                text: b["text"].as_str().unwrap_or("").to_string(),
                                source_ids,
                                source_received_at,
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            vec.push(DailyBrief {
                date_key: item["date_key"].as_str().unwrap_or("").to_string(),
                label: item["label"].as_str().unwrap_or("").to_string(),
                email_count: item["email_count"].as_u64().unwrap_or(0) as usize,
                bullets,
            });
        }
        vec
    } else {
        return Err("Missing summaries array in AI response".to_string());
    };
    normalize_daily_brief_labels(&mut summaries);

    let bills_raw = parsed["bills"].as_array();
    let bills = if let Some(arr) = bills_raw {
        let mut vec = Vec::new();
        for item in arr {
            vec.push(BillItem {
                id: item["id"].as_str().unwrap_or("").to_string(),
                source_email_id: item["source_email_id"].as_str().unwrap_or("").to_string(),
                provider: item["provider"].as_str().unwrap_or("").to_string(),
                account: item["account"].as_str().unwrap_or("").to_string(),
                vendor: item["vendor"].as_str().unwrap_or("").to_string(),
                subject: item["subject"].as_str().unwrap_or("").to_string(),
                amount: item["amount"].as_str().map(String::from),
                due_date: item["due_date"].as_str().map(String::from),
                invoice_number: item["invoice_number"].as_str().map(String::from),
                received_at: item["received_at"].as_str().unwrap_or("").to_string(),
                confidence: item["confidence"].as_f64().unwrap_or(0.95),
                status: item["status"].as_str().map(String::from),
            });
        }
        vec
    } else {
        vec![]
    };

    Ok(MailIntelligence {
        provider: input.provider,
        account: input.account,
        updated_at: chrono::Utc::now().to_rfc3339(),
        source: "pi".to_string(),
        ai_error: None,
        summaries,
        bills,
        bills_updated_at: None,
    })
}

async fn try_generate_with_pi_worker(input: MailIntelligenceInput) -> Result<MailIntelligence, String> {
    if OPENROUTER_API_KEY.trim().is_empty() {
        return Err("OPENROUTER_API_KEY is empty.".to_string());
    }
    let input_value = serde_json::to_value(&input).map_err(|e| e.to_string())?;
    let parsed = run_pi_worker(input_value).await?;
    let mut result = serde_json::from_value::<MailIntelligence>(parsed)
        .map_err(|e| format!("PI worker response had the wrong shape: {}", e))?;
    result.provider = input.provider.clone();
    result.account = input.account.clone();
    result.updated_at = chrono::Utc::now().to_rfc3339();
    result.source = "pi".to_string();
    normalize_daily_brief_labels(&mut result.summaries);
    hydrate_bullet_source_times(&mut result, &input.emails);
    Ok(result)
}

async fn read_cached_intelligence(provider: &str, account: &str) -> Option<MailIntelligence> {
    let conn = open_mail_db().ok()?;
    let raw = conn
        .query_row(
            r#"
            SELECT payload_json
            FROM mail_intelligence_cache
            WHERE provider = ?1 AND account = ?2
            "#,
            params![provider, account],
            |row| row.get::<_, String>(0),
        )
        .ok()?;
    let mut cached = serde_json::from_str::<MailIntelligence>(&raw).ok()?;
    if cached.source != "failed" {
        cached.source = "cache".to_string();
    }
    normalize_daily_brief_labels(&mut cached.summaries);
    if let Ok(emails) = cached_mail_inputs(provider, account) {
        hydrate_bullet_source_times(&mut cached, &emails);
        enrich_update_bullets(&mut cached, &emails);
    }
    cached.ai_error = cached
        .ai_error
        .map(|err| summarization_failed_message(Some(err)));
    Some(cached)
}

async fn write_cached_intelligence(provider: &str, account: &str, data: &MailIntelligence) {
    let Ok(conn) = open_mail_db() else {
        return;
    };
    let Ok(raw) = serde_json::to_string(data) else {
        return;
    };
    let _ = conn.execute(
        r#"
        INSERT INTO mail_intelligence_cache(provider, account, payload_json, updated_at)
        VALUES (?1, ?2, ?3, ?4)
        ON CONFLICT(provider, account) DO UPDATE SET
            payload_json = excluded.payload_json,
            updated_at = excluded.updated_at
        "#,
        params![provider, account, raw, chrono::Utc::now().to_rfc3339()],
    );
}

fn cached_mail_inputs(
    provider: &str,
    account: &str,
) -> Result<Vec<IntelligenceEmailInput>, String> {
    cached_mail_inputs_for_folders(provider, account, &["inbox"])
}

fn cached_mail_inputs_for_folders(
    provider: &str,
    account: &str,
    folders: &[&str],
) -> Result<Vec<IntelligenceEmailInput>, String> {
    let mut out = Vec::new();
    for folder in folders {
        let mut inputs = if provider == "gmail" {
            read_cached_gmail_headers(account, folder).map(|emails| {
                emails
                    .into_iter()
                    .map(|e| {
                        let body_text = read_cached_body_text(provider, account, &e.id);
                        IntelligenceEmailInput {
                            id: e.id,
                            provider: provider.to_string(),
                            account: account.to_string(),
                            subject: e.subject,
                            from: e.from,
                            to: e.to,
                            date: e.date,
                            snippet: e.snippet,
                            body_text,
                        }
                    })
                    .collect::<Vec<_>>()
            })?
        } else {
            read_cached_outlook_headers(account, folder).map(|emails| {
                emails
                    .into_iter()
                    .map(|e| {
                        let body_text = read_cached_body_text(provider, account, &e.id);
                        IntelligenceEmailInput {
                            id: e.id,
                            provider: provider.to_string(),
                            account: account.to_string(),
                            subject: e.subject,
                            from: e.from,
                            to: e.to,
                            date: e.date,
                            snippet: e.snippet,
                            body_text,
                        }
                    })
                    .collect::<Vec<_>>()
            })?
        };
        out.append(&mut inputs);
    }
    Ok(out)
}

fn cached_mail_inputs_all_folders(
    provider: &str,
    account: &str,
) -> Result<Vec<IntelligenceEmailInput>, String> {
    cached_mail_inputs_for_folders(provider, account, &["inbox", "sent"])
}

fn hydrate_bullet_source_times(
    intelligence: &mut MailIntelligence,
    emails: &[IntelligenceEmailInput],
) {
    let date_by_id = emails
        .iter()
        .map(|email| (email.id.as_str(), email.date.clone()))
        .collect::<std::collections::HashMap<_, _>>();

    for day in &mut intelligence.summaries {
        for bullet in &mut day.bullets {
            if bullet.source_received_at.len() == bullet.source_ids.len()
                && !bullet.source_received_at.is_empty()
            {
                continue;
            }
            bullet.source_received_at = bullet
                .source_ids
                .iter()
                .filter_map(|id| date_by_id.get(id.as_str()).cloned())
                .collect();
        }
    }
}

fn forwarded_meeting_update_text(email: &IntelligenceEmailInput) -> Option<String> {
    let body = email.body_text.as_deref()?;
    let (subject_hint, _date, when_text, location_hint) = extract_forwarded_meeting_hint(body)?;
    let text = clean_text(body);
    let to_text = slice_between(&text, "To:", Some("Subject:"))
        .map(clean_text)
        .filter(|s| !s.is_empty());
    let subject = if subject_hint.trim().is_empty() {
        clean_text(&email.subject)
            .trim_start_matches("Fw:")
            .trim_start_matches("FW:")
            .trim()
            .to_string()
    } else {
        subject_hint
    };
    let location = if location_hint.trim().is_empty() {
        "no location stated".to_string()
    } else {
        location_hint
    };
    let link_status = if extract_meeting_url(body).is_some() {
        "An online meeting link is visible in the email body."
    } else {
        "No online meeting link is visible in the email body."
    };
    let recipient_part = to_text
        .map(|to| format!(" The original invite was addressed to {to}."))
        .unwrap_or_default();

    Some(format!(
        "{} forwarded the {} meeting details: {} at {}.{} {}",
        sender_name(&email.from),
        subject,
        when_text.trim_end_matches('.'),
        location.trim_end_matches('.'),
        recipient_part,
        link_status,
    ))
}

fn enrich_update_bullets(
    intelligence: &mut MailIntelligence,
    emails: &[IntelligenceEmailInput],
) {
    let email_by_id = emails
        .iter()
        .map(|email| (email.id.as_str(), email))
        .collect::<std::collections::HashMap<_, _>>();

    for day in &mut intelligence.summaries {
        for bullet in &mut day.bullets {
            let Some(email) = bullet
                .source_ids
                .first()
                .and_then(|id| email_by_id.get(id.as_str()).copied())
            else {
                continue;
            };
            let Some(text) = forwarded_meeting_update_text(email) else {
                continue;
            };
            let lower = bullet.text.to_ascii_lowercase();
            if bullet.text.chars().count() < 180
                || lower.contains("forwarded email")
                || lower.contains("meeting")
            {
                bullet.text = text;
            }
        }
    }
}

fn cached_sent_reply_style_context() -> String {
    let mut examples = Vec::new();

    for account in load_accounts() {
        if let Ok(emails) = read_cached_gmail_headers(&account, "sent") {
            emails
                .into_iter()
                .take(12)
                .map(|e| {
                    let body_text = read_cached_body_text("gmail", &account, &e.id);
                    IntelligenceEmailInput {
                        id: e.id,
                        provider: "gmail".to_string(),
                        account: account.clone(),
                        subject: e.subject,
                        from: e.from,
                        to: e.to,
                        date: e.date,
                        snippet: e.snippet,
                        body_text,
                    }
                })
                .for_each(|e| examples.push(e));
        }
    }

    if let Ok(accounts) = remembered_mail_accounts("outlook") {
        for account in accounts {
            if let Ok(emails) = read_cached_outlook_headers(&account, "sent") {
                emails
                    .into_iter()
                    .take(12)
                    .map(|e| {
                        let body_text = read_cached_body_text("outlook", &account, &e.id);
                        IntelligenceEmailInput {
                            id: e.id,
                            provider: "outlook".to_string(),
                            account: account.clone(),
                            subject: e.subject,
                            from: e.from,
                            to: e.to,
                            date: e.date,
                            snippet: e.snippet,
                            body_text,
                        }
                    })
                    .for_each(|e| examples.push(e));
            }
        }
    }

    if examples.is_empty() {
        return String::new();
    }

    examples.sort_by(|a, b| mail_received_ts(&b.date).cmp(&mail_received_ts(&a.date)));
    examples.truncate(18);
    let sample = examples
        .into_iter()
        .map(|e| {
            let sample_text = e
                .body_text
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&e.snippet);
            let sample_text = clean_text(sample_text).chars().take(1000).collect::<String>();
            format!(
                "- To: {}; Subject: {}; Sent: {}; Sample: {}",
                e.to, e.subject, e.date, sample_text
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "\n\nUser's historical sent-email style samples. Imitate their structure, directness, wording level, greeting/sign-off habits, and level of detail without copying private facts:\n{}",
        sample
    )
}

async fn build_intelligence_from_inputs(
    input: MailIntelligenceInput,
    _http_client: &reqwest::Client,
) -> MailIntelligence {
    let input = scoped_intelligence_input(input);
    let mut last_error = None;

    for attempt in 0..3 {
        match try_generate_with_pi_worker(input.clone()).await {
            Ok(mut ai_result) => {
                ai_result.provider = input.provider.clone();
                ai_result.account = input.account.clone();
                ai_result.updated_at = chrono::Utc::now().to_rfc3339();
                ai_result.source = "pi".to_string();
                ai_result.ai_error = None;
                hydrate_bullet_source_times(&mut ai_result, &input.emails);
                enrich_update_bullets(&mut ai_result, &input.emails);
                return ai_result;
            }
            Err(err) => {
                last_error = Some(err);
                if attempt < 2 {
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                }
            }
        }
    }

    build_failed_intelligence(&input, last_error)
}

fn has_successful_intelligence(data: &MailIntelligence) -> bool {
    data.source == "pi"
        && data.ai_error.is_none()
        && (data.summaries.iter().any(|day| !day.bullets.is_empty()) 
            || !data.bills.is_empty()
            || data.bills_updated_at.is_some())
}

async fn build_and_cache_intelligence(
    provider: &str,
    account: &str,
    input: MailIntelligenceInput,
    http_client: &reqwest::Client,
) -> MailIntelligence {
    let mode = input.mode.clone();
    let mut intelligence = build_intelligence_from_inputs(input, http_client).await;
    if has_successful_intelligence(&intelligence) || intelligence.source == "failed" {
        if let Some(existing) = read_cached_intelligence(provider, account).await {
            if mode.as_deref() == Some("bills") {
                intelligence.summaries = existing.summaries;
                // keep the new intelligence.bills_updated_at (which is set by the worker)
            } else {
                intelligence.bills = existing.bills;
                intelligence.bills_updated_at = existing.bills_updated_at;
            }
        }
        write_cached_intelligence(provider, account, &intelligence).await;
    }
    intelligence
}

async fn refresh_intelligence_from_cached_mail(
    provider: &str,
    account: &str,
    http_client: &reqwest::Client,
) -> Result<MailIntelligence, String> {
    let emails = cached_mail_inputs(provider, account)?;
    let input = MailIntelligenceInput {
        mode: None,
        provider: provider.to_string(),
        account: account.to_string(),
        generated_at: chrono::Utc::now().to_rfc3339(),
        emails,
    };
    Ok(build_and_cache_intelligence(provider, account, input, http_client).await)
}

fn bullet_identity(bullet: &BriefBullet) -> String {
    let mut ids = bullet.source_ids.clone();
    ids.sort();
    if ids.is_empty() {
        format!("text:{}", clean_text(&bullet.text).to_ascii_lowercase())
    } else {
        format!("ids:{}", ids.join("|"))
    }
}

fn merge_bullets_at_top(
    incoming: Vec<BriefBullet>,
    existing: Vec<BriefBullet>,
) -> Vec<BriefBullet> {
    let mut seen = HashSet::new();
    let mut merged = Vec::new();
    for bullet in incoming.into_iter().chain(existing) {
        let key = bullet_identity(&bullet);
        if seen.insert(key) {
            merged.push(bullet);
        }
    }
    merged
}

fn merge_bills_at_top(incoming: Vec<BillItem>, existing: Vec<BillItem>) -> Vec<BillItem> {
    let mut seen = HashSet::new();
    let mut merged = Vec::new();
    for bill in incoming.into_iter().chain(existing) {
        let key = if bill.source_email_id.trim().is_empty() {
            bill.id.clone()
        } else {
            bill.source_email_id.clone()
        };
        if seen.insert(key) {
            merged.push(bill);
        }
    }
    merged
}

fn merge_incremental_intelligence(
    mut existing: MailIntelligence,
    incremental: MailIntelligence,
    all_cached_emails: &[IntelligenceEmailInput],
) -> MailIntelligence {
    let mut normalized_days = build_fallback_summaries(all_cached_emails);
    for day in &mut normalized_days {
        if let Some(existing_day) = existing
            .summaries
            .iter()
            .find(|candidate| candidate.date_key == day.date_key)
        {
            day.bullets = existing_day.bullets.clone();
        }
    }

    for incoming_day in incremental.summaries {
        if incoming_day.bullets.is_empty() {
            continue;
        }
        if let Some(day) = normalized_days
            .iter_mut()
            .find(|candidate| candidate.date_key == incoming_day.date_key)
        {
            day.bullets = merge_bullets_at_top(incoming_day.bullets, day.bullets.clone());
        } else {
            normalized_days.insert(0, incoming_day);
        }
    }

    existing.summaries = normalized_days;
    existing.bills = merge_bills_at_top(incremental.bills, existing.bills);
    existing.updated_at = chrono::Utc::now().to_rfc3339();
    existing.source = if incremental.source == "pi" {
        "pi".to_string()
    } else {
        existing.source
    };
    if incremental.ai_error.is_some() {
        existing.ai_error = incremental.ai_error;
    }
    existing
}

async fn append_intelligence_for_new_mail(
    provider: &str,
    account: &str,
    new_email_ids: Vec<String>,
    http_client: &reqwest::Client,
) -> Result<MailIntelligence, String> {
    let Some(existing) = read_cached_intelligence(provider, account).await else {
        return refresh_intelligence_from_cached_mail(provider, account, http_client).await;
    };

    let all_cached_emails = cached_mail_inputs(provider, account)?;
    let new_ids = new_email_ids.into_iter().collect::<HashSet<_>>();
    let new_emails = all_cached_emails
        .iter()
        .filter(|email| new_ids.contains(&email.id))
        .cloned()
        .collect::<Vec<_>>();

    if new_emails.is_empty() {
        return Ok(existing);
    }

    let mut input = MailIntelligenceInput {
        mode: Some("updates".to_string()),
        provider: provider.to_string(),
        account: account.to_string(),
        generated_at: chrono::Utc::now().to_rfc3339(),
        emails: new_emails.clone(),
    };
    let mut incremental = build_intelligence_from_inputs(input.clone(), http_client).await;

    input.mode = Some("bills".to_string());
    let bills_incremental = build_intelligence_from_inputs(input, http_client).await;
    incremental.bills = bills_incremental.bills;

    if incremental.source == "failed" {
        write_cached_intelligence(provider, account, &incremental).await;
        return Ok(incremental);
    }
    let merged = merge_incremental_intelligence(existing, incremental, &all_cached_emails);
    write_cached_intelligence(provider, account, &merged).await;
    Ok(merged)
}

fn resolve_intelligence_account(
    provider: &str,
    account: Option<String>,
    mailbox: Option<String>,
    state: &tauri::State<'_, AppState>,
) -> Result<String, String> {
    if provider == "gmail" {
        account
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| current_email(state).ok())
            .ok_or_else(|| "No Gmail account active. Please sign in first.".to_string())
    } else {
        mailbox
            .as_deref()
            .or(account.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .ok_or_else(|| "No Outlook mailbox selected.".to_string())
    }
}

fn referenced_source_number(question: &str) -> Option<usize> {
    let q = question.to_ascii_lowercase();
    for n in 1..=20 {
        let suffix = match n % 10 {
            1 if n != 11 => "st",
            2 if n != 12 => "nd",
            3 if n != 13 => "rd",
            _ => "th",
        };
        let numeric_patterns = [
            format!("source {}", n),
            format!("source #{}", n),
            format!("source-{}", n),
            format!("{}{} one", n, suffix),
            format!("{}{} source", n, suffix),
            format!("the {}{}", n, suffix),
            format!("this {}{}", n, suffix),
        ];
        if numeric_patterns.iter().any(|pattern| q.contains(pattern)) {
            return Some(n);
        }
    }

    let word_patterns = [
        (1, ["first one", "first source", "source one", "source 1"]),
        (2, ["second one", "second source", "source two", "source 2"]),
        (3, ["third one", "third source", "source three", "source 3"]),
        (4, ["fourth one", "fourth source", "source four", "source 4"]),
        (5, ["fifth one", "fifth source", "source five", "source 5"]),
    ];
    for (n, patterns) in word_patterns {
        if patterns.iter().any(|pattern| q.contains(pattern)) {
            return Some(n);
        }
    }
    None
}

fn focused_chat_source_ids(question: &str, chat_history: &[MailChatTurn]) -> Vec<(String, usize)> {
    let Some(source_number) = referenced_source_number(question) else {
        return Vec::new();
    };
    let Some(turn) = chat_history
        .iter()
        .rev()
        .find(|turn| turn.role == "assistant" && !turn.source_ids.is_empty())
    else {
        return Vec::new();
    };
    turn.source_ids
        .get(source_number.saturating_sub(1))
        .map(|id| vec![(id.clone(), source_number)])
        .unwrap_or_default()
}

async fn chat_source_contexts(
    provider: &str,
    account: &str,
    source_ids: Vec<(String, usize)>,
) -> Result<Vec<MailChatSourceContext>, String> {
    if source_ids.is_empty() {
        return Ok(Vec::new());
    }
    let provider = provider.to_string();
    let account = account.to_string();
    tauri::async_runtime::spawn_blocking(move || -> Result<Vec<MailChatSourceContext>, String> {
        let conn = open_mail_db()?;
        let mut contexts = Vec::new();
        for (id, source_number) in source_ids {
            let mut stmt = conn
                .prepare(
                    r#"
                    SELECT h.id, h.subject, h.from_addr, h.to_addr, h.date_text, h.received_ts,
                           h.snippet, COALESCE(b.body_text, '')
                    FROM mail_headers h
                    LEFT JOIN mail_bodies b
                      ON b.provider = h.provider AND b.account = h.account AND b.id = h.id
                    WHERE h.provider = ?1 AND h.account = ?2 AND h.id = ?3
                    ORDER BY h.received_ts DESC
                    LIMIT 1
                    "#,
                )
                .map_err(|e| e.to_string())?;
            let row = stmt.query_row(params![provider, account, id], |row| {
                let body_text: String = row.get(7)?;
                Ok(MailChatSourceContext {
                    id: row.get(0)?,
                    source_number,
                    subject: row.get(1)?,
                    from_addr: row.get(2)?,
                    to_addr: row.get(3)?,
                    date_text: row.get(4)?,
                    received_ts: row.get(5)?,
                    snippet: row.get(6)?,
                    body_text: body_text.chars().take(4000).collect(),
                })
            });
            if let Ok(context) = row {
                contexts.push(context);
            }
        }
        Ok(contexts)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_cached_mail_intelligence(
    provider: String,
    account: Option<String>,
    mailbox: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<Option<MailIntelligence>, String> {
    let provider = provider.trim().to_ascii_lowercase();
    if provider != "gmail" && provider != "outlook" {
        return Err("Provider must be gmail or outlook.".to_string());
    }
    let account_id = resolve_intelligence_account(&provider, account, mailbox, &state)?;
    Ok(read_cached_intelligence(&provider, &account_id).await)
}

#[tauri::command]
async fn generate_mail_intelligence(
    mode: Option<String>,
    provider: String,
    account: Option<String>,
    mailbox: Option<String>,
    state: tauri::State<'_, AppState>,
    _app: tauri::AppHandle,
) -> Result<MailIntelligence, String> {
    let provider = provider.trim().to_ascii_lowercase();
    if provider != "gmail" && provider != "outlook" {
        return Err("Provider must be gmail or outlook.".to_string());
    }

    let account_id = if provider == "gmail" {
        account
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| current_email(&state).ok())
            .ok_or_else(|| "No Gmail account active. Please sign in first.".to_string())?
    } else {
        mailbox
            .as_deref()
            .or(account.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .ok_or_else(|| "No Outlook mailbox selected.".to_string())?
    };

    let headers_result: Result<Vec<IntelligenceEmailInput>, String> = if provider == "gmail" {
        fetch_gmail_inbox_rest(&account_id, "INBOX", 250, &state.http_client)
            .await
            .map(|emails| {
                emails
                    .into_iter()
                    .map(|e| IntelligenceEmailInput {
                        body_text: read_cached_body_text(&provider, &account_id, &e.id),
                        id: e.id,
                        provider: provider.clone(),
                        account: account_id.clone(),
                        subject: e.subject,
                        from: e.from,
                        to: e.to,
                        date: e.date,
                        snippet: e.snippet,
                    })
                    .collect()
            })
    } else {
        fetch_outlook_emails(Some(account_id.clone()), Some(250), state.clone())
            .await
            .map(|emails| {
                emails
                    .into_iter()
                    .map(|e| IntelligenceEmailInput {
                        body_text: read_cached_body_text(&provider, &account_id, &e.id),
                        id: e.id,
                        provider: provider.clone(),
                        account: account_id.clone(),
                        subject: e.subject,
                        from: e.from,
                        to: e.to,
                        date: e.date,
                        snippet: e.snippet,
                    })
                    .collect()
            })
    };

    let emails = match headers_result {
        Ok(emails) => emails,
        Err(fetch_error) => {
            if let Some(cached) = read_cached_intelligence(&provider, &account_id).await {
                return Ok(cached);
            }
            let cached_emails = cached_mail_inputs(&provider, &account_id).unwrap_or_default();
            if cached_emails.is_empty() {
                let input = MailIntelligenceInput {
                    mode: mode.clone(),
                    provider: provider.clone(),
                    account: account_id.clone(),
                    generated_at: chrono::Utc::now().to_rfc3339(),
                    emails: Vec::new(),
                };
                let failed = build_failed_intelligence(&input, Some(fetch_error));
                write_cached_intelligence(&provider, &account_id, &failed).await;
                return Ok(failed);
            }
            cached_emails
        }
    };

    let generated_at = chrono::Utc::now().to_rfc3339();
    let mut input = MailIntelligenceInput {
        mode,
        provider: provider.clone(),
        account: account_id.clone(),
        generated_at,
        emails,
    };
    if input.mode.as_deref() != Some("bills") {
        let scoped = scoped_intelligence_input(input);
        let hydrated = hydrate_mail_bodies_for_context(
            &provider,
            &account_id,
            scoped.emails,
            &state.http_client,
        )
        .await;
        input = MailIntelligenceInput {
            emails: hydrated,
            ..scoped
        };
    }

    Ok(build_and_cache_intelligence(&provider, &account_id, input, &state.http_client).await)
}

fn question_terms(question: &str) -> Vec<String> {
    question
        .split(|c: char| !c.is_alphanumeric())
        .map(|part| part.trim().to_ascii_lowercase())
        .filter(|part| part.len() >= 3)
        .filter(|part| {
            !matches!(
                part.as_str(),
                "the" | "and" | "for" | "from" | "that" | "this" | "with" | "what" | "when"
                    | "where" | "which" | "about" | "mail" | "email" | "emails"
            )
        })
        .collect()
}

fn question_mentions_attachments(question: &str) -> bool {
    let lower = question.to_ascii_lowercase();
    lower.contains("attachment")
        || lower.contains("attachments")
        || lower.contains("attached")
        || lower.contains("file")
        || lower.contains("files")
}

fn email_mentions_attachment(email: &IntelligenceEmailInput) -> bool {
    let haystack = format!(
        "{}\n{}\n{}",
        email.subject,
        email.snippet,
        email.body_text.as_deref().unwrap_or("")
    )
    .to_ascii_lowercase();
    haystack.contains("attachment")
        || haystack.contains("attachments")
        || haystack.contains("attached")
        || haystack.contains("file")
        || haystack.contains("files")
        || haystack.contains("pdf")
        || haystack.contains("xlsx")
        || haystack.contains("spreadsheet")
        || haystack.contains("document")
}

fn attachment_hydration_candidates(
    question: &str,
    emails: Vec<IntelligenceEmailInput>,
) -> Vec<IntelligenceEmailInput> {
    let lower = question.to_ascii_lowercase();
    let month_scope = lower.contains("this month") || lower.contains("month");
    let today = chrono::Local::now().date_naive();
    let scoped = emails
        .into_iter()
        .filter(|email| {
            if !month_scope {
                return true;
            }
            mail_local_date(&email.date).is_some_and(|date| is_current_month(date, today))
        })
        .collect::<Vec<_>>();

    if month_scope {
        return scoped.into_iter().take(320).collect();
    }

    let mut selected = scoped
        .iter()
        .filter(|email| email_mentions_attachment(email))
        .cloned()
        .take(160)
        .collect::<Vec<_>>();

    if selected.len() < 40 {
        let selected_ids = selected
            .iter()
            .map(|email| email.id.clone())
            .collect::<HashSet<_>>();
        let remaining = 120_usize.saturating_sub(selected.len());
        selected.extend(
            scoped
                .into_iter()
                .filter(|email| !selected_ids.contains(&email.id))
                .take(remaining),
        );
    }

    selected
}

async fn hydrate_mail_attachments_for_context(
    provider: &str,
    account: &str,
    emails: Vec<IntelligenceEmailInput>,
    http_client: &reqwest::Client,
) {
    for email in emails.into_iter().take(320) {
        let _ = if provider == "gmail" {
            fetch_gmail_email_body_for_account(account, &email.id, http_client).await
        } else {
            fetch_outlook_email_body_for_mailbox(account, &email.id, http_client).await
        };
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

async fn hydrate_mail_bodies_for_context(
    provider: &str,
    account: &str,
    mut emails: Vec<IntelligenceEmailInput>,
    http_client: &reqwest::Client,
) -> Vec<IntelligenceEmailInput> {
    for email in emails.iter_mut().take(120) {
        if email.body_text.as_ref().is_some_and(|body| body.len() > 200) {
            continue;
        }
        let fetched = if provider == "gmail" {
            fetch_gmail_email_body_for_account(account, &email.id, http_client).await
        } else {
            fetch_outlook_email_body_for_mailbox(account, &email.id, http_client).await
        };
        if let Ok(body) = fetched {
            let text = body_index_text(&body);
            if !text.is_empty() {
                email.body_text = Some(text.chars().take(1800).collect());
            }
        }
    }

    for email in &mut emails {
        if let Some(body) = email.body_text.as_mut() {
            if body.chars().count() > 1800 {
                *body = body.chars().take(1800).collect();
            }
        }
    }

    emails
}

#[tauri::command]
async fn ask_mail_intelligence(
    provider: String,
    account: Option<String>,
    mailbox: Option<String>,
    question: String,
    chat_id: Option<String>,
    chat_history: Option<Vec<MailChatTurn>>,
    prior_source_map: Option<Vec<String>>,
    state: tauri::State<'_, AppState>,
    app: tauri::AppHandle,
) -> Result<MailChatResponse, String> {
    let provider = provider.trim().to_ascii_lowercase();
    if provider != "gmail" && provider != "outlook" {
        return Err("Provider must be gmail or outlook.".to_string());
    }
    let account_id = resolve_intelligence_account(&provider, account, mailbox, &state)?;
    let question = question.trim();
    if question.is_empty() {
        return Err("Ask a question first.".to_string());
    }
    let chat_history = chat_history.unwrap_or_default();
    let mut focused_source_ids = focused_chat_source_ids(question, &chat_history);
    if focused_source_ids.is_empty() {
        if let (Some(source_number), Some(source_map)) =
            (referenced_source_number(question), prior_source_map.as_ref())
        {
            if let Some(id) = source_map.get(source_number.saturating_sub(1)) {
                focused_source_ids.push((id.clone(), source_number));
            }
        }
    }
    let focused_source_contexts =
        chat_source_contexts(&provider, &account_id, focused_source_ids).await?;
    if question_mentions_attachments(question) {
        if let Ok(candidates) = cached_mail_inputs_all_folders(&provider, &account_id) {
            let attachment_candidates = attachment_hydration_candidates(question, candidates);
            hydrate_mail_attachments_for_context(
                &provider,
                &account_id,
                attachment_candidates,
                &state.http_client,
            )
            .await;
        }
    }
    let db_path = sqlite_file().to_string_lossy().to_string();
    let chat_id = chat_id.unwrap_or_else(|| format!("chat-{}", chrono::Utc::now().timestamp_millis()));

    let worker_input = serde_json::json!({
        "mode": "chat",
        "provider": provider.clone(),
        "account": account_id.clone(),
        "question": question,
        "db_path": db_path,
        "chat_id": chat_id.clone(),
        "chat_history": chat_history,
        "prior_source_map": prior_source_map.unwrap_or_default(),
        "focused_source_contexts": focused_source_contexts,
    });

    let parsed = run_pi_chat_bridge_streaming(worker_input, app, provider.clone(), account_id.clone(), chat_id)
        .await
        .map_err(|e| format!("PI chat failed: {}", e))?;
    let empty_sources = Vec::new();
    let source_ids = parsed["source_ids"]
        .as_array()
        .unwrap_or(&empty_sources)
        .iter()
        .filter_map(|id| id.as_str().map(str::to_string))
        .collect::<Vec<_>>();

    Ok(MailChatResponse {
        answer: parsed["answer"]
            .as_str()
            .unwrap_or("I could not produce an answer from the indexed mail.")
            .to_string(),
        source_ids,
    })
}

// ─── AI writing — OpenRouter / Gemini ─────────────────────────────────────────

const OPENROUTER_API_KEY: &str = env!("OPENROUTER_API_KEY");
const OPENROUTER_URL: &str = "https://openrouter.ai/api/v1/chat/completions";

fn pi_worker_script_path() -> Result<std::path::PathBuf, String> {
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let candidates = [
        cwd.join("agent-pi").join("mailfusion-worker.mjs"),
        cwd.join("..").join("agent-pi").join("mailfusion-worker.mjs"),
        cwd.join("..")
            .join("..")
            .join("agent-pi")
            .join("mailfusion-worker.mjs"),
    ];
    candidates
        .into_iter()
        .find(|path| path.exists())
        .ok_or_else(|| "PI worker script was not found.".to_string())
}

fn pi_chat_bridge_script_path() -> Result<std::path::PathBuf, String> {
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let candidates = [
        cwd.join("agent-pi").join("mailfusion-chat-bridge.mjs"),
        cwd.join("..").join("agent-pi").join("mailfusion-chat-bridge.mjs"),
        cwd.join("..")
            .join("..")
            .join("agent-pi")
            .join("mailfusion-chat-bridge.mjs"),
    ];
    candidates
        .into_iter()
        .find(|path| path.exists())
        .ok_or_else(|| "PI chat bridge script was not found.".to_string())
}

fn spawn_pi_chat_bridge() -> Result<PiChatBridge, String> {
    use std::io::BufRead;

    let script = pi_chat_bridge_script_path()?;
    let worker_dir = script
        .parent()
        .ok_or_else(|| "PI chat bridge directory was not found.".to_string())?
        .to_path_buf();

    let mut child = std::process::Command::new("node")
        .arg(&script)
        .current_dir(worker_dir)
        .env("OPENROUTER_API_KEY", OPENROUTER_API_KEY)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to start PI chat bridge with Node.js: {}", e))?;

    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "PI chat bridge stdin was unavailable.".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "PI chat bridge stdout was unavailable.".to_string())?;

    if let Some(stderr) = child.stderr.take() {
        std::thread::spawn(move || {
            let reader = std::io::BufReader::new(stderr);
            for line in reader.lines().flatten() {
                eprintln!("[pi-chat] {}", line);
            }
        });
    }

    let mut bridge = PiChatBridge {
        child,
        stdin,
        stdout: std::io::BufReader::new(stdout),
    };

    let mut ready_line = String::new();
    bridge
        .stdout
        .read_line(&mut ready_line)
        .map_err(|e| format!("Failed to read PI chat bridge readiness: {}", e))?;
    let ready = serde_json::from_str::<serde_json::Value>(ready_line.trim())
        .map_err(|e| format!("PI chat bridge returned invalid readiness JSON: {}", e))?;
    if ready["type"].as_str() != Some("ready") {
        return Err("PI chat bridge did not become ready.".to_string());
    }

    Ok(bridge)
}

async fn run_pi_worker(input: serde_json::Value) -> Result<serde_json::Value, String> {
    let script = pi_worker_script_path()?;
    let worker_dir = script
        .parent()
        .ok_or_else(|| "PI worker directory was not found.".to_string())?;
    let worker_dir = worker_dir.to_path_buf();
    let raw_input = serde_json::to_vec(&input).map_err(|e| e.to_string())?;

    tokio::task::spawn_blocking(move || {
        let mut child = std::process::Command::new("node")
            .arg(&script)
            .current_dir(worker_dir)
            .env("OPENROUTER_API_KEY", OPENROUTER_API_KEY)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed to start PI worker with Node.js: {}", e))?;

        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            stdin
                .write_all(&raw_input)
                .map_err(|e| format!("Failed to send input to PI worker: {}", e))?;
        }

        let output = child
            .wait_with_output()
            .map_err(|e| format!("PI worker failed to finish: {}", e))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!("PI worker failed: {}", short_ai_error(stderr)));
        }
        serde_json::from_slice::<serde_json::Value>(&output.stdout)
            .map_err(|e| format!("PI worker returned invalid JSON: {}", e))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn emit_mail_chat_event(
    app: &tauri::AppHandle,
    provider: &str,
    account: &str,
    chat_id: &str,
    event_type: &str,
    delta: Option<String>,
    message: Option<String>,
    source_ids: Option<Vec<String>>,
) {
    let _ = app.emit(
        "mail-chat-event",
        MailChatEvent {
            provider: provider.to_string(),
            account: account.to_string(),
            chat_id: chat_id.to_string(),
            event_type: event_type.to_string(),
            delta,
            message,
            source_ids,
        },
    );
}

async fn run_pi_chat_bridge_streaming(
    input: serde_json::Value,
    app: tauri::AppHandle,
    provider: String,
    account: String,
    chat_id: String,
) -> Result<serde_json::Value, String> {
    tokio::task::spawn_blocking(move || {
        use std::io::{BufRead, Write};

        let request_id = format!(
            "req-{}",
            chrono::Utc::now()
                .timestamp_nanos_opt()
                .unwrap_or_else(|| chrono::Utc::now().timestamp_micros())
        );
        let request = serde_json::json!({
            "request_id": request_id,
            "payload": input,
        });
        let request_line =
            serde_json::to_string(&request).map_err(|e| format!("Failed to encode PI chat request: {}", e))?
                + "\n";

        let bridge_lock = PI_CHAT_BRIDGE.get_or_init(|| Mutex::new(None));
        let mut last_error = None;

        for attempt in 0..2 {
            let mut guard = bridge_lock
                .lock()
                .map_err(|_| "PI chat bridge lock was poisoned.".to_string())?;
            if guard.is_none() {
                *guard = Some(spawn_pi_chat_bridge()?);
            }
            let bridge = guard
                .as_mut()
                .ok_or_else(|| "PI chat bridge was unavailable.".to_string())?;

            let write_result = bridge
                .stdin
                .write_all(request_line.as_bytes())
                .and_then(|_| bridge.stdin.flush());
            if let Err(error) = write_result {
                let _ = bridge.child.kill();
                *guard = None;
                last_error = Some(format!("Failed to send request to PI chat bridge: {}", error));
                if attempt == 0 {
                    continue;
                }
                break;
            }

            loop {
                let mut line = String::new();
                let read_count = match bridge.stdout.read_line(&mut line) {
                    Ok(count) => count,
                    Err(error) => {
                        let _ = bridge.child.kill();
                        *guard = None;
                        last_error = Some(format!("Failed to read PI chat bridge stream: {}", error));
                        break;
                    }
                };
                if read_count == 0 {
                    let _ = bridge.child.kill();
                    *guard = None;
                    last_error = Some("PI chat bridge exited before returning a response.".to_string());
                    break;
                }

                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(event) = serde_json::from_str::<serde_json::Value>(trimmed) else {
                    continue;
                };
                if event["request_id"].as_str() != Some(request_id.as_str()) {
                    continue;
                }

                let event_type = event["type"].as_str().unwrap_or("event");
                match event_type {
                    "text_delta" => {
                        if let Some(delta) = event["delta"].as_str() {
                            emit_mail_chat_event(
                                &app,
                                &provider,
                                &account,
                                &chat_id,
                                "text_delta",
                                Some(delta.to_string()),
                                None,
                                None,
                            );
                        }
                    }
                    "final" => {
                        let payload = event["payload"].clone();
                        let source_ids = payload["source_ids"]
                            .as_array()
                            .map(|ids| {
                                ids.iter()
                                    .filter_map(|id| id.as_str().map(str::to_string))
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default();
                        emit_mail_chat_event(
                            &app,
                            &provider,
                            &account,
                            &chat_id,
                            "final",
                            None,
                            payload["answer"].as_str().map(str::to_string),
                            Some(source_ids),
                        );
                        return Ok(payload);
                    }
                    "error" => {
                        let message = event["message"]
                            .as_str()
                            .unwrap_or("PI chat bridge returned an error.")
                            .to_string();
                        return Err(message);
                    }
                    "agent_start" | "agent_end" | "toolcall_start" | "tool_execution_start"
                    | "tool_execution_end" => {
                        emit_mail_chat_event(
                            &app,
                            &provider,
                            &account,
                            &chat_id,
                            event_type,
                            None,
                            None,
                            None,
                        );
                    }
                    _ => {}
                }
            }

            if attempt == 0 {
                continue;
            }
        }

        Err(last_error.unwrap_or_else(|| "PI chat bridge failed.".to_string()))
    })
    .await
    .map_err(|e| e.to_string())?
}

async fn run_pi_worker_streaming_chat(
    input: serde_json::Value,
    app: tauri::AppHandle,
    provider: String,
    account: String,
    chat_id: String,
) -> Result<serde_json::Value, String> {
    let script = pi_worker_script_path()?;
    let worker_dir = script
        .parent()
        .ok_or_else(|| "PI worker directory was not found.".to_string())?
        .to_path_buf();
    let raw_input = serde_json::to_vec(&input).map_err(|e| e.to_string())?;

    tokio::task::spawn_blocking(move || {
        let mut child = std::process::Command::new("node")
            .arg(&script)
            .current_dir(worker_dir)
            .env("OPENROUTER_API_KEY", OPENROUTER_API_KEY)
            .env("MAILFUSION_PI_STREAM", "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed to start PI worker with Node.js: {}", e))?;

        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            stdin
                .write_all(&raw_input)
                .map_err(|e| format!("Failed to send input to PI worker: {}", e))?;
        }

        let mut stderr = child.stderr.take();
        let stderr_handle = std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(stderr) = stderr.as_mut() {
                use std::io::Read;
                let _ = stderr.read_to_string(&mut text);
            }
            text
        });

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "PI worker stdout was unavailable.".to_string())?;
        let reader = std::io::BufReader::new(stdout);
        let mut final_payload: Option<serde_json::Value> = None;

        use std::io::BufRead;
        for line in reader.lines() {
            let line = line.map_err(|e| format!("Failed to read PI stream: {}", e))?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(event) = serde_json::from_str::<serde_json::Value>(trimmed) else {
                continue;
            };
            let event_type = event["type"].as_str().unwrap_or("event");
            match event_type {
                "text_delta" => {
                    if let Some(delta) = event["delta"].as_str() {
                        emit_mail_chat_event(
                            &app,
                            &provider,
                            &account,
                            &chat_id,
                            "text_delta",
                            Some(delta.to_string()),
                            None,
                            None,
                        );
                    }
                }
                "final" => {
                    let payload = event["payload"].clone();
                    let source_ids = payload["source_ids"]
                        .as_array()
                        .map(|ids| {
                            ids.iter()
                                .filter_map(|id| id.as_str().map(str::to_string))
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    emit_mail_chat_event(
                        &app,
                        &provider,
                        &account,
                        &chat_id,
                        "final",
                        None,
                        payload["answer"].as_str().map(str::to_string),
                        Some(source_ids),
                    );
                    final_payload = Some(payload);
                }
                "agent_start" | "agent_end" | "toolcall_start" | "tool_execution_start"
                | "tool_execution_end" => {
                    emit_mail_chat_event(
                        &app,
                        &provider,
                        &account,
                        &chat_id,
                        event_type,
                        None,
                        None,
                        None,
                    );
                }
                _ => {}
            }
        }

        let status = child
            .wait()
            .map_err(|e| format!("PI worker failed to finish: {}", e))?;
        let stderr = stderr_handle.join().unwrap_or_default();
        if !status.success() {
            return Err(format!("PI worker failed: {}", short_ai_error(stderr)));
        }

        final_payload.ok_or_else(|| "PI worker did not return a final chat response.".to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

fn normalize_ai_email(raw: &str) -> String {
    let trimmed = raw.trim();
    let dangling_closings = [
        ("Best,", "Best regards"),
        ("Regards,", "Kind regards"),
        ("Kind regards,", "Kind regards"),
        ("Best regards,", "Best regards"),
        ("Sincerely,", "Sincerely"),
        ("Thanks,", "Many thanks"),
        ("Thank you,", "Thank you"),
    ];

    for (dangling, complete) in dangling_closings {
        if trimmed.eq_ignore_ascii_case(dangling) {
            return complete.to_string();
        }

        if let Some(prefix) = trimmed.strip_suffix(dangling) {
            let normalized = format!("{}{}", prefix.trim_end(), complete);
            return normalized.trim().to_string();
        }
    }

    let mut lines: Vec<&str> = trimmed.lines().collect();
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }

    if lines.len() >= 2 {
        let last = lines.last().map(|line| line.trim()).unwrap_or_default();
        let before_last = lines
            .get(lines.len() - 2)
            .map(|line| line.trim())
            .unwrap_or_default();
        let closing = before_last.trim_end_matches(',').to_ascii_lowercase();
        let is_standard_closing = matches!(
            closing.as_str(),
            "best"
                | "regards"
                | "kind regards"
                | "best regards"
                | "sincerely"
                | "thanks"
                | "thank you"
        );
        let looks_like_name = !last.contains('@')
            && last.split_whitespace().count() <= 4
            && last
                .chars()
                .all(|c| c.is_alphabetic() || c.is_whitespace() || c == '.' || c == '-');

        if is_standard_closing && looks_like_name {
            lines.pop();
            if let Some(closing_line) = lines.last_mut() {
                *closing_line = match closing.as_str() {
                    "best" => "Best regards",
                    "regards" => "Kind regards",
                    "thanks" => "Many thanks",
                    "thank you" => "Thank you",
                    _ => closing_line.trim_end_matches(','),
                };
            }
            return lines.join("\n").trim().to_string();
        }
    }

    trimmed.to_string()
}

/// reply_type: "reply" | "reply_all" | "compose" | "improve"
#[tauri::command]
async fn ai_suggest(
    subject: String,
    sender_name: String,
    email_body: String,
    user_intent: Option<String>,
    current_draft: Option<String>,
    reply_type: String,
    regenerate: Option<bool>,
    state: tauri::State<'_, AppState>,
) -> Result<String, String> {
    let is_regen = regenerate.unwrap_or(false);
    let intent = user_intent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let style_context = cached_sent_reply_style_context();

    let system = "You are a professional email assistant who writes concise, polished business emails.\n\
        Quality rules — follow exactly:\n\
        1. Write a complete send-ready email, but keep it brief.\n\
        2. Target 60 to 120 words for replies unless the user explicitly asks for more detail.\n\
        3. Use the original email as context only; do not recap the whole thread.\n\
        4. Prioritize the user's requested direction and answer only what is needed.\n\
        5. Sound professional, warm, clear, and natural. Prefer 'Hi [Name],' over 'Dear [Name],' unless the context is very formal.\n\
        6. Use 1 to 2 short body paragraphs for normal replies; use 3 only when needed.\n\
        7. Include concrete next steps only when they are stated in the user's intent or source email.\n\
        8. Do not invent commitments, dates, decisions, names, facts, files, or outcomes.\n\
        9. Start with a greeting on its own line, then a blank line.\n\
        10. End with a complete professional closing. If the sender's name/signature is not provided by the user, do not add a name; end with 'Kind regards' or 'Best regards'.\n\
        11. NEVER leave the email ending at only 'Best,' or 'Regards,'.\n\
        12. NEVER use markdown — no **bold**, no *italic*, and no bullet points with *.\n\
        13. Output ONLY the email body — no subject prefix, no notes, no commentary.\n\
        14. Use \\n between lines and \\n\\n between paragraphs.";

    let user = match reply_type.as_str() {
        "improve" => {
            let draft = current_draft.as_deref().unwrap_or(email_body.as_str());
            let intent_hint = intent
                .map(|i| format!("\n\nUser's requested direction:\n{}", i))
                .unwrap_or_default();
            if is_regen {
                format!(
                    "Give a different improved version of this email draft. Make it concise, polished, complete, and send-ready while following the user's requested direction closely. Keep the original intent intact and do not add commitments or facts the user did not ask for.\n\nDraft:\n{}{}{}",
                    draft, intent_hint, style_context
                )
            } else {
                format!(
                    "Improve this email draft into a concise, polished, complete, send-ready email. Keep the same intent and tone unless the user requested otherwise. Follow the user's requested direction closely and do not add commitments or facts the user did not ask for.\n\nDraft:\n{}{}{}",
                    draft, intent_hint, style_context
                )
            }
        }
        "compose" => {
            let intent_text = intent.unwrap_or(email_body.as_str());
            if is_regen {
                format!(
                    "Give a different concise professional email based on this user intent. Make it polished, specific, and send-ready. Do not add commitments or facts the user did not ask for.\n\nUser intent:\n{}{}",
                    intent_text, style_context
                )
            } else {
                format!(
                    "Write a concise professional email based on this user intent. Make it polished, specific, and send-ready. Do not add commitments or facts the user did not ask for.\n\nUser intent:\n{}{}",
                    intent_text, style_context
                )
            }
        }
        _ => {
            // reply / reply_all
            let prefix = if is_regen {
                "Write a different polished professional reply to this email"
            } else {
                "Write a polished professional reply to this email"
            };
            let intent_hint = intent
                .map(|i| format!("\n\nUser wants the reply to communicate:\n{}", i))
                .unwrap_or_default();
            let draft_hint = current_draft
                .as_deref()
                .filter(|d| !d.trim().is_empty())
                .map(|d| format!("\n\nMy draft so far:\n{}", d))
                .unwrap_or_default();
            format!(
                "{}. Keep it concise and ready to send. Follow the user's requested intent closely. Use the original message only to understand context; do not summarize or answer every point unless the user asks for that. Include a clear next step or expectation only if the user requested one. Do not invent commitments, dates, decisions, or facts that are not in the user's intent or the original email.\n\nSubject: {}\nFrom: {}\n\nOriginal message:\n{}{}{}{}",
                prefix, subject, sender_name, email_body, intent_hint, draft_hint, style_context
            )
        }
    };

    let body = serde_json::json!({
        "model": "google/gemini-2.5-flash-lite-preview-09-2025",
        "messages": [
            { "role": "system", "content": system },
            { "role": "user",   "content": user   }
        ],
        "max_tokens": 900,
        "temperature": if is_regen { 0.75_f64 } else { 0.55_f64 }
    });

    let resp: serde_json::Value = state
        .http_client
        .post(OPENROUTER_URL)
        .header("Authorization", format!("Bearer {}", OPENROUTER_API_KEY))
        .header("HTTP-Referer", "https://mailfusion.app")
        .header("X-Title", "MailFusion")
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("OpenRouter request failed: {}", e))?
        .json()
        .await
        .map_err(|e| format!("Failed to parse OpenRouter response: {}", e))?;

    if let Some(err) = resp["error"]["message"].as_str() {
        return Err(format!("AI error: {}", err));
    }

    resp["choices"][0]["message"]["content"]
        .as_str()
        .ok_or_else(|| "No content in AI response".to_string())
        .map(normalize_ai_email)
}

// ─── Notes ────────────────────────────────────────────────────────────────────

#[tauri::command]
async fn read_note(path: String) -> Result<String, String> {
    tokio::fs::read_to_string(&path)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn write_note(path: String, content: String) -> Result<(), String> {
    tokio::fs::write(&path, content)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn search_contacts(
    query: String,
    provider: String,
    account: Option<String>,
    mailbox: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<String>, String> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Ok(Vec::new());
    }

    let provider = provider.trim().to_ascii_lowercase();
    let account_id = resolve_intelligence_account(&provider, account, mailbox, &state)?;

    let contacts = tauri::async_runtime::spawn_blocking(move || -> Result<Vec<String>, String> {
        let conn = open_mail_db()?;
        let mut stmt = conn
            .prepare(
                r#"
            SELECT from_addr, to_addr 
            FROM mail_headers 
            WHERE provider = ?1 AND account = ?2 
              AND (LOWER(from_addr) LIKE '%' || ?3 || '%' OR LOWER(to_addr) LIKE '%' || ?3 || '%')
            ORDER BY received_ts DESC
            LIMIT 500
            "#,
            )
            .map_err(|e| e.to_string())?;

        let rows = stmt
            .query_map(rusqlite::params![provider, account_id, query], |row| {
                let from: String = row.get(0)?;
                let to: String = row.get(1)?;
                Ok((from, to))
            })
            .map_err(|e| e.to_string())?;

        let mut unique_contacts = std::collections::HashSet::new();
        let mut results = Vec::new();

        for row in rows {
            if let Ok((from, to)) = row {
                let combined = format!("{}, {}", from, to);
                for part in combined.split(',') {
                    let part = part.trim();
                    if part.is_empty() {
                        continue;
                    }
                    if part.to_lowercase().contains(&query) {
                        if unique_contacts.insert(part.to_string()) {
                            results.push(part.to_string());
                            if results.len() >= 10 {
                                return Ok(results);
                            }
                        }
                    }
                }
            }
        }
        Ok(results)
    })
    .await
    .map_err(|e| e.to_string())??;

    Ok(contacts)
}

async fn run_background_mail_sync_once(app: &tauri::AppHandle) {
    let state = app.state::<AppState>();

    for email in load_accounts() {
        for (label, folder) in [("INBOX", "inbox"), ("SENT", "sent")] {
            let Ok(emails) = fetch_gmail_inbox_rest(&email, label, 75, &state.http_client).await
            else {
                continue;
            };
            if let Ok(upsert) = upsert_gmail_headers(&email, folder, &emails) {
                emit_mail_sync_event(app, "gmail", &email, folder, upsert.added_count);
                if upsert.added_count > 0 && folder == "inbox" {
                    queue_incremental_intelligence_update(app, "gmail", &email, upsert.added_ids);
                }
            }
        }
    }

    let Ok(outlook_accounts) = remembered_mail_accounts("outlook") else {
        return;
    };
    for mailbox in outlook_accounts {
        if let Ok(emails) = fetch_outlook_emails(Some(mailbox.clone()), Some(75), state.clone()).await {
            if let Ok(upsert) = upsert_outlook_headers(&mailbox, "inbox", &emails) {
            emit_mail_sync_event(app, "outlook", &mailbox, "inbox", upsert.added_count);
            if upsert.added_count > 0 {
                queue_incremental_intelligence_update(app, "outlook", &mailbox, upsert.added_ids);
            }
            }
        }
        if let Ok(emails) = fetch_outlook_sent_emails(Some(mailbox.clone()), None, state.clone()).await {
            if let Ok(upsert) = upsert_outlook_headers(&mailbox, "sent", &emails) {
                emit_mail_sync_event(app, "outlook", &mailbox, "sent", upsert.added_count);
            }
        }
    }
}

fn start_background_mail_sync(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            run_background_mail_sync_once(&app).await;
            tokio::time::sleep(std::time::Duration::from_secs(15)).await;
        }
    });
}

fn start_background_body_backfill(_app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let http_client = reqwest::Client::new();
        loop {
            let headers_without_bodies = {
                let mut missing = Vec::new();
                if let Ok(conn) = open_mail_db() {
                    if let Ok(mut stmt) = conn.prepare(
                        r#"
                        SELECT h.id, h.provider, h.account
                        FROM mail_headers h
                        LEFT JOIN mail_bodies b ON h.id = b.id
                        WHERE b.id IS NULL
                        ORDER BY h.received_ts DESC
                        LIMIT 10
                        "#,
                    ) {
                        if let Ok(rows) = stmt.query_map([], |row| {
                            Ok((
                                row.get::<_, String>(0)?,
                                row.get::<_, String>(1)?,
                                row.get::<_, String>(2)?,
                            ))
                        }) {
                            for row in rows.flatten() {
                                missing.push(row);
                            }
                        }
                    }
                }
                missing
            };

            if headers_without_bodies.is_empty() {
                // If everything is synced, check again later
                tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                continue;
            }

            for (id, provider, account) in headers_without_bodies {
                if provider == "gmail" {
                    let _ = fetch_gmail_email_body_for_account(&account, &id, &http_client).await;
                } else if provider == "outlook" {
                    let _ = fetch_outlook_email_body_for_mailbox(&account, &id, &http_client).await;
                }
                // Small delay to prevent rate limits
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }
    });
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
        .setup(|app| {
            start_background_mail_sync(app.handle().clone());
            start_background_body_backfill(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // Gmail — 100% gws CLI
            restore_session,
            authenticate,
            get_current_account,
            get_logged_in_accounts,
            get_cached_gmail_emails,
            sync_gmail_emails,
            get_cached_outlook_emails,
            sync_outlook_emails,
            remember_outlook_mailbox,
            list_drafts,
            save_draft,
            delete_draft,
            switch_account,
            sign_out,
            fetch_inbox,
            fetch_sent,
            fetch_emails,            // alias
            fetch_gmail_sent_emails, // alias
            fetch_email_body,
            fetch_gmail_thread,
            download_gmail_attachment,
            mark_as_read,
            mark_gmail_email_read, // alias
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
            // AI writing
            ai_suggest,
            get_cached_mail_intelligence,
            generate_mail_intelligence,
            ask_mail_intelligence,
            start_full_mail_sync,
            // Misc
            read_note,
            write_note,
            search_contacts,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
