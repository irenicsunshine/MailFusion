import { useState, useEffect, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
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

/// Intercept all link clicks inside an email iframe and open them in the
/// system browser via the Tauri opener plugin.
/// Must run in the parent (React) context because the iframe sandbox does not
/// allow scripts or popups.
function setupIframeLinks(iframe: HTMLIFrameElement) {
  const doc = iframe.contentDocument;
  if (!doc) return;
  doc.querySelectorAll<HTMLAnchorElement>("a[href]").forEach((link) => {
    link.addEventListener("click", (e) => {
      e.preventDefault();
      e.stopPropagation();
      const href = link.getAttribute("href") ?? "";
      if (href) openUrl(href).catch(() => {});
    });
  });
}

function formatFileSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function downloadBlob(base64: string, name: string, contentType: string) {
  try {
    const binary = atob(base64);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
    const blob = new Blob([bytes], { type: contentType });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url; a.download = name;
    document.body.appendChild(a);
    a.click();
    document.body.removeChild(a);
    URL.revokeObjectURL(url);
  } catch {
    // fallback: data URI
    const a = document.createElement("a");
    a.href = `data:${contentType};base64,${base64}`;
    a.download = name;
    document.body.appendChild(a);
    a.click();
    document.body.removeChild(a);
  }
}

function extractBodyContent(html: string): string {
  // If a full HTML document, pull out only the <body> inner content
  const bodyMatch = html.match(/<body[^>]*>([\s\S]*?)<\/body>/i);
  if (bodyMatch) return bodyMatch[1];
  // Strip any remaining <html>/<head>/<body> wrappers but keep inner content
  return html.replace(/<\/?(html|head|body)[^>]*>/gi, "");
}

function buildQuotedBody(msg: ThreadItem, body: EmailBody | null | undefined): string {
  let content = "";
  if (body?.plain) {
    // Plain text is safest in a contentEditable div — escape HTML entities and convert newlines
    const escaped = body.plain
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/\n/g, "<br>");
    content = `<div style="font-family:inherit;font-size:13px">${escaped}</div>`;
  } else if (body?.html) {
    content = extractBodyContent(body.html);
  }
  return (
    `<br><br>` +
    `<div style="border-left:2px solid #dadce0;padding-left:12px;color:#5f6368;margin-top:8px">` +
    `<div style="margin-bottom:6px;font-size:12px;color:#80868b">` +
    `On ${formatDate(msg.date)}, <b>${msg.from}</b> wrote:</div>` +
    content +
    `</div>`
  );
}

// ── Thread message type ───────────────────────────────────────────────────────

type ThreadItem = { id: string; from: string; to?: string; date: string; subject: string; snippet: string; is_read?: boolean };

// ── Thread message row/card ───────────────────────────────────────────────────

function GmailThreadMsg({
  msg, expanded, body, onToggle, onReply, onDownloadAttachment,
}: {
  msg: ThreadItem;
  expanded: boolean;
  body: EmailBody | null | undefined;
  onToggle: () => void;
  onReply?: () => void;
  onDownloadAttachment?: (attId: string, name: string, contentType: string) => Promise<void>;
}) {
  const [downloadingIds, setDownloadingIds] = useState<Set<string>>(new Set());
  const { name: fromName, email: fromEmail } = parseSender(msg.from);
  const isUnread = msg.is_read === false;

  if (!expanded) {
    return (
      <div onClick={onToggle} className="tmsg-row">
        <Avatar from={msg.from} size={32} />
        <span className={`tmsg-sender${isUnread ? " tmsg-sender--unread" : ""}`}>{fromName}</span>
        <span className="tmsg-snippet">{msg.snippet}</span>
        <span className="tmsg-date">{formatDate(msg.date)}</span>
        {isUnread && <div className="tmsg-unread-dot" />}
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" className="tmsg-chevron">
          <polyline points="6 9 12 15 18 9" />
        </svg>
      </div>
    );
  }

  return (
    <div className="tmsg-card">
      <div onClick={onToggle} className="tmsg-card-header">
        <Avatar from={msg.from} size={40} />
        <div className="tmsg-card-meta">
          <div className="tmsg-card-meta-top">
            <span className="tmsg-card-name">{fromName}</span>
            <span className="tmsg-card-email">&lt;{fromEmail}&gt;</span>
            <span className="tmsg-card-date">{formatDate(msg.date)}</span>
          </div>
          {msg.to && <div className="tmsg-card-to">to {msg.to}</div>}
        </div>
        <div className="tmsg-card-actions" onClick={e => e.stopPropagation()}>
          <button className="toolbar-icon-btn" title="Reply" onClick={() => onReply?.()}>
            <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
              <polyline points="9 17 4 12 9 7" /><path d="M20 18v-2a4 4 0 0 0-4-4H4" />
            </svg>
          </button>
          <button className="toolbar-icon-btn" title="More">
            <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
              <circle cx="12" cy="5" r="1.5" fill="currentColor" stroke="none" />
              <circle cx="12" cy="12" r="1.5" fill="currentColor" stroke="none" />
              <circle cx="12" cy="19" r="1.5" fill="currentColor" stroke="none" />
            </svg>
          </button>
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" style={{ color: 'var(--text-faint)', marginLeft: 2 }}>
            <polyline points="18 15 12 9 6 15" />
          </svg>
        </div>
      </div>

      <div className="tmsg-card-body" onClick={e => e.stopPropagation()}>
        {body === null ? (
          <div className="body-loading">
            <div className="splash-spinner small" /><span>Loading…</span>
          </div>
        ) : body ? (
          <>
            {body.html ? (
              <iframe
                srcDoc={body.html}
                className="tmsg-iframe"
                sandbox="allow-same-origin allow-popups allow-popups-to-escape-sandbox"
                title="email-body"
                onLoad={e => {
                  const f = e.currentTarget;
                  setupIframeLinks(f);
                  try {
                    const doc = f.contentDocument;
                    if (doc) {
                      const style = doc.createElement('style');
                      style.textContent = 'html,body{overflow:hidden!important;margin:0;padding:0;}';
                      (doc.head || doc.documentElement).appendChild(style);
                    }
                    const h = f.contentDocument?.documentElement?.scrollHeight
                      ?? f.contentDocument?.body?.scrollHeight ?? 0;
                    if (h > 0) f.style.height = h + 24 + 'px';
                  } catch { /* cross-origin guard */ }
                }}
              />
            ) : (
              <pre className="email-plain">{body.plain || ""}</pre>
            )}
            {body.attachments.length > 0 && (
              <div className="attachments-section">
                <div className="attachments-header">
                  <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                    <path d="M21.44 11.05l-9.19 9.19a6 6 0 0 1-8.49-8.49l9.19-9.19a4 4 0 0 1 5.66 5.66L9.41 17.41a2 2 0 0 1-2.83-2.83l8.49-8.48" />
                  </svg>
                  {body.attachments.length} ATTACHMENT{body.attachments.length > 1 ? "S" : ""}
                </div>
                <div className="attachments-grid">
                  {body.attachments.map(att => {
                    const isDownloading = downloadingIds.has(att.id);
                    return (
                      <div
                        key={att.id}
                        className={`attachment-chip${onDownloadAttachment ? " attachment-chip--clickable" : ""}`}
                        onClick={async () => {
                          if (!onDownloadAttachment || isDownloading) return;
                          setDownloadingIds(prev => new Set(prev).add(att.id));
                          try {
                            await onDownloadAttachment(att.id, att.name, att.content_type);
                          } finally {
                            setDownloadingIds(prev => { const s = new Set(prev); s.delete(att.id); return s; });
                          }
                        }}
                        title={onDownloadAttachment ? `Download ${att.name}` : att.name}
                      >
                        <div className="attachment-icon">
                          {isDownloading ? (
                            <div className="splash-spinner small" style={{ width: 14, height: 14, borderWidth: 2 }} />
                          ) : (
                            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="#1a73e8" strokeWidth="2">
                              <path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z" />
                              <polyline points="14 2 14 8 20 8" />
                            </svg>
                          )}
                        </div>
                        <div className="attachment-info">
                          <span className="attachment-name">{att.name}</span>
                          <span className="attachment-size">{formatFileSize(att.size)}</span>
                        </div>
                        {onDownloadAttachment && !isDownloading && (
                          <svg className="attachment-download-icon" width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                            <path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" />
                            <polyline points="7 10 12 15 17 10" />
                            <line x1="12" y1="15" x2="12" y2="3" />
                          </svg>
                        )}
                      </div>
                    );
                  })}
                </div>
              </div>
            )}
          </>
        ) : null}
      </div>
    </div>
  );
}

// ── Reading pane (shared between Gmail + Outlook) ────────────────────────────

type ComposeInitial = { to: string; subject: string; body: string; quote?: string };

function ReadingPane({
  selected,
  onClose,
  thread,
  threadBodies,
  expandedThreadIds,
  onExpandThread,
  isRead,
  onToggleRead,
  onReply,
  onReplyAll,
  onForward,
  onDownloadAttachment,
}: {
  selected: { subject: string; from: string; date: string } | null;
  onClose: () => void;
  thread?: ThreadItem[];
  threadBodies?: Record<string, EmailBody | null>;
  expandedThreadIds?: Set<string>;
  onExpandThread?: (id: string) => void;
  isRead?: boolean;
  onToggleRead?: () => void;
  onReply?: (d: ComposeInitial) => void;
  onReplyAll?: (d: ComposeInitial) => void;
  onForward?: (d: ComposeInitial) => void;
  onDownloadAttachment?: (messageId: string, attId: string, name: string, contentType: string) => Promise<void>;
}) {
  const [showAllThread, setShowAllThread] = useState(false);
  useEffect(() => { setShowAllThread(false); }, [thread]);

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

      <h2 className="reading-subject">
        {selected.subject || "(no subject)"}
        {thread && thread.length > 1 && (
          <span className="thread-count-badge">{thread.length}</span>
        )}
      </h2>

      <div className="reading-scroll">
        {thread && thread.length > 0 ? (
          <div className="thread-section">
            {(() => {
              if (!selected) return null;
              const COLLAPSE_AT = 3; // show count button when more than this many messages
              const shouldCollapse = thread.length > COLLAPSE_AT && !showAllThread;
              const hiddenCount = thread.length - 2;
              const msgs = shouldCollapse
                ? [thread[0], null, thread[thread.length - 1]]
                : thread;
              return msgs.map((msg) => {
                if (msg === null) {
                  // Count pill — expands all hidden messages
                  return (
                    <button key="__count" className="thread-collapse-btn" onClick={() => setShowAllThread(true)}>
                      {hiddenCount}
                    </button>
                  );
                }
                return (
                  <GmailThreadMsg
                    key={msg.id}
                    msg={msg}
                    expanded={expandedThreadIds?.has(msg.id) ?? false}
                    body={threadBodies?.[msg.id]}
                    onToggle={() => onExpandThread?.(msg.id)}
                    onReply={() => {
                      const replySubject = selected.subject.startsWith("Re:") ? selected.subject : `Re: ${selected.subject}`;
                      onReply?.({ to: parseSender(msg.from).email, subject: replySubject, body: "", quote: buildQuotedBody(msg, threadBodies?.[msg.id]) });
                    }}
                    onDownloadAttachment={onDownloadAttachment
                      ? (attId, name, ct) => onDownloadAttachment(msg.id, attId, name, ct)
                      : undefined}
                  />
                );
              });
            })()}
          </div>
        ) : (
          <div className="body-loading">
            <div className="splash-spinner small" />
            <span>Loading…</span>
          </div>
        )}
      </div>

      {/* Reply bar */}
      {(() => {
        if (!selected) return null;
        const latestMsg = thread?.[thread.length - 1];
        const latestTo = latestMsg?.to ?? "";
        const replyAllRecipients = latestTo.split(",").map(s => s.trim()).filter(Boolean);
        const showReplyAll = replyAllRecipients.length > 1;
        const senderName = parseSender(selected.from).name;

        const doReply = () => {
          if (!latestMsg) return;
          const subject = selected.subject.startsWith("Re:") ? selected.subject : `Re: ${selected.subject}`;
          onReply?.({ to: parseSender(latestMsg.from).email, subject, body: "", quote: buildQuotedBody(latestMsg, threadBodies?.[latestMsg.id]) });
        };
        const doReplyAll = () => {
          if (!latestMsg) return;
          const subject = selected.subject.startsWith("Re:") ? selected.subject : `Re: ${selected.subject}`;
          const fromEmail = parseSender(latestMsg.from).email;
          const allTo = [fromEmail, ...replyAllRecipients].filter((e, i, a) => a.indexOf(e) === i).join(", ");
          onReplyAll?.({ to: allTo, subject, body: "", quote: buildQuotedBody(latestMsg, threadBodies?.[latestMsg.id]) });
        };
        const doForward = () => {
          if (!latestMsg) return;
          const subject = selected.subject.startsWith("Fwd:") ? selected.subject : `Fwd: ${selected.subject}`;
          onForward?.({ to: "", subject, body: "", quote: buildQuotedBody(latestMsg, threadBodies?.[latestMsg.id]) });
        };

        return (
          <div className="reply-bar">
            <div className="reply-bar-actions-row">
              <button className="reply-action-btn" onClick={doReply}>
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                  <polyline points="9 17 4 12 9 7" /><path d="M20 18v-2a4 4 0 0 0-4-4H4" />
                </svg>
                Reply
              </button>
              {showReplyAll && (
                <button className="reply-action-btn" onClick={doReplyAll}>
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                    <polyline points="7 17 2 12 7 7" /><polyline points="13 17 8 12 13 7" />
                    <path d="M22 18v-2a4 4 0 0 0-4-4H8" />
                  </svg>
                  Reply to All
                </button>
              )}
              <button className="reply-action-btn" onClick={doForward}>
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                  <polyline points="15 17 20 12 15 7" /><path d="M4 18v-2a4 4 0 0 1 4-4h12" />
                </svg>
                Forward
              </button>
            </div>
            {showReplyAll && (
              <p className="reply-bar-recipients">
                To: {replyAllRecipients.slice(0, 3).join(", ")}
                {replyAllRecipients.length > 3 && ` +${replyAllRecipients.length - 3} more`}
              </p>
            )}
            {!showReplyAll && (
              <p className="reply-bar-prompt-small">Replying to {senderName}</p>
            )}
          </div>
        );
      })()}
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
  const [folder, setFolder] = useState<"inbox" | "sent">("inbox");
  const [emails, setEmails] = useState<EmailHeader[]>([]);
  const [emailsLoading, setEmailsLoading] = useState(false);
  const [selected, setSelected] = useState<EmailHeader | null>(null);
  const [thread, setThread] = useState<ThreadItem[]>([]);
  const [threadBodies, setThreadBodies] = useState<Record<string, EmailBody | null>>({});
  const [expandedThreadIds, setExpandedThreadIds] = useState<Set<string>>(new Set());
  const [error, setError] = useState<string | null>(null);
  const [showCompose, setShowCompose] = useState(false);
  const [composeInitial, setComposeInitial] = useState<ComposeInitial | null>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const [lastRefreshed, setLastRefreshed] = useState<Date | null>(null);
  const [silentRefreshing, setSilentRefreshing] = useState(false);
  const refreshTimerRef = useRef<ReturnType<typeof setInterval> | null>(null);
  const silentRefreshRef = useRef<() => void>(() => {});
  const isRefreshingRef = useRef(false);
  const [searchQuery, setSearchQuery] = useState("");

  const REFRESH_MS = 2 * 60 * 1000; // 2 minutes

  // On mount: try to restore an existing gws session.
  // restore_session() reads session.json files and verifies each one with gws.
  // If a valid session exists, the inbox loads without any sign-in screen.
  useEffect(() => { init(); }, []); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    if (currentAccount) loadEmails(folder);
  }, [folder, currentAccount]); // eslint-disable-line react-hooks/exhaustive-deps

  // Keep the refresh callback in sync with the latest closure on every render.
  // This lets the stable interval below always see fresh state without restarting.
  useEffect(() => {
    silentRefreshRef.current = async () => {
      if (!currentAccount || isRefreshingRef.current) return;
      isRefreshingRef.current = true;
      setSilentRefreshing(true);
      try {
        const cmd = folder === "sent" ? "fetch_gmail_sent_emails" : "fetch_emails";
        const result = await invoke<EmailHeader[]>(cmd);
        setEmails(result);
        setLastRefreshed(new Date());
      } catch { /* silent — don't surface background errors */ }
      finally { setSilentRefreshing(false); isRefreshingRef.current = false; }
    };
  });

  // Stable interval — starts once per account, never restarts on folder change.
  // The ref above ensures the callback always uses the current folder/state.
  useEffect(() => {
    if (!currentAccount) return;
    const id = setInterval(() => silentRefreshRef.current(), REFRESH_MS);
    refreshTimerRef.current = id;
    return () => clearInterval(id);
  }, [currentAccount]); // eslint-disable-line react-hooks/exhaustive-deps

  function silentRefresh() {
    silentRefreshRef.current();
  }

  function fmtRefreshed(d: Date): string {
    return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  }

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

  async function signIn() {
    setSigningIn(true);
    setError(null);
    setSignInStatus("Starting…");

    const unlisten = await listen<string>("auth-status", (ev) => {
      setSignInStatus(ev.payload);
    });

    try {
      // authenticate() installs gws + gcloud, opens the browser for Google
      // sign-in (no email required — user picks their account), creates a
      // dedicated GCP project + OAuth credentials via `gws auth setup`, and
      // returns the inbox.
      const inboxEmails = await invoke<EmailHeader[]>("authenticate");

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
      setSelected(null); setThread([]); setThreadBodies({}); setExpandedThreadIds(new Set()); setEmails([]);
    } catch (e) { setError(String(e)); }
  }

  async function signOutAccount(email: string) {
    try {
      await invoke("sign_out", { email });
      const remaining = accounts.filter(a => a !== email);
      removeAccount(email);
      if (currentAccount === email) {
        const next = remaining[0] ?? null;
        setCurrentAccount(next);
        setEmails([]); setSelected(null); setThread([]); setThreadBodies({}); setExpandedThreadIds(new Set());
        if (next) await invoke("switch_account", { email: next });
      }
    } catch (e) { setError(String(e)); }
  }

  async function loadEmails(f: "inbox" | "sent") {
    setEmailsLoading(true); setError(null); setSelected(null); setThread([]); setThreadBodies({}); setExpandedThreadIds(new Set());
    try {
      const cmd = f === "sent" ? "fetch_gmail_sent_emails" : "fetch_emails";
      const result = await invoke<EmailHeader[]>(cmd);
      setEmails(result);
      setLastRefreshed(new Date());
    } catch (e) { setError(String(e)); }
    finally { setEmailsLoading(false); }
  }

  async function openEmail(email: EmailHeader) {
    // Optimistic mark-as-read immediately so the UI reflects it right away
    const readEmail = { ...email, is_read: true };
    setSelected(readEmail);
    setEmails(prev => prev.map(e => e.id === email.id ? readEmail : e));
    setThread([{ id: readEmail.id, from: readEmail.from, date: readEmail.date, subject: readEmail.subject, snippet: readEmail.snippet, is_read: true }]);
    setThreadBodies({ [email.id]: null });
    setExpandedThreadIds(new Set([email.id]));
    try {
      const result = await invoke<EmailBody>("fetch_email_body", { messageId: email.id });
      setThreadBodies({ [email.id]: result });
    } catch (e) { setError(String(e)); }
    // Sync read state to server in background (fire-and-forget)
    if (!email.is_read) {
      invoke("mark_gmail_email_read", { messageId: email.id, isRead: true }).catch(() => {});
    }
  }

  function handleExpandThreadGmail(messageId: string) {
    setExpandedThreadIds(prev => {
      const next = new Set(prev);
      if (next.has(messageId)) { next.delete(messageId); return next; }
      next.add(messageId);
      return next;
    });
  }

  function handleToggleReadGmail() {
    if (!selected) return;
    const newIsRead = !selected.is_read;
    // Optimistic update — fire and forget, no rollback (matches graphPatch silent-fail pattern)
    setEmails(prev => prev.map(e => e.id === selected.id ? { ...e, is_read: newIsRead } : e));
    setSelected(prev => prev ? { ...prev, is_read: newIsRead } : prev);
    invoke("mark_gmail_email_read", { messageId: selected.id, isRead: newIsRead }).catch(() => {});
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
          <p className="signin-subtitle">
            Click below to sign in with Google — a dedicated Cloud app will be created automatically for your account
          </p>

          {error && (
            <div className="signin-error">
              <span>{error}</span>
              <button className="icon-close" onClick={() => setError(null)}>✕</button>
            </div>
          )}

          <button
            className="signin-btn"
            onClick={signIn}
            disabled={signingIn}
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
            {signingIn ? (signInStatus ?? "Working…") : "Set up & Sign in"}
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
              <div className="refresh-group">
                <button
                  className="btn-refresh"
                  title="Refresh inbox"
                  disabled={emailsLoading || silentRefreshing}
                  onClick={() => { silentRefresh(); if (refreshTimerRef.current) { clearInterval(refreshTimerRef.current); refreshTimerRef.current = setInterval(() => silentRefreshRef.current(), REFRESH_MS); } }}
                >
                  <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2"
                    className={silentRefreshing ? "spin-icon" : ""}>
                    <polyline points="1 4 1 10 7 10" />
                    <path d="M3.51 15a9 9 0 1 0 .49-3.51" />
                  </svg>
                </button>
                {silentRefreshing
                  ? <span className="last-refreshed refreshing-text">Refreshing…</span>
                  : lastRefreshed
                  ? <span className="last-refreshed">Updated {fmtRefreshed(lastRefreshed)}</span>
                  : null
                }
              </div>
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
            <button className={`btn-folder${folder === "inbox" ? " active" : ""}`} onClick={() => { setFolder("inbox"); setSearchQuery(""); }}>Inbox</button>
            <button className={`btn-folder${folder === "sent" ? " active" : ""}`} onClick={() => { setFolder("sent"); setSearchQuery(""); }}>Sent</button>
          </div>

          <div className="search-bar">
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" className="search-icon">
              <circle cx="11" cy="11" r="8" /><line x1="21" y1="21" x2="16.65" y2="16.65" />
            </svg>
            <input
              type="text"
              className="search-input"
              placeholder="Search emails…"
              value={searchQuery}
              onChange={e => setSearchQuery(e.target.value)}
            />
            {searchQuery && (
              <button className="search-clear" onClick={() => setSearchQuery("")}>✕</button>
            )}
          </div>

          {(() => {
            const q = searchQuery.trim().toLowerCase();
            const filtered = q
              ? emails.filter(e =>
                  e.from.toLowerCase().includes(q) ||
                  e.subject.toLowerCase().includes(q) ||
                  e.snippet.toLowerCase().includes(q)
                )
              : emails;
            if (emailsLoading) return <div className="list-placeholder"><div className="splash-spinner small" /></div>;
            if (filtered.length === 0) return <div className="list-placeholder">{q ? `No results for "${searchQuery}"` : "No emails found"}</div>;
            return filtered.map((email) => (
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
            ));
          })()}
        </aside>

        <main className="reading-pane">
          <ReadingPane
            selected={selected}
            onClose={() => { setSelected(null); setThread([]); setThreadBodies({}); setExpandedThreadIds(new Set()); }}
            thread={thread}
            threadBodies={threadBodies}
            expandedThreadIds={expandedThreadIds}
            onExpandThread={handleExpandThreadGmail}
            isRead={selected?.is_read}
            onToggleRead={handleToggleReadGmail}
            onReply={d => { setComposeInitial(d); setShowCompose(true); }}
            onReplyAll={d => { setComposeInitial(d); setShowCompose(true); }}
            onForward={d => { setComposeInitial(d); setShowCompose(true); }}
            onDownloadAttachment={async (messageId, attId, name, ct) => {
              const data = await invoke<string>("download_gmail_attachment", { messageId, attachmentId: attId });
              downloadBlob(data, name, ct);
            }}
          />
        </main>
      </div>

      {showCompose && (
        <ComposeModal
          provider="gmail"
          defaultTo={composeInitial?.to ?? ""}
          defaultSubject={composeInitial?.subject ?? ""}
          defaultBody={composeInitial?.body ?? ""}
          defaultQuote={composeInitial?.quote ?? ""}
          onClose={() => { setShowCompose(false); setComposeInitial(null); }}
        />
      )}
    </div>
  );
}

// ── Outlook tab ───────────────────────────────────────────────────────────────

function OutlookTab() {
  const [folder, setFolder] = useState<"inbox" | "sent">("inbox");
  const [emails, setEmails] = useState<OutlookEmail[]>([]);
  const [loading, setLoading] = useState(false);
  const [selected, setSelected] = useState<OutlookEmail | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [showCompose, setShowCompose] = useState(false);
  const [composeInitial, setComposeInitial] = useState<ComposeInitial | null>(null);
  const [thread, setThread] = useState<OutlookEmail[]>([]);
  const [threadBodies, setThreadBodies] = useState<Record<string, EmailBody | null>>({});
  const [expandedThreadIds, setExpandedThreadIds] = useState<Set<string>>(new Set());
  const [mailbox, setMailbox] = useState("");
  const [showChangeEmail, setShowChangeEmail] = useState(false);
  const [inputEmail, setInputEmail] = useState("");
  const [dialogError, setDialogError] = useState<string | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const [lastRefreshed, setLastRefreshed] = useState<Date | null>(null);
  const [silentRefreshing, setSilentRefreshing] = useState(false);
  const refreshTimerRef = useRef<ReturnType<typeof setInterval> | null>(null);
  const silentRefreshRef = useRef<() => void>(() => {});
  const isRefreshingRef = useRef(false);
  const [searchQuery, setSearchQuery] = useState("");

  const REFRESH_MS = 2 * 60 * 1000; // 2 minutes

  // Only load when a mailbox is set; switching folder re-loads.
  useEffect(() => {
    if (mailbox) loadEmails(folder, mailbox);
  }, [folder, mailbox]); // eslint-disable-line react-hooks/exhaustive-deps

  // Keep the refresh callback in sync with the latest closure on every render.
  useEffect(() => {
    silentRefreshRef.current = async () => {
      if (!mailbox || isRefreshingRef.current) return;
      isRefreshingRef.current = true;
      setSilentRefreshing(true);
      try {
        const cmd = folder === "sent" ? "fetch_outlook_sent_emails" : "fetch_outlook_emails";
        const result = await invoke<OutlookEmail[]>(cmd, { mailbox });
        setEmails(result);
        setLastRefreshed(new Date());
      } catch { /* silent */ }
      finally { setSilentRefreshing(false); isRefreshingRef.current = false; }
    };
  });

  // Stable interval — starts once per mailbox, never restarts on folder change.
  useEffect(() => {
    if (!mailbox) return;
    const id = setInterval(() => silentRefreshRef.current(), REFRESH_MS);
    refreshTimerRef.current = id;
    return () => clearInterval(id);
  }, [mailbox]); // eslint-disable-line react-hooks/exhaustive-deps

  function silentRefresh() {
    silentRefreshRef.current();
  }

  function fmtRefreshed(d: Date): string {
    return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  }

  async function loadEmails(f: "inbox" | "sent", mb: string) {
    setLoading(true); setError(null); setSelected(null);
    setThread([]); setThreadBodies({}); setExpandedThreadIds(new Set());
    try {
      const cmd = f === "sent" ? "fetch_outlook_sent_emails" : "fetch_outlook_emails";
      const result = await invoke<OutlookEmail[]>(cmd, { mailbox: mb });
      setEmails(result);
      setLastRefreshed(new Date());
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
    // Optimistic mark-as-read immediately so the UI reflects it right away
    const readEmail = { ...email, is_read: true };
    setSelected(readEmail);
    setEmails(prev => prev.map(e => e.id === email.id ? readEmail : e));
    setThread([readEmail]);
    setThreadBodies({ [email.id]: null });
    setExpandedThreadIds(new Set([email.id]));

    try {
      const result = await invoke<EmailBody>("fetch_outlook_email_body", { messageId: email.id, mailbox });
      setThreadBodies(prev => ({ ...prev, [email.id]: result }));
    } catch (e) { setError(String(e)); }

    // Sync read state to server in background (fire-and-forget)
    if (!email.is_read) {
      invoke("mark_outlook_email_read", { messageId: email.id, isRead: true, mailbox }).catch(() => {});
    }

    if (email.conversation_id) {
      try {
        const msgs = await invoke<OutlookEmail[]>("fetch_outlook_thread", {
          conversationId: email.conversation_id,
          mailbox,
        });
        // Sort oldest → newest (oldest at top, newest at bottom — auto-expanded)
        const sorted = [...msgs].sort((a, b) => new Date(a.date).getTime() - new Date(b.date).getTime());
        setThread(sorted);
        const newestId = sorted[sorted.length - 1]?.id ?? email.id;
        setExpandedThreadIds(new Set([newestId]));
        // If the newest message body wasn't already loaded, fetch it
        if (newestId !== email.id) {
          setThreadBodies(prev => ({ ...prev, [newestId]: null }));
          invoke<EmailBody>("fetch_outlook_email_body", { messageId: newestId, mailbox })
            .then(body => setThreadBodies(prev => ({ ...prev, [newestId]: body })))
            .catch(() => {});
        }
      } catch (e) { setError(String(e)); }
    }
  }

  function handleToggleRead() {
    if (!selected) return;
    const newIsRead = !selected.is_read;
    // Optimistic update — fire and forget, no rollback (matches graphPatch silent-fail pattern)
    setEmails(prev => prev.map(e => e.id === selected.id ? { ...e, is_read: newIsRead } : e));
    setSelected(prev => prev ? { ...prev, is_read: newIsRead } : prev);
    invoke("mark_outlook_email_read", { messageId: selected.id, isRead: newIsRead, mailbox }).catch(() => {});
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
          {!mailbox ? (
            /* ── No mailbox set yet ── */
            <div className="list-placeholder" style={{ flexDirection: "column", gap: 12, padding: 24 }}>
              <svg width="40" height="40" viewBox="0 0 48 48" fill="none" opacity="0.2">
                <rect width="48" height="48" rx="8" fill="#0078D4" />
                <path d="M8 14h32v22H8V14z" fill="white" />
                <path d="M8 14l16 13L40 14" stroke="#0078D4" strokeWidth="2" fill="none" />
              </svg>
              <span style={{ fontSize: 13, color: "#5f6368", textAlign: "center" }}>
                Enter your Outlook mailbox address to get started
              </span>
              <button className="btn-compose" onClick={openChangeDialog} style={{ width: "100%" }}>
                Sign in to Outlook
              </button>
            </div>
          ) : (
          <>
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
              <div className="refresh-group">
                <button
                  className="btn-refresh"
                  title="Refresh inbox"
                  disabled={loading || silentRefreshing}
                  onClick={() => { silentRefresh(); if (refreshTimerRef.current) { clearInterval(refreshTimerRef.current); refreshTimerRef.current = setInterval(() => silentRefreshRef.current(), REFRESH_MS); } }}
                >
                  <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2"
                    className={silentRefreshing ? "spin-icon" : ""}>
                    <polyline points="1 4 1 10 7 10" />
                    <path d="M3.51 15a9 9 0 1 0 .49-3.51" />
                  </svg>
                </button>
                {silentRefreshing
                  ? <span className="last-refreshed refreshing-text">Refreshing…</span>
                  : lastRefreshed
                  ? <span className="last-refreshed">Updated {fmtRefreshed(lastRefreshed)}</span>
                  : null
                }
              </div>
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
              onClick={() => { setFolder("inbox"); setSearchQuery(""); }}
            >
              Inbox
            </button>
            <button
              className={`btn-folder${folder === "sent" ? " active" : ""}`}
              onClick={() => { setFolder("sent"); setSearchQuery(""); }}
            >
              Sent
            </button>
          </div>

          <div className="search-bar">
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" className="search-icon">
              <circle cx="11" cy="11" r="8" /><line x1="21" y1="21" x2="16.65" y2="16.65" />
            </svg>
            <input
              type="text"
              className="search-input"
              placeholder="Search emails…"
              value={searchQuery}
              onChange={e => setSearchQuery(e.target.value)}
            />
            {searchQuery && (
              <button className="search-clear" onClick={() => setSearchQuery("")}>✕</button>
            )}
          </div>

          {(() => {
            const q = searchQuery.trim().toLowerCase();
            const filtered = q
              ? emails.filter(e =>
                  e.from.toLowerCase().includes(q) ||
                  e.subject.toLowerCase().includes(q) ||
                  e.snippet.toLowerCase().includes(q)
                )
              : emails;
            if (loading) return <div className="list-placeholder"><div className="splash-spinner small" /></div>;
            if (filtered.length === 0) return <div className="list-placeholder">{q ? `No results for "${searchQuery}"` : "No emails found"}</div>;
            return filtered.map((email) => (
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
            ));
          })()}
          </>
          )}
        </aside>

        <main className="reading-pane">
          <ReadingPane
            selected={selected}
            onClose={() => { setSelected(null); setThread([]); setThreadBodies({}); setExpandedThreadIds(new Set()); }}
            thread={thread}
            threadBodies={threadBodies}
            expandedThreadIds={expandedThreadIds}
            onExpandThread={handleExpandThread}
            isRead={selected?.is_read}
            onToggleRead={handleToggleRead}
            onReply={d => { setComposeInitial(d); setShowCompose(true); }}
            onReplyAll={d => { setComposeInitial(d); setShowCompose(true); }}
            onForward={d => { setComposeInitial(d); setShowCompose(true); }}
            onDownloadAttachment={async (messageId, attId, name, ct) => {
              const data = await invoke<string>("download_outlook_attachment", { messageId, attachmentId: attId, mailbox });
              downloadBlob(data, name, ct);
            }}
          />
        </main>
      </div>

      {showCompose && (
        <ComposeModal
          mailbox={mailbox}
          defaultTo={composeInitial?.to ?? ""}
          defaultSubject={composeInitial?.subject ?? ""}
          defaultBody={composeInitial?.body ?? ""}
          defaultQuote={composeInitial?.quote ?? ""}
          onClose={() => { setShowCompose(false); setComposeInitial(null); }}
        />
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
