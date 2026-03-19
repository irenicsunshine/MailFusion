import { useState, useEffect, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { EmailHeader, EmailBody, OutlookEmail } from "./types";
import ComposeModal from "./ComposeModal";
import { useAccountStore } from "./store";
import "./App.css";

// ── Helpers ──────────────────────────────────────────────────────────────────

const AVATAR_COLORS = [
  "#1a73e8", "#ea4335", "#34a853", "#f29900",
  "#9334e6", "#e8710a", "#00897b", "#d93025",
];

function parseSender(from: string): { name: string; email: string } {
  const match = from.match(/^(.*?)\s*<([^>]+)>/);
  if (match) return { name: match[1].trim() || match[2], email: match[2] };
  return { name: from, email: from };
}

function getInitials(raw: string): string {
  const { name } = parseSender(raw);
  const parts = name.trim().split(/\s+/).filter(Boolean);
  if (parts.length >= 2) return (parts[0][0] + parts[parts.length - 1][0]).toUpperCase();
  return (name[0] || "?").toUpperCase();
}

function getAvatarColor(raw: string): string {
  const { name } = parseSender(raw);
  let h = 0;
  for (let i = 0; i < name.length; i++) h = name.charCodeAt(i) + ((h << 5) - h);
  return AVATAR_COLORS[Math.abs(h) % AVATAR_COLORS.length];
}

function Avatar({ from, size = 36 }: { from: string; size?: number }) {
  return (
    <div
      className="avatar"
      style={{ width: size, height: size, background: getAvatarColor(from), fontSize: size * 0.38 }}
    >
      {getInitials(from)}
    </div>
  );
}

function formatDate(dateStr: string): string {
  try {
    const d = new Date(dateStr);
    const now = new Date();
    if (d.toDateString() === now.toDateString())
      return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
    if (d.getFullYear() === now.getFullYear())
      return d.toLocaleDateString([], { month: "short", day: "numeric" });
    return d.toLocaleDateString([], { year: "numeric", month: "short", day: "numeric" });
  } catch {
    return dateStr;
  }
}

function formatFileSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

// ── Thread message type ───────────────────────────────────────────────────────

type ThreadItem = { id: string; from: string; date: string; subject: string; snippet: string };

// ── Reading pane (shared between Gmail + Outlook) ────────────────────────────

function ReadingPane({
  selected,
  emailBody,
  bodyLoading,
  viewMode,
  setViewMode,
  onClose,
  thread,
  threadBodies,
  expandedThreadIds,
  onExpandThread,
  isRead,
  onToggleRead,
}: {
  selected: { subject: string; from: string; date: string } | null;
  emailBody: EmailBody | null;
  bodyLoading: boolean;
  viewMode: "formatted" | "plain";
  setViewMode: (m: "formatted" | "plain") => void;
  onClose: () => void;
  thread?: ThreadItem[];
  threadBodies?: Record<string, EmailBody | null>;
  expandedThreadIds?: Set<string>;
  onExpandThread?: (id: string) => void;
  isRead?: boolean;
  onToggleRead?: () => void;
}) {
  if (!selected) {
    return (
      <div className="reading-empty">
        <svg width="80" height="80" viewBox="0 0 48 48" fill="none" opacity="0.12">
          <rect width="48" height="48" rx="12" fill="#5f6368" />
          <path d="M8 14h32v22H8V14z" fill="white" />
          <path d="M8 14l16 13L40 14" stroke="#5f6368" strokeWidth="2.5" fill="none" />
        </svg>
        <p>Select an email to read</p>
      </div>
    );
  }

  const hasHtml = !!emailBody?.html;
  const hasPlain = !!emailBody?.plain;
  const bodyContent =
    viewMode === "formatted"
      ? emailBody?.html || emailBody?.plain || ""
      : emailBody?.plain || emailBody?.html || "";

  return (
    <div className="reading-content">
      <div className="reading-toolbar">
        <div className="toolbar-left">
          <button className="toolbar-icon-btn" onClick={onClose} title="Back">
            <svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
              <path d="M19 12H5M12 5l-7 7 7 7" />
            </svg>
          </button>
        </div>
        <div className="toolbar-right">
          {/* Archive (dummy) */}
          <button className="toolbar-icon-btn" title="Archive">
            <svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
              <polyline points="21 8 21 21 3 21 3 8" />
              <rect x="1" y="3" width="22" height="5" />
              <line x1="10" y1="12" x2="14" y2="12" />
            </svg>
          </button>
          {/* Delete (dummy) */}
          <button className="toolbar-icon-btn" title="Delete">
            <svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
              <polyline points="3 6 5 6 21 6" />
              <path d="M19 6l-1 14H6L5 6M10 11v6M14 11v6M9 6V4h6v2" />
            </svg>
          </button>
          {/* Mark read / unread */}
          {onToggleRead !== undefined && (
            <button className="toolbar-icon-btn" onClick={onToggleRead}
              title={isRead ? "Mark as unread" : "Mark as read"}>
              {isRead ? (
                /* Email is read — show closed envelope to mark as unread */
                <svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                  <rect x="2" y="5" width="20" height="14" rx="2" />
                  <polyline points="2,5 12,13 22,5" />
                </svg>
              ) : (
                /* Email is unread — show open envelope to mark as read */
                <svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                  <path d="M22 10V6a2 2 0 0 0-2-2H4a2 2 0 0 0-2 2v4" />
                  <path d="M2 10l10 7 10-7" />
                  <rect x="2" y="10" width="20" height="9" rx="1" />
                </svg>
              )}
            </button>
          )}
        </div>
      </div>

      <h2 className="reading-subject">{selected.subject || "(no subject)"}</h2>

      <div className="sender-card">
        <Avatar from={selected.from} size={44} />
        <div className="sender-info">
          <div className="sender-name-row">
            <strong className="sender-name">{parseSender(selected.from).name}</strong>
            <span className="sender-email">&lt;{parseSender(selected.from).email}&gt;</span>
          </div>
          <div className="sender-meta">to me · {formatDate(selected.date)}</div>
        </div>
      </div>

      <div className="reading-divider" />

      {hasHtml && hasPlain && (
        <div className="format-tabs">
          <button
            className={`format-tab${viewMode === "formatted" ? " active" : ""}`}
            onClick={() => setViewMode("formatted")}
          >
            Formatted
          </button>
          <button
            className={`format-tab${viewMode === "plain" ? " active" : ""}`}
            onClick={() => setViewMode("plain")}
          >
            Plain text
          </button>
        </div>
      )}

      <div className="reading-scroll">
        <div className="reading-body">
          {bodyLoading ? (
            <div className="body-loading">
              <div className="splash-spinner small" />
              <span>Loading…</span>
            </div>
          ) : viewMode === "formatted" && hasHtml ? (
            <iframe srcDoc={bodyContent} sandbox="allow-same-origin" className="email-iframe" title="email-body" />
          ) : (
            <pre className="email-plain">{bodyContent || "(no content)"}</pre>
          )}
        </div>

        {/* Attachments */}
        {!bodyLoading && emailBody && emailBody.attachments.length > 0 && (
          <div className="attachments-section">
            <div className="attachments-header">
              <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                <path d="M21.44 11.05l-9.19 9.19a6 6 0 0 1-8.49-8.49l9.19-9.19a4 4 0 0 1 5.66 5.66L9.41 17.41a2 2 0 0 1-2.83-2.83l8.49-8.48" />
              </svg>
              {emailBody.attachments.length} ATTACHMENT{emailBody.attachments.length > 1 ? "S" : ""}
            </div>
            <div className="attachments-grid">
              {emailBody.attachments.map(att => (
                <div key={att.id} className="attachment-chip">
                  <div className="attachment-icon">
                    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="#1a73e8" strokeWidth="2">
                      <path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z" />
                      <polyline points="14 2 14 8 20 8" />
                    </svg>
                  </div>
                  <div className="attachment-info">
                    <span className="attachment-name">{att.name}</span>
                    <span className="attachment-size">{formatFileSize(att.size)}</span>
                  </div>
                </div>
              ))}
            </div>
          </div>
        )}

        {/* Thread */}
        {thread && thread.length > 0 && (
          <div className="thread-section">
            <div className="thread-divider">
              {thread.length} earlier message{thread.length > 1 ? "s" : ""} in this conversation
            </div>
            {[...thread].reverse().map(msg => {
              const isExpanded = expandedThreadIds?.has(msg.id) ?? false;
              const threadBody = threadBodies?.[msg.id];
              return (
                <div key={msg.id} className="thread-card" onClick={() => onExpandThread?.(msg.id)}>
                  <div className="thread-card-header">
                    <Avatar from={msg.from} size={32} />
                    <div style={{ flex: 1, minWidth: 0 }}>
                      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "baseline", gap: 8 }}>
                        <span className="thread-sender">{parseSender(msg.from).name}</span>
                        <span className="email-date">{formatDate(msg.date)}</span>
                      </div>
                      {!isExpanded && <div className="thread-snippet">{msg.snippet}</div>}
                    </div>
                  </div>
                  {isExpanded && (
                    <div className="thread-card-body" onClick={e => e.stopPropagation()}>
                      {threadBody === null ? (
                        <div className="body-loading" style={{ padding: "12px 14px" }}>
                          <div className="splash-spinner small" />
                          <span>Loading…</span>
                        </div>
                      ) : threadBody ? (
                        threadBody.html
                          ? <iframe srcDoc={threadBody.html} sandbox="allow-same-origin" className="email-iframe" title="thread-body" />
                          : <pre className="email-plain">{threadBody.plain || ""}</pre>
                      ) : null}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </div>
    </div>
  );
}

// ── Gmail tab ─────────────────────────────────────────────────────────────────

function GmailTab() {
  const { accounts, currentAccount, setAccounts, setCurrentAccount, addAccount, removeAccount } =
    useAccountStore();
  const [authLoading, setAuthLoading] = useState(true);
  const [signingIn, setSigningIn] = useState(false);
  const [signInStatus, setSignInStatus] = useState<string | null>(null);
  // Email address the user types before clicking sign-in
  const [emailInput, setEmailInput] = useState("");
  const [emailInputError, setEmailInputError] = useState<string | null>(null);
  const [folder, setFolder] = useState<"inbox" | "sent">("inbox");
  const [emails, setEmails] = useState<EmailHeader[]>([]);
  const [emailsLoading, setEmailsLoading] = useState(false);
  const [selected, setSelected] = useState<EmailHeader | null>(null);
  const [emailBody, setEmailBody] = useState<EmailBody | null>(null);
  const [bodyLoading, setBodyLoading] = useState(false);
  const [viewMode, setViewMode] = useState<"formatted" | "plain">("formatted");
  const [error, setError] = useState<string | null>(null);
  const [showCompose, setShowCompose] = useState(false);
  const listRef = useRef<HTMLDivElement>(null);
  const emailInputRef = useRef<HTMLInputElement>(null);

  // On mount: try to restore an existing gws session.
  // restore_session() reads session.json files and verifies each one with gws.
  // If a valid session exists, the inbox loads without any sign-in screen.
  useEffect(() => { init(); }, []); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    if (currentAccount) loadEmails(folder);
  }, [folder, currentAccount]); // eslint-disable-line react-hooks/exhaustive-deps

  async function init() {
    setAuthLoading(true);
    try {
      // restore_session returns the email if a valid gws session exists
      const restoredEmail = await invoke<string>("restore_session");
      const accs = await invoke<string[]>("get_logged_in_accounts");
      setAccounts(accs);
      setCurrentAccount(restoredEmail);
    } catch {
      // "no_session" or any error → show the sign-in screen
    } finally {
      setAuthLoading(false);
    }
  }

  // Validate the typed email before sending to the backend.
  function validateEmail(v: string): string | null {
    const t = v.trim();
    if (!t) return "Please enter your Gmail address";
    if (!t.includes("@") || !t.split("@")[1]?.includes("."))
      return "Enter a valid email address (e.g. you@gmail.com)";
    return null;
  }

  async function signIn() {
    // Frontend validation first — instant feedback without a round-trip
    const err = validateEmail(emailInput);
    if (err) { setEmailInputError(err); emailInputRef.current?.focus(); return; }
    setEmailInputError(null);

    setSigningIn(true);
    setError(null);
    setSignInStatus("Starting…");

    // Subscribe to live step-by-step events from the Rust backend.
    // The backend emits "auth-status" at every phase so the user always
    // knows what is happening — nothing runs in a hidden terminal.
    const unlisten = await listen<string>("auth-status", (ev) => {
      setSignInStatus(ev.payload);
    });

    try {
      // authenticate() does the full 9-step flow:
      //   1. Validates email format
      //   2. Checks / installs gws CLI silently via npm
      //   3. Creates per-user isolated config directory
      //   4. Spawns `gws auth login` — reads its stdout for the OAuth URL
      //   5. Opens that URL automatically in the system browser
      //   6. Waits for gws to exit (user completes OAuth in browser)
      //   7. Verifies access with `gws gmail users getProfile`
      //   8. Writes session.json
      //   9. Fetches the first 25 inbox messages
      //
      // Returns Vec<EmailHeader> so we can render immediately.
      const inboxEmails = await invoke<EmailHeader[]>("authenticate", {
        email: emailInput.trim(),
      });

      const verifiedEmail = await invoke<string | null>("get_current_account");
      if (verifiedEmail) {
        setCurrentAccount(verifiedEmail);
        addAccount(verifiedEmail);
      }
      setEmails(inboxEmails);
      setFolder("inbox");
      setSignInStatus(null);
    } catch (e) {
      setError(String(e));
      setSignInStatus(null);
    } finally {
      unlisten();
      setSigningIn(false);
    }
  }

  async function switchAccount(email: string) {
    if (email === currentAccount) return;
    try {
      await invoke("switch_account", { email });
      setCurrentAccount(email);
      setSelected(null); setEmailBody(null); setEmails([]);
    } catch (e) { setError(String(e)); }
  }

  async function signOutAccount(email: string) {
    try {
      await invoke("logout_account", { email });
      const remaining = accounts.filter(a => a !== email);
      removeAccount(email);
      if (currentAccount === email) {
        const next = remaining[0] ?? null;
        setCurrentAccount(next);
        setEmails([]); setSelected(null); setEmailBody(null);
        if (next) await invoke("switch_account", { email: next });
      }
    } catch (e) { setError(String(e)); }
  }

  async function loadEmails(f: "inbox" | "sent") {
    setEmailsLoading(true); setError(null); setSelected(null); setEmailBody(null);
    try {
      const cmd = f === "sent" ? "fetch_gmail_sent_emails" : "fetch_emails";
      const result = await invoke<EmailHeader[]>(cmd);
      setEmails(result);
    } catch (e) { setError(String(e)); }
    finally { setEmailsLoading(false); }
  }

  async function openEmail(email: EmailHeader) {
    setSelected(email); setEmailBody(null); setBodyLoading(true); setViewMode("formatted");
    try {
      const result = await invoke<EmailBody>("fetch_email_body", { messageId: email.id });
      setEmailBody(result);
    } catch (e) { setError(String(e)); }
    finally { setBodyLoading(false); }
    if (!email.is_read) {
      invoke("mark_gmail_email_read", { messageId: email.id, isRead: true })
        .then(() => {
          setEmails(prev => prev.map(e => e.id === email.id ? { ...e, is_read: true } : e));
          setSelected(prev => prev ? { ...prev, is_read: true } : prev);
        }).catch(() => {});
    }
  }

  async function handleToggleReadGmail() {
    if (!selected) return;
    const newIsRead = !selected.is_read;
    try {
      await invoke("mark_gmail_email_read", { messageId: selected.id, isRead: newIsRead });
      setEmails(prev => prev.map(e => e.id === selected.id ? { ...e, is_read: newIsRead } : e));
      setSelected(prev => prev ? { ...prev, is_read: newIsRead } : prev);
    } catch (e) { setError(String(e)); }
  }

  if (authLoading) {
    return <div className="tab-loading"><div className="splash-spinner" /></div>;
  }

  // No session → show sign-in screen
  if (accounts.length === 0) {
    return (
      <div className="signin-screen">
        <div className="signin-card">
          <div className="signin-logo">
            <svg width="52" height="52" viewBox="0 0 48 48" fill="none">
              <rect width="48" height="48" rx="12" fill="#EA4335" />
              <path d="M8 14h32v22H8V14z" fill="white" />
              <path d="M8 14l16 13L40 14" stroke="#EA4335" strokeWidth="2.5" fill="none" />
            </svg>
          </div>
          <h1 className="signin-title">Sign in to Gmail</h1>
          <p className="signin-subtitle">Enter your Gmail address to get started</p>

          {/* Email address input — validated before any backend call */}
          <div style={{ width: "100%", marginBottom: 4 }}>
            <input
              ref={emailInputRef}
              type="email"
              className={`dialog-input${emailInputError ? " dialog-input-error" : ""}`}
              placeholder="you@gmail.com"
              value={emailInput}
              disabled={signingIn}
              onChange={e => { setEmailInput(e.target.value); setEmailInputError(null); }}
              onKeyDown={e => e.key === "Enter" && !signingIn && signIn()}
              style={{ width: "100%", boxSizing: "border-box", fontSize: 14 }}
            />
            {emailInputError && (
              <div className="dialog-error" style={{ marginTop: 6 }}>
                <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="#d93025" strokeWidth="2">
                  <circle cx="12" cy="12" r="10" /><line x1="12" y1="8" x2="12" y2="12" /><line x1="12" y1="16" x2="12.01" y2="16" />
                </svg>
                {emailInputError}
              </div>
            )}
          </div>

          {error && (
            <div className="signin-error">
              <span>{error}</span>
              <button className="icon-close" onClick={() => setError(null)}>✕</button>
            </div>
          )}

          <button
            className="signin-btn"
            onClick={signIn}
            disabled={signingIn || !emailInput.trim()}
            style={{ marginTop: 8 }}
          >
            {signingIn ? (
              <div className="splash-spinner small" style={{ width: 18, height: 18, flexShrink: 0 }} />
            ) : (
              <svg width="18" height="18" viewBox="0 0 48 48" style={{ flexShrink: 0 }}>
                <path fill="#EA4335" d="M24 9.5c3.5 0 6.6 1.2 9.1 3.2l6.8-6.8C35.8 2.5 30.3 0 24 0 14.6 0 6.6 5.4 2.7 13.3l7.9 6.1C12.5 13.1 17.8 9.5 24 9.5z" />
                <path fill="#34A853" d="M46.1 24.5c0-1.6-.1-3.1-.4-4.5H24v8.5h12.4c-.5 2.8-2.1 5.2-4.5 6.8l7 5.4C42.9 37 46.1 31.2 46.1 24.5z" />
                <path fill="#FBBC05" d="M10.6 28.6A14.6 14.6 0 0 1 9.5 24c0-1.6.3-3.1.7-4.6L2.3 13.3A24 24 0 0 0 0 24c0 3.9.9 7.5 2.7 10.7l7.9-6.1z" />
                <path fill="#4285F4" d="M24 48c6.5 0 11.9-2.1 15.9-5.8l-7-5.4c-2.1 1.4-4.8 2.2-8.9 2.2-6.2 0-11.5-3.6-13.4-9.4l-7.9 6.1C6.6 42.6 14.6 48 24 48z" />
              </svg>
            )}
            {signingIn ? (signInStatus ?? "Working…") : "Sign in with Google"}
          </button>

          {/* Live status — updates in real time from Rust auth-status events */}
          {signingIn && signInStatus && (
            <div style={{
              marginTop: 14, padding: "10px 16px",
              background: "rgba(26,115,232,0.08)", borderRadius: 8,
              fontSize: 12, color: "#1a73e8",
              display: "flex", alignItems: "center", gap: 8,
            }}>
              <div className="splash-spinner small" style={{ width: 12, height: 12, flexShrink: 0 }} />
              {signInStatus}
            </div>
          )}

          {!signingIn && (
            <p className="signin-hint">
              Your browser will open automatically for secure Google sign-in
            </p>
          )}
        </div>
      </div>
    );
  }

  return (
    <div className="tab-content">
      {error && (
        <div className="error-bar">
          <span>{error}</span>
          <button onClick={() => setError(null)}>✕</button>
        </div>
      )}
      <div className="main-layout">
        <aside className="email-list" ref={listRef}>
          <div className="email-list-header">

            {/* Account switcher */}
            <div className="account-switcher">
              {accounts.map(acc => (
                <div
                  key={acc}
                  className={`account-item${acc === currentAccount ? " active" : ""}`}
                  onClick={() => switchAccount(acc)}
                >
                  <Avatar from={acc} size={26} />
                  <span className="account-email">{acc}</span>
                  <button
                    className="account-signout"
                    title="Sign out"
                    onClick={e => { e.stopPropagation(); signOutAccount(acc); }}
                  >✕</button>
                </div>
              ))}
              <button className="btn-add-account" onClick={signIn} disabled={signingIn}>
                {signingIn ? "Opening browser…" : "+ Add Account"}
              </button>
            </div>

            <div className="header-row2" style={{ marginTop: 6 }}>
              <button className="btn-outline small" onClick={() => loadEmails(folder)} disabled={emailsLoading}>
                {emailsLoading ? "…" : "Refresh"}
              </button>
              <button className="btn-compose" onClick={() => setShowCompose(true)}>
                <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2">
                  <path d="M11 4H4a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7" />
                  <path d="M18.5 2.5a2.121 2.121 0 0 1 3 3L12 15l-4 1 1-4 9.5-9.5z" />
                </svg>
                Compose
              </button>
            </div>
          </div>

          <div style={{ display: "flex", gap: 6, padding: "8px 12px", borderBottom: "1px solid #e0e0e0" }}>
            <button className={`btn-folder${folder === "inbox" ? " active" : ""}`} onClick={() => setFolder("inbox")}>Inbox</button>
            <button className={`btn-folder${folder === "sent" ? " active" : ""}`} onClick={() => setFolder("sent")}>Sent</button>
          </div>

          {emailsLoading ? (
            <div className="list-placeholder"><div className="splash-spinner small" /></div>
          ) : emails.length === 0 ? (
            <div className="list-placeholder">No emails found</div>
          ) : (
            emails.map((email) => (
              <div
                key={email.id}
                className={`email-item${selected?.id === email.id ? " active" : ""}${!email.is_read ? " unread" : ""}`}
                onClick={() => openEmail(email)}
              >
                <Avatar from={email.from} size={40} />
                <div className="email-item-body">
                  <div className="email-item-row1">
                    <span className={`email-sender${!email.is_read ? " bold" : ""}`}>
                      {folder === "sent" ? "To: " : ""}{parseSender(email.from).name}
                    </span>
                    <span className="email-date">{formatDate(email.date)}</span>
                  </div>
                  <div className={`email-subject${!email.is_read ? " bold" : ""}`}>{email.subject || "(no subject)"}</div>
                  <div className="email-snippet">{email.snippet}</div>
                </div>
                {!email.is_read && <div className="unread-dot" />}
              </div>
            ))
          )}
        </aside>

        <main className="reading-pane">
          <ReadingPane
            selected={selected}
            emailBody={emailBody}
            bodyLoading={bodyLoading}
            viewMode={viewMode}
            setViewMode={setViewMode}
            onClose={() => { setSelected(null); setEmailBody(null); }}
            isRead={selected?.is_read}
            onToggleRead={handleToggleReadGmail}
          />
        </main>
      </div>

      {showCompose && (
        <ComposeModal provider="gmail" onClose={() => setShowCompose(false)} />
      )}
    </div>
  );
}

// ── Outlook tab ───────────────────────────────────────────────────────────────

const DEFAULT_OUTLOOK_MAILBOX = "agentzeusacs@ie.gt.com";

function OutlookTab() {
  const [folder, setFolder] = useState<"inbox" | "sent">("inbox");
  const [emails, setEmails] = useState<OutlookEmail[]>([]);
  const [loading, setLoading] = useState(true);
  const [selected, setSelected] = useState<OutlookEmail | null>(null);
  const [emailBody, setEmailBody] = useState<EmailBody | null>(null);
  const [bodyLoading, setBodyLoading] = useState(false);
  const [viewMode, setViewMode] = useState<"formatted" | "plain">("formatted");
  const [error, setError] = useState<string | null>(null);
  const [showCompose, setShowCompose] = useState(false);
  const [thread, setThread] = useState<OutlookEmail[]>([]);
  const [threadBodies, setThreadBodies] = useState<Record<string, EmailBody | null>>({});
  const [expandedThreadIds, setExpandedThreadIds] = useState<Set<string>>(new Set());
  const [mailbox, setMailbox] = useState(DEFAULT_OUTLOOK_MAILBOX);
  const [showChangeEmail, setShowChangeEmail] = useState(false);
  const [inputEmail, setInputEmail] = useState("");
  const [dialogError, setDialogError] = useState<string | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  useEffect(() => { loadEmails(folder, mailbox); }, [folder]); // eslint-disable-line react-hooks/exhaustive-deps

  async function loadEmails(f: "inbox" | "sent", mb: string) {
    setLoading(true); setError(null); setSelected(null); setEmailBody(null);
    setThread([]); setThreadBodies({}); setExpandedThreadIds(new Set());
    try {
      const cmd = f === "sent" ? "fetch_outlook_sent_emails" : "fetch_outlook_emails";
      const result = await invoke<OutlookEmail[]>(cmd, { mailbox: mb });
      setEmails(result);
    } catch (e) { setError(String(e)); }
    finally { setLoading(false); }
  }

  const GMAIL_DOMAINS = ["gmail.com", "googlemail.com", "yahoo.com", "icloud.com", "me.com", "mac.com"];

  function isMicrosoftEmail(email: string): boolean {
    const domain = email.split("@")[1]?.toLowerCase() ?? "";
    return !GMAIL_DOMAINS.includes(domain);
  }

  function handleChangeEmail() {
    const trimmed = inputEmail.trim();
    if (!trimmed) return;
    if (!trimmed.includes("@")) {
      setDialogError("Please enter a valid email address.");
      return;
    }
    if (!isMicrosoftEmail(trimmed)) {
      setDialogError("Microsoft Graph API only supports Outlook / Exchange / Azure AD emails. Gmail and other providers are not supported.");
      return;
    }
    setDialogError(null);
    setMailbox(trimmed);
    setShowChangeEmail(false);
    setInputEmail("");
    loadEmails(folder, trimmed);
  }

  function openChangeDialog() {
    setInputEmail(mailbox);
    setDialogError(null);
    setShowChangeEmail(true);
    // Focus after render
    setTimeout(() => inputRef.current?.focus(), 50);
  }

  async function openEmail(email: OutlookEmail) {
    setSelected(email); setEmailBody(null); setBodyLoading(true); setViewMode("formatted");
    setThread([]); setThreadBodies({}); setExpandedThreadIds(new Set());
    try {
      const result = await invoke<EmailBody>("fetch_outlook_email_body", { messageId: email.id, mailbox });
      setEmailBody(result);
    } catch (e) { setError(String(e)); }
    finally { setBodyLoading(false); }

    if (!email.is_read) {
      invoke("mark_outlook_email_read", { messageId: email.id, isRead: true, mailbox })
        .then(() => {
          setEmails(prev => prev.map(e => e.id === email.id ? { ...e, is_read: true } : e));
          setSelected(prev => prev ? { ...prev, is_read: true } : prev);
        })
        .catch(() => {});
    }

    if (email.conversation_id) {
      try {
        const msgs = await invoke<OutlookEmail[]>("fetch_outlook_thread", {
          conversationId: email.conversation_id,
          mailbox,
        });
        setThread(msgs.filter(m => m.id !== email.id));
      } catch { /* thread is non-critical */ }
    }
  }

  async function handleToggleRead() {
    if (!selected) return;
    const newIsRead = !selected.is_read;
    try {
      await invoke("mark_outlook_email_read", { messageId: selected.id, isRead: newIsRead, mailbox });
      setEmails(prev => prev.map(e => e.id === selected.id ? { ...e, is_read: newIsRead } : e));
      setSelected(prev => prev ? { ...prev, is_read: newIsRead } : prev);
    } catch (e) { setError(String(e)); }
  }

  async function handleExpandThread(messageId: string) {
    setExpandedThreadIds(prev => {
      const next = new Set(prev);
      if (next.has(messageId)) { next.delete(messageId); return next; }
      next.add(messageId);
      return next;
    });
    if (threadBodies[messageId] !== undefined) return;
    setThreadBodies(prev => ({ ...prev, [messageId]: null }));
    try {
      const body = await invoke<EmailBody>("fetch_outlook_email_body", { messageId, mailbox });
      setThreadBodies(prev => ({ ...prev, [messageId]: body }));
    } catch { /* ignore */ }
  }

  return (
    <div className="tab-content">
      {error && (
        <div className="error-bar">
          <span>{error}</span>
          <button onClick={() => setError(null)}>✕</button>
        </div>
      )}

      {/* Change Email Dialog */}
      {showChangeEmail && (
        <div className="dialog-overlay" onClick={() => { setShowChangeEmail(false); setDialogError(null); }}>
          <div className="dialog-box" onClick={e => e.stopPropagation()}>
            <div className="dialog-header">
              <span className="dialog-title">Change Mailbox</span>
              <button className="icon-close" onClick={() => { setShowChangeEmail(false); setDialogError(null); }}>✕</button>
            </div>
            <p className="dialog-subtitle">Enter an Outlook / Exchange / Azure AD email address:</p>
            <input
              ref={inputRef}
              className={`dialog-input${dialogError ? " dialog-input-error" : ""}`}
              type="text"
              placeholder="user@company.com"
              value={inputEmail}
              onChange={e => { setInputEmail(e.target.value); setDialogError(null); }}
              onKeyDown={e => e.key === "Enter" && handleChangeEmail()}
            />
            {dialogError && (
              <div className="dialog-error">
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="#d93025" strokeWidth="2">
                  <circle cx="12" cy="12" r="10" />
                  <line x1="12" y1="8" x2="12" y2="12" />
                  <line x1="12" y1="16" x2="12.01" y2="16" />
                </svg>
                {dialogError}
              </div>
            )}
            <div className="dialog-note">
              <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="#0078D4" strokeWidth="2">
                <circle cx="12" cy="12" r="10" />
                <line x1="12" y1="16" x2="12" y2="12" />
                <line x1="12" y1="8" x2="12.01" y2="8" />
              </svg>
              Only Microsoft / Outlook / Exchange emails are supported. Gmail addresses will not work.
            </div>
            <div className="dialog-footer">
              <button className="btn-outline small" onClick={() => { setShowChangeEmail(false); setDialogError(null); }}>Cancel</button>
              <button className="btn-compose" onClick={handleChangeEmail} disabled={!inputEmail.trim()}>
                Load Emails
              </button>
            </div>
          </div>
        </div>
      )}

      <div className="main-layout">
        <aside className="email-list" ref={listRef}>
          <div className="email-list-header">
            <div className="header-row1">
              <span className="inbox-label" title={mailbox}>
                <span className="outlook-dot" />
                <span className="mailbox-text">{mailbox}</span>
              </span>
              <button
                className="btn-change-email"
                onClick={openChangeDialog}
                title="Change mailbox"
              >
                <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                  <path d="M11 4H4a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7" />
                  <path d="M18.5 2.5a2.121 2.121 0 0 1 3 3L12 15l-4 1 1-4 9.5-9.5z" />
                </svg>
                Change
              </button>
            </div>
            <div className="header-row2">
              <button className="btn-outline small" onClick={() => loadEmails(folder, mailbox)} disabled={loading}>
                {loading ? "…" : "Refresh"}
              </button>
              <button className="btn-compose" onClick={() => setShowCompose(true)}>
                <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2">
                  <path d="M11 4H4a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7" />
                  <path d="M18.5 2.5a2.121 2.121 0 0 1 3 3L12 15l-4 1 1-4 9.5-9.5z" />
                </svg>
                Compose
              </button>
            </div>
          </div>

          {/* Folder tabs */}
          <div style={{ display: "flex", gap: 6, padding: "8px 12px", borderBottom: "1px solid #e0e0e0" }}>
            <button
              className={`btn-folder${folder === "inbox" ? " active" : ""}`}
              onClick={() => setFolder("inbox")}
            >
              Inbox
            </button>
            <button
              className={`btn-folder${folder === "sent" ? " active" : ""}`}
              onClick={() => setFolder("sent")}
            >
              Sent
            </button>
          </div>

          {loading ? (
            <div className="list-placeholder"><div className="splash-spinner small" /></div>
          ) : emails.length === 0 ? (
            <div className="list-placeholder">No emails found</div>
          ) : (
            emails.map((email) => (
              <div
                key={email.id}
                className={`email-item${selected?.id === email.id ? " active" : ""}${!email.is_read ? " unread" : ""}`}
                onClick={() => openEmail(email)}
              >
                <Avatar from={email.from} size={40} />
                <div className="email-item-body">
                  <div className="email-item-row1">
                    <span className={`email-sender${!email.is_read ? " bold" : ""}`}>
                      {folder === "sent" ? "To: " : ""}{parseSender(email.from).name}
                    </span>
                    <span className="email-date">{formatDate(email.date)}</span>
                  </div>
                  <div className={`email-subject${!email.is_read ? " bold" : ""}`}>
                    {email.subject || "(no subject)"}
                  </div>
                  <div className="email-snippet">{email.snippet}</div>
                </div>
                {!email.is_read && <div className="unread-dot" />}
              </div>
            ))
          )}
        </aside>

        <main className="reading-pane">
          <ReadingPane
            selected={selected}
            emailBody={emailBody}
            bodyLoading={bodyLoading}
            viewMode={viewMode}
            setViewMode={setViewMode}
            onClose={() => { setSelected(null); setEmailBody(null); setThread([]); setThreadBodies({}); setExpandedThreadIds(new Set()); }}
            thread={thread}
            threadBodies={threadBodies}
            expandedThreadIds={expandedThreadIds}
            onExpandThread={handleExpandThread}
            isRead={selected?.is_read}
            onToggleRead={handleToggleRead}
          />
        </main>
      </div>

      {showCompose && (
        <ComposeModal onClose={() => setShowCompose(false)} />
      )}
    </div>
  );
}

// ── Root App ──────────────────────────────────────────────────────────────────

export default function App() {
  const [activeTab, setActiveTab] = useState<"gmail" | "outlook">("outlook");

  return (
    <div className="app">
      <header className="app-header">
        <div className="app-header-left">
          {activeTab === "gmail" ? (
            <svg width="22" height="22" viewBox="0 0 48 48" fill="none">
              <rect width="48" height="48" rx="8" fill="#EA4335" />
              <path d="M8 14h32v22H8V14z" fill="white" />
              <path d="M8 14l16 13L40 14" stroke="#EA4335" strokeWidth="2" fill="none" />
            </svg>
          ) : (
            <svg width="22" height="22" viewBox="0 0 48 48" fill="none">
              <rect width="48" height="48" rx="8" fill="#0078D4" />
              <path d="M8 14h32v22H8V14z" fill="white" />
              <path d="M8 14l16 13L40 14" stroke="#0078D4" strokeWidth="2" fill="none" />
            </svg>
          )}
          <span className="app-title">MailFusion</span>
        </div>

        {/* Tab switcher */}
        <div className="tab-bar">
          <button
            className={`tab-btn${activeTab === "outlook" ? " active" : ""}`}
            onClick={() => setActiveTab("outlook")}
          >
            <svg width="14" height="14" viewBox="0 0 48 48" fill="none">
              <rect width="48" height="48" rx="4" fill={activeTab === "outlook" ? "#0078D4" : "#9aa0a6"} />
              <path d="M8 14h32v22H8V14z" fill="white" />
              <path d="M8 14l16 13L40 14" stroke={activeTab === "outlook" ? "#0078D4" : "#9aa0a6"} strokeWidth="2" fill="none" />
            </svg>
            Outlook
          </button>
          <button
            className={`tab-btn${activeTab === "gmail" ? " active" : ""}`}
            onClick={() => setActiveTab("gmail")}
          >
            <svg width="14" height="14" viewBox="0 0 48 48" fill="none">
              <rect width="48" height="48" rx="4" fill={activeTab === "gmail" ? "#EA4335" : "#9aa0a6"} />
              <path d="M8 14h32v22H8V14z" fill="white" />
              <path d="M8 14l16 13L40 14" stroke={activeTab === "gmail" ? "#EA4335" : "#9aa0a6"} strokeWidth="2" fill="none" />
            </svg>
            Gmail
          </button>
        </div>
      </header>

      {activeTab === "outlook" ? <OutlookTab /> : <GmailTab />}
    </div>
  );
}
