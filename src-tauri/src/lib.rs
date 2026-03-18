use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::{engine::general_purpose, Engine as _};
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

// ─── Gmail OAuth constants ────────────────────────────────────────────────────
const CLIENT_ID: &str = env!("GOOGLE_CLIENT_ID");
const CLIENT_SECRET: &str = env!("GOOGLE_CLIENT_SECRET");
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const GMAIL_API_BASE: &str = "https://gmail.googleapis.com/gmail/v1";
const SCOPES: &str =
    "https://www.googleapis.com/auth/gmail.modify \
     https://www.googleapis.com/auth/gmail.send \
     https://www.googleapis.com/auth/userinfo.email";

// ─── Microsoft Graph constants ────────────────────────────────────────────────
const AZURE_TENANT_ID: &str = env!("AZURE_TENANT_ID");
const AZURE_CLIENT_ID: &str = env!("AZURE_CLIENT_ID");
const AZURE_CLIENT_SECRET: &str = env!("AZURE_CLIENT_SECRET");
const DEFAULT_MAILBOX: &str = "agentzeusacs@ie.gt.com";
const GRAPH_API_BASE: &str = "https://graph.microsoft.com/v1.0";

// ─── Keyring / accounts-list constants ────────────────────────────────────────
const KEYRING_SERVICE: &str = "mailfusion";

// ─── App state ────────────────────────────────────────────────────────────────

#[derive(Serialize, Deserialize, Clone)]
struct TokenData {
    access_token: String,
    refresh_token: Option<String>,
    expires_at: u64,
}

pub struct AppState {
    tokens: Mutex<std::collections::HashMap<String, TokenData>>,
    current_account: Mutex<Option<String>>,
    http_client: reqwest::Client,
}

// ─── Types ────────────────────────────────────────────────────────────────────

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

// ─── PKCE helpers ─────────────────────────────────────────────────────────────

fn generate_code_verifier() -> String {
    let chars = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::thread_rng();
    (0..64)
        .map(|_| chars[rng.gen_range(0..chars.len())] as char)
        .collect()
}

fn generate_code_challenge(verifier: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(verifier.as_bytes());
    general_purpose::URL_SAFE_NO_PAD.encode(hasher.finalize())
}

// ─── Time helpers ─────────────────────────────────────────────────────────────

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

// ─── Accounts list (stored in $CONFIG_DIR/mailfusion/accounts.json) ───────────

fn get_accounts_file() -> std::path::PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("mailfusion")
        .join("accounts.json")
}

fn load_account_list() -> Vec<String> {
    let path = get_accounts_file();
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default()
}

fn save_account_list(accounts: &[String]) -> Result<(), String> {
    let path = get_accounts_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string(accounts).map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| e.to_string())
}

fn add_to_account_list(email: &str) -> Result<(), String> {
    let mut accounts = load_account_list();
    if !accounts.iter().any(|a| a == email) {
        accounts.push(email.to_string());
        save_account_list(&accounts)?;
    }
    Ok(())
}

fn remove_from_account_list(email: &str) -> Result<(), String> {
    let accounts: Vec<String> = load_account_list()
        .into_iter()
        .filter(|a| a != email)
        .collect();
    save_account_list(&accounts)
}

// ─── Keyring token storage ────────────────────────────────────────────────────

fn save_to_keyring(email: &str, token: &TokenData) -> Result<(), String> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, email).map_err(|e| e.to_string())?;
    let json = serde_json::to_string(token).map_err(|e| e.to_string())?;
    entry.set_password(&json).map_err(|e| e.to_string())
}

fn load_from_keyring(email: &str) -> Option<TokenData> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, email).ok()?;
    let json = entry.get_password().ok()?;
    serde_json::from_str(&json).ok()
}

fn delete_from_keyring(email: &str) {
    if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, email) {
        let _ = entry.delete_password();
    }
}

// ─── Google user email ────────────────────────────────────────────────────────

async fn get_google_user_email(
    client: &reqwest::Client,
    access_token: &str,
) -> Result<String, String> {
    let resp: serde_json::Value = client
        .get("https://www.googleapis.com/oauth2/v2/userinfo")
        .bearer_auth(access_token)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    resp["email"]
        .as_str()
        .ok_or("Could not retrieve email from Google".to_string())
        .map(|s| s.to_string())
}

// ─── Token refresh ────────────────────────────────────────────────────────────

async fn refresh_access_token(
    client: &reqwest::Client,
    refresh_token: &str,
    email: &str,
) -> Result<TokenData, String> {
    let resp: serde_json::Value = client
        .post(TOKEN_URL)
        .form(&[
            ("client_id", CLIENT_ID),
            ("client_secret", CLIENT_SECRET),
            ("refresh_token", refresh_token),
            ("grant_type", "refresh_token"),
        ])
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;

    if let Some(err) = resp["error"].as_str() {
        return Err(format!(
            "Token refresh failed: {} — {}",
            err,
            resp["error_description"].as_str().unwrap_or("")
        ));
    }

    let access_token = resp["access_token"]
        .as_str()
        .ok_or("Missing access_token in refresh response")?
        .to_string();
    let expires_in = resp["expires_in"].as_u64().unwrap_or(3600);
    let new_token = TokenData {
        access_token,
        refresh_token: Some(refresh_token.to_string()),
        expires_at: now_unix() + expires_in,
    };
    save_to_keyring(email, &new_token)?;
    Ok(new_token)
}

// ─── Get a valid (non-expired) access token for the current account ───────────

async fn get_valid_token(state: &AppState) -> Result<String, String> {
    let email = state
        .current_account
        .lock()
        .unwrap()
        .clone()
        .ok_or("No account selected. Please sign in first.")?;

    let token = state.tokens.lock().unwrap().get(&email).cloned();
    let token = match token {
        Some(t) => t,
        None => match load_from_keyring(&email) {
            Some(t) => {
                state.tokens.lock().unwrap().insert(email.clone(), t.clone());
                t
            }
            None => {
                return Err(format!(
                    "Session expired for {}. Please sign in again.",
                    email
                ))
            }
        },
    };

    if now_unix() + 60 >= token.expires_at {
        let rt = token
            .refresh_token
            .ok_or("No refresh token — please re-authenticate")?;
        let new_token = refresh_access_token(&state.http_client, &rt, &email).await?;
        let access = new_token.access_token.clone();
        state.tokens.lock().unwrap().insert(email, new_token);
        return Ok(access);
    }

    Ok(token.access_token)
}

// ─── Microsoft Graph token ────────────────────────────────────────────────────

async fn get_graph_token(client: &reqwest::Client) -> Result<String, String> {
    let token_url = format!(
        "https://login.microsoftonline.com/{}/oauth2/v2.0/token",
        AZURE_TENANT_ID
    );
    let resp: serde_json::Value = client
        .post(&token_url)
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

// ─── Gmail: fetch single email metadata (concurrent batching) ─────────────────

async fn fetch_gmail_metadata(
    client: reqwest::Client,
    token: String,
    id: String,
) -> Result<EmailHeader, String> {
    let msg: serde_json::Value = client
        .get(format!("{}/users/me/messages/{}", GMAIL_API_BASE, id))
        .bearer_auth(&token)
        .query(&[
            ("format", "metadata"),
            ("metadataHeaders", "Subject"),
            ("metadataHeaders", "From"),
            ("metadataHeaders", "Date"),
        ])
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;

    let empty = vec![];
    let hdrs = msg["payload"]["headers"].as_array().unwrap_or(&empty);
    let get = |name: &str| -> String {
        hdrs.iter()
            .find(|h| h["name"].as_str() == Some(name))
            .and_then(|h| h["value"].as_str())
            .unwrap_or("")
            .to_string()
    };

    let label_ids: Vec<&str> = msg["labelIds"]
        .as_array()
        .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let is_read = !label_ids.contains(&"UNREAD");

    Ok(EmailHeader {
        id,
        subject: get("Subject"),
        from: get("From"),
        date: get("Date"),
        snippet: msg["snippet"].as_str().unwrap_or("").to_string(),
        is_read,
    })
}

// ─── Gmail commands ───────────────────────────────────────────────────────────

#[tauri::command]
async fn authenticate(
    state: tauri::State<'_, AppState>,
) -> Result<String, String> {
    let code_verifier = generate_code_verifier();
    let code_challenge = generate_code_challenge(&code_verifier);

    let mut bound_listener = None;
    let mut port = 0u16;
    for p in [8080u16, 8888, 9000, 9090, 7777, 9999, 8081, 8082] {
        if let Ok(l) = TcpListener::bind(format!("127.0.0.1:{}", p)).await {
            port = p;
            bound_listener = Some(l);
            break;
        }
    }
    let listener = bound_listener.ok_or("All OAuth ports are in use. Please close other apps and try again.")?;
    let redirect_uri = format!("http://localhost:{}/callback", port);

    let auth_url = format!(
        "{}?client_id={}&redirect_uri={}&response_type=code\
         &scope={}&code_challenge={}&code_challenge_method=S256\
         &access_type=offline&prompt=consent",
        AUTH_URL,
        urlencoding::encode(CLIENT_ID),
        urlencoding::encode(&redirect_uri),
        urlencoding::encode(SCOPES),
        code_challenge,
    );

    open::that(&auth_url).map_err(|e| e.to_string())?;

    let (mut stream, _) = listener.accept().await.map_err(|e| e.to_string())?;
    // Drop the listener immediately to release the port
    drop(listener);

    let mut buf = [0u8; 4096];
    let n = stream.read(&mut buf).await.map_err(|e| e.to_string())?;
    let request = String::from_utf8_lossy(&buf[..n]);

    let code = request
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|path| path.split_once('?').map(|(_, q)| q))
        .and_then(|query| {
            query.split('&').find_map(|kv| {
                kv.split_once('=').and_then(|(k, v)| {
                    if k == "code" {
                        Some(
                            urlencoding::decode(v)
                                .unwrap_or_default()
                                .into_owned(),
                        )
                    } else {
                        None
                    }
                })
            })
        })
        .ok_or("Failed to extract authorization code from OAuth callback")?;

    let _ = stream
        .write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n\
              <html><body style='font-family:sans-serif;text-align:center;padding:60px'>\
              <h2 style='color:#137333'>Authentication successful!</h2>\
              <p>You can close this tab and return to MailFusion.</p></body></html>",
        )
        .await;

    let resp: serde_json::Value = state
        .http_client
        .post(TOKEN_URL)
        .form(&[
            ("client_id", CLIENT_ID),
            ("client_secret", CLIENT_SECRET),
            ("code", code.as_str()),
            ("redirect_uri", redirect_uri.as_str()),
            ("grant_type", "authorization_code"),
            ("code_verifier", code_verifier.as_str()),
        ])
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;

    if let Some(err) = resp["error"].as_str() {
        return Err(format!(
            "Token exchange failed: {} — {}",
            err,
            resp["error_description"].as_str().unwrap_or("")
        ));
    }

    let access_token = resp["access_token"]
        .as_str()
        .ok_or("Missing access_token in token response")?
        .to_string();
    let refresh_token = resp["refresh_token"].as_str().map(|s| s.to_string());
    let expires_in = resp["expires_in"].as_u64().unwrap_or(3600);

    let email = get_google_user_email(&state.http_client, &access_token).await?;
    let token = TokenData {
        access_token,
        refresh_token,
        expires_at: now_unix() + expires_in,
    };

    save_to_keyring(&email, &token)?;
    add_to_account_list(&email)?;
    state.tokens.lock().unwrap().insert(email.clone(), token);
    *state.current_account.lock().unwrap() = Some(email.clone());

    Ok(email)
}

#[tauri::command]
async fn get_auth_status(state: tauri::State<'_, AppState>) -> Result<bool, String> {
    Ok(get_valid_token(&state).await.is_ok())
}

#[tauri::command]
async fn get_current_account(
    state: tauri::State<'_, AppState>,
) -> Result<Option<String>, String> {
    Ok(state.current_account.lock().unwrap().clone())
}

#[tauri::command]
async fn get_logged_in_accounts() -> Result<Vec<String>, String> {
    Ok(load_account_list())
}

#[tauri::command]
async fn switch_account(
    email: String,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    if load_from_keyring(&email).is_none() {
        return Err(format!(
            "No saved session for {}. Please sign in again.",
            email
        ));
    }
    *state.current_account.lock().unwrap() = Some(email);
    Ok(())
}

#[tauri::command]
async fn logout_account(
    email: String,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    delete_from_keyring(&email);
    remove_from_account_list(&email)?;
    state.tokens.lock().unwrap().remove(&email);
    let mut current = state.current_account.lock().unwrap();
    if current.as_deref() == Some(email.as_str()) {
        *current = None;
    }
    Ok(())
}

#[tauri::command]
async fn logout(state: tauri::State<'_, AppState>) -> Result<(), String> {
    let email = state.current_account.lock().unwrap().clone();
    if let Some(email) = email {
        delete_from_keyring(&email);
        remove_from_account_list(&email)?;
        state.tokens.lock().unwrap().remove(&email);
        *state.current_account.lock().unwrap() = None;
    }
    Ok(())
}

#[tauri::command]
async fn fetch_emails(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<EmailHeader>, String> {
    let token = get_valid_token(&state).await?;

    let mut all_ids: Vec<String> = Vec::new();
    let mut page_token: Option<String> = None;

    loop {
        let mut req = state
            .http_client
            .get(format!("{}/users/me/messages", GMAIL_API_BASE))
            .bearer_auth(&token)
            .query(&[("labelIds", "INBOX"), ("maxResults", "500")]);

        if let Some(ref pt) = page_token {
            req = req.query(&[("pageToken", pt.as_str())]);
        }

        let resp: serde_json::Value = req
            .send()
            .await
            .map_err(|e| e.to_string())?
            .json()
            .await
            .map_err(|e| e.to_string())?;

        if let Some(err) = resp["error"]["message"].as_str() {
            return Err(format!("Gmail API error: {}", err));
        }

        if let Some(msgs) = resp["messages"].as_array() {
            for m in msgs {
                if let Some(id) = m["id"].as_str() {
                    all_ids.push(id.to_string());
                }
            }
        }

        match resp["nextPageToken"].as_str() {
            Some(pt) => page_token = Some(pt.to_string()),
            None => break,
        }
    }

    let mut emails: Vec<EmailHeader> = Vec::with_capacity(all_ids.len());

    for chunk in all_ids.chunks(50) {
        let mut set = tokio::task::JoinSet::new();
        for id in chunk {
            let client = state.http_client.clone();
            let tok = token.clone();
            let id = id.clone();
            set.spawn(async move { fetch_gmail_metadata(client, tok, id).await });
        }
        while let Some(res) = set.join_next().await {
            if let Ok(Ok(email)) = res {
                emails.push(email);
            }
        }
    }

    emails.sort_by(|a, b| {
        let da = chrono::DateTime::parse_from_rfc2822(&a.date)
            .or_else(|_| chrono::DateTime::parse_from_rfc3339(&a.date))
            .map(|d| d.timestamp())
            .unwrap_or(0);
        let db = chrono::DateTime::parse_from_rfc2822(&b.date)
            .or_else(|_| chrono::DateTime::parse_from_rfc3339(&b.date))
            .map(|d| d.timestamp())
            .unwrap_or(0);
        db.cmp(&da)
    });

    Ok(emails)
}

#[tauri::command]
async fn fetch_email_body(
    message_id: String,
    state: tauri::State<'_, AppState>,
) -> Result<EmailBody, String> {
    let token = get_valid_token(&state).await?;

    let msg: serde_json::Value = state
        .http_client
        .get(format!(
            "{}/users/me/messages/{}",
            GMAIL_API_BASE, message_id
        ))
        .bearer_auth(&token)
        .query(&[("format", "full")])
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;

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

    let html = find_body(&msg["payload"], "text/html").map(wrap_html_light);
    let plain = find_body(&msg["payload"], "text/plain")
        .or_else(|| msg["snippet"].as_str().map(|s| s.to_string()));

    Ok(EmailBody {
        html,
        plain,
        attachments: vec![],
    })
}

#[tauri::command]
async fn mark_gmail_email_read(
    message_id: String,
    is_read: bool,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let token = get_valid_token(&state).await?;

    let body = if is_read {
        serde_json::json!({ "removeLabelIds": ["UNREAD"] })
    } else {
        serde_json::json!({ "addLabelIds": ["UNREAD"] })
    };

    let resp = state
        .http_client
        .post(format!(
            "{}/users/me/messages/{}/modify",
            GMAIL_API_BASE, message_id
        ))
        .bearer_auth(&token)
        .json(&body)
        .send()
        .await
        .map_err(|e| e.to_string())?;

    if !resp.status().is_success() {
        let err: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
        return Err(format!(
            "Mark read failed: {}",
            err["error"]["message"].as_str().unwrap_or("Unknown error")
        ));
    }
    Ok(())
}

#[tauri::command]
async fn fetch_gmail_sent_emails(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<EmailHeader>, String> {
    let token = get_valid_token(&state).await?;

    let mut all_ids: Vec<String> = Vec::new();
    let mut page_token: Option<String> = None;

    loop {
        let mut req = state
            .http_client
            .get(format!("{}/users/me/messages", GMAIL_API_BASE))
            .bearer_auth(&token)
            .query(&[("labelIds", "SENT"), ("maxResults", "500")]);

        if let Some(ref pt) = page_token {
            req = req.query(&[("pageToken", pt.as_str())]);
        }

        let resp: serde_json::Value = req
            .send()
            .await
            .map_err(|e| e.to_string())?
            .json()
            .await
            .map_err(|e| e.to_string())?;

        if let Some(msgs) = resp["messages"].as_array() {
            for m in msgs {
                if let Some(id) = m["id"].as_str() {
                    all_ids.push(id.to_string());
                }
            }
        }

        match resp["nextPageToken"].as_str() {
            Some(pt) => page_token = Some(pt.to_string()),
            None => break,
        }
    }

    let mut emails: Vec<EmailHeader> = Vec::with_capacity(all_ids.len());

    for chunk in all_ids.chunks(50) {
        let mut set = tokio::task::JoinSet::new();
        for id in chunk {
            let client = state.http_client.clone();
            let tok = token.clone();
            let id = id.clone();
            set.spawn(async move { fetch_gmail_metadata(client, tok, id).await });
        }
        while let Some(res) = set.join_next().await {
            if let Ok(Ok(email)) = res {
                emails.push(email);
            }
        }
    }

    emails.sort_by(|a, b| {
        let da = chrono::DateTime::parse_from_rfc2822(&a.date)
            .or_else(|_| chrono::DateTime::parse_from_rfc3339(&a.date))
            .map(|d| d.timestamp())
            .unwrap_or(0);
        let db = chrono::DateTime::parse_from_rfc2822(&b.date)
            .or_else(|_| chrono::DateTime::parse_from_rfc3339(&b.date))
            .map(|d| d.timestamp())
            .unwrap_or(0);
        db.cmp(&da)
    });

    Ok(emails)
}

#[tauri::command]
async fn send_gmail_email(
    to: String,
    subject: String,
    body: String,
    cc: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let token = get_valid_token(&state).await?;

    let mut raw = format!(
        "To: {}\r\nSubject: {}\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=UTF-8\r\n",
        to, subject
    );
    if let Some(ref cc_addr) = cc {
        if !cc_addr.trim().is_empty() {
            raw.push_str(&format!("Cc: {}\r\n", cc_addr.trim()));
        }
    }
    raw.push_str(&format!("\r\n{}", body));

    let encoded = general_purpose::URL_SAFE_NO_PAD.encode(raw.as_bytes());

    let resp = state
        .http_client
        .post(format!("{}/users/me/messages/send", GMAIL_API_BASE))
        .bearer_auth(&token)
        .json(&serde_json::json!({ "raw": encoded }))
        .send()
        .await
        .map_err(|e| e.to_string())?;

    if !resp.status().is_success() {
        let err: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
        return Err(format!(
            "Send failed: {}",
            err["error"]["message"].as_str().unwrap_or("Unknown error")
        ));
    }
    Ok(())
}

// ─── Outlook commands ─────────────────────────────────────────────────────────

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
    let mb = mailbox
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(DEFAULT_MAILBOX);

    let mut message = serde_json::json!({
        "subject": subject,
        "body": { "contentType": "HTML", "content": body },
        "toRecipients": [{ "emailAddress": { "address": to } }]
    });

    if let Some(cc_addr) = cc {
        if !cc_addr.trim().is_empty() {
            message["ccRecipients"] = serde_json::json!([{
                "emailAddress": { "address": cc_addr.trim() }
            }]);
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
            err["error"]["message"].as_str().unwrap_or("Unknown error")
        ));
    }
    Ok(())
}

#[tauri::command]
async fn fetch_outlook_sent_emails(
    mailbox: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<OutlookEmail>, String> {
    let token = get_graph_token(&state.http_client).await?;
    let mb = mailbox
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(DEFAULT_MAILBOX);

    let url = format!(
        "{}/users/{}/mailFolders/sentItems/messages\
         ?$top=50&$orderby=sentDateTime desc\
         &$select=id,subject,from,toRecipients,sentDateTime,bodyPreview,isRead,conversationId",
        GRAPH_API_BASE, mb
    );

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
        return Err(format!("Graph API error: {}", err));
    }

    let mut emails = Vec::new();
    if let Some(messages) = resp["value"].as_array() {
        for m in messages {
            let to_name = m["toRecipients"][0]["emailAddress"]["name"]
                .as_str()
                .unwrap_or("");
            let to_email = m["toRecipients"][0]["emailAddress"]["address"]
                .as_str()
                .unwrap_or("");
            let to = if to_name.is_empty() {
                to_email.to_string()
            } else {
                format!("{} <{}>", to_name, to_email)
            };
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
async fn fetch_outlook_emails(
    mailbox: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<Vec<OutlookEmail>, String> {
    let token = get_graph_token(&state.http_client).await?;
    let mb = mailbox
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(DEFAULT_MAILBOX);

    let mut url = format!(
        "{}/users/{}/messages\
         ?$top=999\
         &$orderby=receivedDateTime desc\
         &$select=id,subject,from,receivedDateTime,bodyPreview,isRead,conversationId",
        GRAPH_API_BASE, mb
    );

    let mut all_emails: Vec<OutlookEmail> = Vec::new();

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
            return Err(format!("Graph API error: {}", err));
        }

        if let Some(messages) = resp["value"].as_array() {
            for m in messages {
                let from_name = m["from"]["emailAddress"]["name"].as_str().unwrap_or("");
                let from_email = m["from"]["emailAddress"]["address"].as_str().unwrap_or("");
                let from = if from_name.is_empty() {
                    from_email.to_string()
                } else {
                    format!("{} <{}>", from_name, from_email)
                };
                all_emails.push(OutlookEmail {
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

    Ok(all_emails)
}

#[tauri::command]
async fn fetch_outlook_email_body(
    message_id: String,
    mailbox: Option<String>,
    state: tauri::State<'_, AppState>,
) -> Result<EmailBody, String> {
    let token = get_graph_token(&state.http_client).await?;
    let mb = mailbox
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(DEFAULT_MAILBOX);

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
    let mut inline_map: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();

    if let Some(atts) = resp["attachments"].as_array() {
        for att in atts {
            let is_inline = att["isInline"].as_bool().unwrap_or(false);
            let content_type = att["contentType"]
                .as_str()
                .unwrap_or("application/octet-stream")
                .to_string();
            let content_bytes = att["contentBytes"].as_str().unwrap_or("").to_string();
            let raw_cid = att["contentId"].as_str().unwrap_or("").to_string();

            if is_inline && !raw_cid.is_empty() && !content_bytes.is_empty() {
                let data_url = format!("data:{};base64,{}", content_type, content_bytes);
                let clean_cid = raw_cid
                    .trim_matches(|c| c == '<' || c == '>')
                    .to_string();
                inline_map.insert(raw_cid, data_url.clone());
                inline_map.insert(clean_cid, data_url);
            } else if !is_inline {
                let name = att["name"].as_str().unwrap_or("attachment").to_string();
                if !name.is_empty() {
                    file_attachments.push(AttachmentInfo {
                        id: att["id"].as_str().unwrap_or("").to_string(),
                        name,
                        size: att["size"].as_i64().unwrap_or(0),
                        content_type,
                    });
                }
            }
        }
    }

    let content_type_field = resp["body"]["contentType"].as_str().unwrap_or("text");
    let mut content = resp["body"]["content"].as_str().unwrap_or("").to_string();

    for (cid, data_url) in &inline_map {
        content = content.replace(&format!("cid:{}", cid), data_url);
    }

    let looks_like_html = content_type_field == "html"
        || content.trim_start().starts_with("<!DOCTYPE")
        || content.trim_start().starts_with("<html")
        || content.trim_start().starts_with("<HTML")
        || (content.contains("</") && content.contains('<'));

    if looks_like_html {
        Ok(EmailBody {
            html: Some(wrap_html_light(content)),
            plain: None,
            attachments: file_attachments,
        })
    } else {
        Ok(EmailBody {
            html: None,
            plain: Some(content),
            attachments: file_attachments,
        })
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
    let mb = mailbox
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(DEFAULT_MAILBOX);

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
            err["error"]["message"].as_str().unwrap_or("Unknown error")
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
    let mb = mailbox
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(DEFAULT_MAILBOX);
    let filter = format!("conversationId eq '{}'", conversation_id);

    let resp: serde_json::Value = state
        .http_client
        .get(format!("{}/users/{}/messages", GRAPH_API_BASE, mb))
        .bearer_auth(&token)
        .query(&[
            ("$filter", filter.as_str()),
            ("$orderby", "receivedDateTime asc"),
            (
                "$select",
                "id,subject,from,receivedDateTime,bodyPreview,isRead,conversationId",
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
            let from_name = m["from"]["emailAddress"]["name"].as_str().unwrap_or("");
            let from_email = m["from"]["emailAddress"]["address"].as_str().unwrap_or("");
            let from = if from_name.is_empty() {
                from_email.to_string()
            } else {
                format!("{} <{}>", from_name, from_email)
            };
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

// ─── Inject light-mode base style into HTML emails ────────────────────────────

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

// ─── Entry point ──────────────────────────────────────────────────────────────

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(AppState {
            tokens: Mutex::new(std::collections::HashMap::new()),
            current_account: Mutex::new(None),
            http_client: reqwest::Client::new(),
        })
        .invoke_handler(tauri::generate_handler![
            authenticate,
            get_auth_status,
            get_current_account,
            get_logged_in_accounts,
            switch_account,
            logout_account,
            logout,
            fetch_emails,
            fetch_gmail_sent_emails,
            fetch_email_body,
            mark_gmail_email_read,
            send_gmail_email,
            fetch_outlook_emails,
            fetch_outlook_email_body,
            send_outlook_email,
            fetch_outlook_sent_emails,
            fetch_outlook_thread,
            mark_outlook_email_read,
            read_note,
            write_note,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
