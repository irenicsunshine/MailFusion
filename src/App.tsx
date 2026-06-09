// MailFusion — main application entry point
// GmailTab and OutlookTab are ALWAYS mounted; visibility is controlled by
// display:none/contents so state (emails, selected, scroll) survives tab
// and folder switches.

import { useState, useEffect, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import type { EmailHeader, EmailBody, OutlookEmail, MailSyncEvent } from "./types";
import ComposeModal from "./ComposeModal";
import { useAccountStore } from "./store";
import { TitleBar, LeftRail, SettingsPanel, type RailFolder } from "./Shell";
import {
  MailList, ReadingPane,
  type MailFolderId, type FolderId, type ThreadItem, type ComposeInitial,
} from "./MailViews";
import IntelligenceView from "./IntelligenceView";
import { Avatar, Icon, Spinner, type Theme } from "./ui";
import "./App.css";

// ── Helpers ───────────────────────────────────────────────────────────────────

function downloadBlob(base64: string, name: string, contentType: string) {
  try {
    const binary = atob(base64);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
    const blob = new Blob([bytes], { type: contentType });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url; a.download = name;
    document.body.appendChild(a); a.click(); document.body.removeChild(a);
    URL.revokeObjectURL(url);
  } catch {
    const a = document.createElement("a");
    a.href = `data:${contentType};base64,${base64}`; a.download = name;
    document.body.appendChild(a); a.click(); document.body.removeChild(a);
  }
}

const isMailFolder = (id: FolderId): id is MailFolderId =>
  id === "inbox" || id === "sent" || id === "drafts";

const REFRESH_MS = 10 * 1000; // 10 seconds
const GMAIL_DOMAINS = ["gmail.com", "googlemail.com", "yahoo.com", "icloud.com", "me.com", "mac.com"];

function mailDateTime(date: string): number {
  const parsed = Date.parse(date);
  if (Number.isFinite(parsed)) return parsed;

  const withoutParentheticalZone = date.replace(/\s*\([^)]+\)\s*$/, "").trim();
  const fallback = Date.parse(withoutParentheticalZone);
  return Number.isFinite(fallback) ? fallback : 0;
}

function sortThreadNewestFirst<T extends { date: string }>(messages: T[]): T[] {
  return [...messages].sort((a, b) => {
    const byTime = mailDateTime(b.date) - mailDateTime(a.date);
    return byTime !== 0 ? byTime : b.date.localeCompare(a.date);
  });
}

type ThreadListMail = {
  id: string;
  date: string;
  is_read: boolean;
  thread_id?: string;
  conversation_id?: string;
  thread_count?: number;
};

function latestMailPerThread<T extends ThreadListMail>(messages: T[]): T[] {
  const grouped = new Map<string, { message: T; count: number }>();

  for (const message of sortThreadNewestFirst(messages)) {
    const key = message.thread_id || message.conversation_id || message.id;
    const existing = grouped.get(key);
    if (existing) {
      existing.count += 1;
    } else {
      grouped.set(key, { message, count: 1 });
    }
  }

  return Array.from(grouped.values()).map(({ message, count }) => ({
    ...message,
    thread_count: count > 1 ? count : undefined,
  } as T));
}

// ── GmailTab ──────────────────────────────────────────────────────────────────

function GmailAccountSwitcher({
  accounts, currentAccount, signingIn, onSwitch, onAdd, onSignOut,
}: {
  accounts: string[];
  currentAccount: string | null;
  signingIn: boolean;
  onSwitch: (email: string) => void;
  onAdd: () => void;
  onSignOut: (email: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    function handler(e: MouseEvent) {
      if (ref.current && !ref.current.contains(e.target as Node)) setOpen(false);
    }
    document.addEventListener("mousedown", handler);
    return () => document.removeEventListener("mousedown", handler);
  }, []);
  const current = currentAccount ?? accounts[0] ?? null;
  return (
    <div ref={ref} style={{ position: "relative" }}>
      <button
        className="list-account"
        onClick={() => setOpen(v => !v)}
        style={{ display: "flex", alignItems: "center", gap: 6, cursor: "pointer" }}
      >
        {current ? <Avatar from={current} size={20} radius={5} /> : <span className="dot gmail" />}
        <span style={{ fontSize: 12, maxWidth: 160, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
          {current ?? "No account"}
        </span>
        <Icon name="chevron-down" size={12} style={{ opacity: 0.5 }} />
      </button>
      {open && (
        <div style={{
          position: "absolute", top: "calc(100% + 6px)", left: 0, zIndex: 100,
          background: "var(--surface)", border: "1px solid var(--border)", borderRadius: 10,
          padding: 6, minWidth: 220, boxShadow: "var(--shadow-lg)",
        }}>
          {accounts.map(acc => (
            <div
              key={acc}
              style={{
                display: "flex", alignItems: "center", gap: 8, padding: "6px 8px", borderRadius: 7,
                cursor: "pointer", background: acc === current ? "var(--accent-soft)" : "transparent",
              }}
              onClick={() => { onSwitch(acc); setOpen(false); }}
            >
              <Avatar from={acc} size={24} radius={6} />
              <span style={{ flex: 1, fontSize: 12, overflow: "hidden", textOverflow: "ellipsis" }}>{acc}</span>
              {acc === current && <Icon name="check" size={12} style={{ color: "var(--accent)" }} />}
              <button
                className="icon-btn"
                style={{ width: 20, height: 20, opacity: 0.5 }}
                onClick={e => { e.stopPropagation(); onSignOut(acc); setOpen(false); }}
                title="Sign out"
              >
                <Icon name="close" size={10} />
              </button>
            </div>
          ))}
          <div style={{ borderTop: "1px solid var(--border)", margin: "4px 0" }} />
          <button
            className="rail-account-menu-add"
            onClick={() => { onAdd(); setOpen(false); }}
            disabled={signingIn}
            style={{ width: "100%", padding: "6px 8px" }}
          >
            <Icon name="plus" size={12} />
            {signingIn ? "Signing in…" : "Add Gmail account"}
          </button>
        </div>
      )}
    </div>
  );
}
function loadLocalDrafts(provider: "gmail" | "outlook", acc: string) {
  try {
    const all = JSON.parse(localStorage.getItem("mf-local-drafts") || "[]");
    return all
      .filter((d: any) => d.provider === provider && (provider === "gmail" ? d.account === acc : d.mailbox === acc))
      .map((d: any) => ({
        id: d.id,
        from: "Draft",
        to: d.to,
        subject: d.subject || "(no subject)",
        snippet: (d.body || "").replace(/<[^>]*>?/gm, '').substring(0, 100),
        date: d.updatedAt,
        is_read: true,
        is_draft: true,
        body: d.body,
        quote: d.quote,
        cc: d.cc,
      }))
      .sort((a: any, b: any) => new Date(b.date).getTime() - new Date(a.date).getTime());
  } catch { return []; }
}


function GmailTab({
  hidden,
  currentFolderId,
  theme,
  onInboxUnreadChange,
}: {
  hidden: boolean;
  currentFolderId: MailFolderId;
  theme: Theme;
  onInboxUnreadChange?: (count: number) => void;
}) {
  const { accounts, currentAccount, setAccounts, setCurrentAccount, addAccount, removeAccount } =
    useAccountStore();
  const [authLoading, setAuthLoading] = useState(true);
  const [signingIn, setSigningIn] = useState(false);
  const [signInStatus, setSignInStatus] = useState<string | null>(null);
  const [emails, setEmails] = useState<EmailHeader[]>([]);
  const [emailsLoading, setEmailsLoading] = useState(false);
  const [selected, setSelected] = useState<EmailHeader | null>(null);
  const [thread, setThread] = useState<ThreadItem[]>([]);
  const [threadBodies, setThreadBodies] = useState<Record<string, EmailBody | null>>({});
  const [expandedThreadIds, setExpandedThreadIds] = useState<Set<string>>(new Set());
  const [error, setError] = useState<string | null>(null);
  const [showCompose, setShowCompose] = useState(false);
  const [composeInitial, setComposeInitial] = useState<ComposeInitial | null>(null);
  const [lastRefreshed, setLastRefreshed] = useState<Date | null>(null);
  const [silentRefreshing, setSilentRefreshing] = useState(false);
  const [searchQuery, setSearchQuery] = useState("");
  const refreshTimerRef = useRef<ReturnType<typeof setInterval> | null>(null);
  const silentRefreshRef = useRef<() => void>(() => {});
  const manualRefreshRef = useRef<() => void>(() => {});
  const isRefreshingRef = useRef(false);
  const emailCacheRef = useRef<Partial<Record<MailFolderId, EmailHeader[]>>>({});
  const currentFolderRef = useRef(currentFolderId);
  currentFolderRef.current = currentFolderId;

  // ── Init: restore session ─────────────────────────────────────────────────
  useEffect(() => {
    async function init() {
      setAuthLoading(true);
      try {
        const restoredEmail = await invoke<string>("restore_session");
        const accs = await invoke<string[]>("get_logged_in_accounts");
        setAccounts(accs);
        setCurrentAccount(restoredEmail);
      } catch { /* no session → sign-in screen */ }
      finally { setAuthLoading(false); }
    }
    void init();
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  // ── Load emails when folder or account changes ────────────────────────────
  useEffect(() => {
    if (!hidden && !authLoading && currentAccount) {
      loadEmails(currentFolderId);
      invoke("start_full_mail_sync", { provider: "gmail", account: currentAccount }).catch(() => {});
    }
  }, [hidden, currentFolderId, currentAccount, authLoading]); // eslint-disable-line react-hooks/exhaustive-deps

  // ── Keep silentRefresh closure up-to-date ─────────────────────────────────
  useEffect(() => {
    manualRefreshRef.current = async () => {
      const f = currentFolderRef.current;
      if (!currentAccount || isRefreshingRef.current) return;
      if (f === "drafts") return;
      isRefreshingRef.current = true;
      setEmailsLoading(true);
      try {
        const result = await invoke<EmailHeader[]>("sync_gmail_emails", { folder: f });
        const sorted = latestMailPerThread(result);
        emailCacheRef.current[f] = sorted;
        setEmails(sorted);
        setLastRefreshed(new Date());
      } catch { /* silent */ }
      finally { setEmailsLoading(false); isRefreshingRef.current = false; }
    };

    silentRefreshRef.current = async () => {
      const f = currentFolderRef.current;
      if (!currentAccount || isRefreshingRef.current) return;
      if (f === "drafts") return;
      isRefreshingRef.current = true;
      setSilentRefreshing(true);
      try {
        const result = await invoke<EmailHeader[]>("sync_gmail_emails", { folder: f });
        const sorted = latestMailPerThread(result);
        emailCacheRef.current[f] = sorted;
        setEmails(sorted);
        setLastRefreshed(new Date());
      } catch { /* silent */ }
      finally { setSilentRefreshing(false); isRefreshingRef.current = false; }
    };
  });

  // ── Stable auto-refresh interval ──────────────────────────────────────────
  useEffect(() => {
    if (!currentAccount || hidden) return;
    const id = setInterval(() => silentRefreshRef.current(), REFRESH_MS);
    refreshTimerRef.current = id;
    return () => clearInterval(id);
  }, [currentAccount, hidden]); // eslint-disable-line react-hooks/exhaustive-deps

  // ── Deep-link: open email by ID (from IntelligenceView) ──────────────────
  useEffect(() => {
    const handler = (event: Event) => {
      const emailId = (event as CustomEvent<string>).detail;
      if (!emailId) return;
      setEmails(prev => {
        const found = prev.find(e => e.id === emailId);
        if (found) setTimeout(() => openEmail(found), 0);
        return prev;
      });
    };
    window.addEventListener("mf-open-email-by-id", handler);
    return () => window.removeEventListener("mf-open-email-by-id", handler);
  }); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    const unlisten = listen<MailSyncEvent>("mail-sync-updated", event => {
      const payload = event.payload;
      if (payload.provider !== "gmail") return;
      if (payload.account !== currentAccount) return;
      invoke<EmailHeader[]>("get_cached_gmail_emails", { folder: payload.folder })
        .then(result => {
          const sorted = latestMailPerThread(result);
          emailCacheRef.current[payload.folder] = sorted;
          if (!hidden && payload.folder === currentFolderRef.current) {
            setEmails(sorted);
            setLastRefreshed(new Date(payload.updated_at));
          }
        })
        .catch(() => {});
    });
    return () => { void unlisten.then(fn => fn()); };
  }, [currentAccount, hidden]);

  // ── Auth actions ──────────────────────────────────────────────────────────
  async function signIn() {
    setSigningIn(true);
    setError(null);
    setSignInStatus("Starting…");
    const unlisten = await listen<string>("auth-status", ev => setSignInStatus(ev.payload));
    try {
      const inboxEmails = await invoke<EmailHeader[]>("authenticate");
      const sortedInboxEmails = latestMailPerThread(inboxEmails);
      const verifiedEmail = await invoke<string | null>("get_current_account");
      if (verifiedEmail) { setCurrentAccount(verifiedEmail); addAccount(verifiedEmail); }
      emailCacheRef.current["inbox"] = sortedInboxEmails;
      setEmails(sortedInboxEmails);
      setSignInStatus(null);
    } catch (e) { setError(String(e)); setSignInStatus(null); }
    finally { unlisten(); setSigningIn(false); }
  }

  async function switchAccount(email: string) {
    if (email === currentAccount) return;
    try {
      await invoke("switch_account", { email });
      setCurrentAccount(email);
      emailCacheRef.current = {};
      setSelected(null); setThread([]); setThreadBodies({}); setExpandedThreadIds(new Set()); setEmails([]);
    } catch (e) { setError(String(e)); }
  }



  async function signOutAccount(email: string) {
    try {
      await invoke("sign_out", { email });
      removeAccount(email);
      if (currentAccount === email) {
        const remaining = accounts.filter(a => a !== email);
        const next = remaining[0] ?? null;
        setCurrentAccount(next);
        emailCacheRef.current = {};
        setEmails([]); setSelected(null); setThread([]); setThreadBodies({}); setExpandedThreadIds(new Set());
        if (next) await invoke("switch_account", { email: next });
      }
    } catch (e) { setError(String(e)); }
  }

  // ── Email loading with per-folder cache ───────────────────────────────────
  async function readCachedEmails(f: MailFolderId) {
    if (f === "drafts") return [] as EmailHeader[];
    return invoke<EmailHeader[]>("get_cached_gmail_emails", { folder: f });
  }

  async function loadEmails(f: MailFolderId) {
    setSelected(null); setThread([]); setThreadBodies({}); setExpandedThreadIds(new Set());
    if (f === "drafts") {
      const drafts = loadLocalDrafts("gmail", currentAccount || "");
      if (currentFolderRef.current === f) {
        setEmails(drafts as any);
        setEmailsLoading(false);
      }
      return;
    }

    setError(null);
    try {
      const stored = await readCachedEmails(f);
      if (stored.length > 0) {
        const sorted = latestMailPerThread(stored);
        emailCacheRef.current[f] = sorted;
        if (currentFolderRef.current === f) setEmails(sorted);
        setTimeout(() => silentRefreshRef.current(), 200);
        return;
      }

      const cached = emailCacheRef.current[f];
      if (cached && cached.length > 0) {
        if (currentFolderRef.current === f) {
          setEmails(latestMailPerThread(cached));
          setEmailsLoading(false);
        }
        setTimeout(() => silentRefreshRef.current(), 200);
        return;
      }

      if (currentFolderRef.current === f) setEmailsLoading(true);
      const result = await invoke<EmailHeader[]>("sync_gmail_emails", { folder: f });
      const sorted = latestMailPerThread(result);
      emailCacheRef.current[f] = sorted;
      if (f === "inbox") onInboxUnreadChange?.(sorted.filter(e => !e.is_read).length);
      if (currentFolderRef.current === f) {
        setEmails(sorted);
        setLastRefreshed(new Date());
      }
    } catch (e) { if (currentFolderRef.current === f) setError(String(e)); }
    finally { if (currentFolderRef.current === f) setEmailsLoading(false); }
  }

  // ── Email interaction ─────────────────────────────────────────────────────
  async function openEmail(email: EmailHeader) {
    const readEmail = { ...email, is_read: true };
    setSelected(readEmail);
    setEmails(prev => prev.map(e => e.id === email.id ? readEmail : e));
    if (emailCacheRef.current[currentFolderRef.current]) {
      emailCacheRef.current[currentFolderRef.current] = emailCacheRef.current[currentFolderRef.current]!
        .map(e => e.id === email.id ? readEmail : e);
      if (currentFolderRef.current === "inbox") {
        onInboxUnreadChange?.(emailCacheRef.current["inbox"]!.filter(e => !e.is_read).length);
      }
    }
    setThread([{ id: readEmail.id, from: readEmail.from, date: readEmail.date, subject: readEmail.subject, snippet: readEmail.snippet, is_read: true }]);
    setThreadBodies({ [email.id]: null });
    setExpandedThreadIds(new Set([email.id]));
    try {
      const result = await invoke<EmailBody>("fetch_email_body", { messageId: email.id });
      setThreadBodies({ [email.id]: result });
    } catch (e) { setError(String(e)); }
    if (!email.is_read) invoke("mark_gmail_email_read", { messageId: email.id, isRead: true }).catch(() => {});

    if (email.thread_id) {
      try {
        const msgs = await invoke<EmailHeader[]>("fetch_gmail_thread", { threadId: email.thread_id });
        const sorted = sortThreadNewestFirst(msgs);
        const threadItems = sorted.map(msg => ({
          id: msg.id,
          from: msg.from,
          to: msg.to,
          date: msg.date,
          subject: msg.subject,
          snippet: msg.snippet,
          is_read: msg.id === email.id ? true : msg.is_read,
        }));
        if (sorted[0]) {
          setSelected({
            ...sorted[0],
            is_read: sorted[0].id === email.id ? true : sorted[0].is_read,
            thread_count: sorted.length > 1 ? sorted.length : sorted[0].thread_count,
          });
        }
        setThread(threadItems);
        const newestId = sorted[0]?.id ?? email.id;
        setExpandedThreadIds(new Set([newestId]));
        if (newestId !== email.id) {
          setThreadBodies(prev => ({ ...prev, [newestId]: null }));
          invoke<EmailBody>("fetch_email_body", { messageId: newestId })
            .then(body => setThreadBodies(prev => ({ ...prev, [newestId]: body })))
            .catch(() => {});
        }
      } catch { /* keep the selected message if thread load fails */ }
    }
  }

  function handleExpandThread(messageId: string) {
    setExpandedThreadIds(prev => {
      const next = new Set(prev);
      if (next.has(messageId)) next.delete(messageId); else next.add(messageId);
      return next;
    });
    if (threadBodies[messageId] !== undefined) return;
    setThreadBodies(prev => ({ ...prev, [messageId]: null }));
    invoke<EmailBody>("fetch_email_body", { messageId })
      .then(body => setThreadBodies(prev => ({ ...prev, [messageId]: body })))
      .catch(() => {});
  }

  function handleToggleRead() {
    if (!selected) return;
    const newIsRead = !selected.is_read;
    setEmails(prev => prev.map(e => e.id === selected.id ? { ...e, is_read: newIsRead } : e));
    setSelected(prev => prev ? { ...prev, is_read: newIsRead } : prev);
    if (emailCacheRef.current[currentFolderRef.current]) {
      emailCacheRef.current[currentFolderRef.current] = emailCacheRef.current[currentFolderRef.current]!
        .map(e => e.id === selected.id ? { ...e, is_read: newIsRead } : e);
      if (currentFolderRef.current === "inbox") {
        onInboxUnreadChange?.(emailCacheRef.current["inbox"]!.filter(e => !e.is_read).length);
      }
    }
    invoke("mark_gmail_email_read", { messageId: selected.id, isRead: newIsRead }).catch(() => {});
  }

  // ── Render ────────────────────────────────────────────────────────────────
  const folderName = currentFolderId === "inbox" ? "Inbox" : currentFolderId === "sent" ? "Sent" : "Drafts";
  const unreadCount = currentFolderId === "inbox" ? emails.filter(e => !e.is_read).length : 0;
  const D = hidden ? "none" as const : undefined;

  // Auth loading
  if (authLoading) {
    return (
      <>
        <div className="list-col" style={{ display: D }}>
          <div style={{ display: "flex", alignItems: "center", justifyContent: "center", height: "100%" }}>
            <Spinner size={24} />
          </div>
        </div>
        <div className="reading-col" style={{ display: D }} />
      </>
    );
  }

  // Sign-in
  if (accounts.length === 0) {
    return (
      <>
        <div className="list-col" style={{ display: D }}>
          <div style={{ display: "flex", flexDirection: "column", alignItems: "center", justifyContent: "center", height: "100%", gap: 16, padding: 24 }}>
            <svg width="52" height="52" viewBox="0 0 48 48" fill="none">
              <rect width="48" height="48" rx="12" fill="#EA4335" />
              <path d="M8 14h32v22H8V14z" fill="white" />
              <path d="M8 14l16 13L40 14" stroke="#EA4335" strokeWidth="2.5" fill="none" />
            </svg>
            <div style={{ textAlign: "center" }}>
              <div style={{ fontWeight: 600, fontSize: 15, marginBottom: 4 }}>Sign in to Gmail</div>
              <div style={{ fontSize: 12, color: "var(--text-3)", lineHeight: 1.5 }}>
                Connect your Google account to read and send emails
              </div>
            </div>
            {error && (
              <div style={{ display: "flex", alignItems: "center", gap: 6, color: "var(--danger)", fontSize: 12, padding: "8px 12px", background: "rgba(220,38,38,0.08)", borderRadius: 8, width: "100%" }}>
                <Icon name="alert-circle" size={13} />
                <span style={{ flex: 1 }}>{error}</span>
                <button className="icon-btn" onClick={() => setError(null)}><Icon name="close" size={11} /></button>
              </div>
            )}
            <button
              className="btn primary"
              style={{ width: "100%", height: 38, fontSize: 13 }}
              onClick={signIn}
              disabled={signingIn}
            >
              {signingIn ? <Spinner size={14} /> : (
                <svg width="16" height="16" viewBox="0 0 48 48">
                  <path fill="#EA4335" d="M24 9.5c3.5 0 6.6 1.2 9.1 3.2l6.8-6.8C35.8 2.5 30.3 0 24 0 14.6 0 6.6 5.4 2.7 13.3l7.9 6.1C12.5 13.1 17.8 9.5 24 9.5z" />
                  <path fill="#34A853" d="M46.1 24.5c0-1.6-.1-3.1-.4-4.5H24v8.5h12.4c-.5 2.8-2.1 5.2-4.5 6.8l7 5.4C42.9 37 46.1 31.2 46.1 24.5z" />
                  <path fill="#FBBC05" d="M10.6 28.6A14.6 14.6 0 0 1 9.5 24c0-1.6.3-3.1.7-4.6L2.3 13.3A24 24 0 0 0 0 24c0 3.9.9 7.5 2.7 10.7l7.9-6.1z" />
                  <path fill="#4285F4" d="M24 48c6.5 0 11.9-2.1 15.9-5.8l-7-5.4c-2.1 1.4-4.8 2.2-8.9 2.2-6.2 0-11.5-3.6-13.4-9.4l-7.9 6.1C6.6 42.6 14.6 48 24 48z" />
                </svg>
              )}
              {signingIn ? (signInStatus ?? "Working…") : "Continue with Google"}
            </button>
            {signingIn && signInStatus && (
              <div style={{ display: "flex", alignItems: "center", gap: 8, fontSize: 12, color: "var(--text-3)" }}>
                <Spinner size={11} />{signInStatus}
              </div>
            )}
          </div>
        </div>
        <div className="reading-col" style={{ display: D }}>
          <div className="reading-empty">
            <div className="empty-illustration"><Icon name="mail" size={36} /></div>
            <div><div className="empty-title">No account connected</div></div>
          </div>
        </div>
      </>
    );
  }

  // Main email view — wrappers are STABLE (always in DOM), only display changes
  return (
    <>
      <div style={{ display: D === "none" ? "none" : "contents" }}>
        <MailList
          emails={emails as any}
          selected={selected as any}
          onSelect={openEmail as any}
          folder={currentFolderId === "drafts" ? "drafts" : currentFolderId as MailFolderId}
          folderName={folderName}
          loading={emailsLoading}
          searchQuery={searchQuery}
          setSearchQuery={setSearchQuery}
          lastRefreshed={lastRefreshed}
          refreshing={emailsLoading || silentRefreshing}
          onRefresh={() => manualRefreshRef.current()}
          account={currentAccount}
          accountSwitcher={
            <GmailAccountSwitcher
              accounts={accounts}
              currentAccount={currentAccount}
              signingIn={signingIn}
              onSwitch={switchAccount}
              onAdd={signIn}
              onSignOut={signOutAccount}
            />
          }
          unreadCount={unreadCount}
          onCompose={() => setShowCompose(true)}
        />
      </div>
      <div style={{ display: D === "none" ? "none" : "contents" }}>
        <ReadingPane
          selected={selected}
          onClose={() => { setSelected(null); setThread([]); setThreadBodies({}); setExpandedThreadIds(new Set()); }}
          thread={thread}
          threadBodies={threadBodies}
          expandedThreadIds={expandedThreadIds}
          onExpandThread={handleExpandThread}
          theme={theme}
          isRead={selected?.is_read}
          onToggleRead={handleToggleRead}
          onReply={d => { setComposeInitial(d); setShowCompose(true); }}
          onReplyAll={d => { setComposeInitial(d); setShowCompose(true); }}
          onForward={d => { setComposeInitial(d); setShowCompose(true); }}
          onDownloadAttachment={async (messageId, attId, name, ct) => {
            const data = await invoke<string>("download_gmail_attachment", { messageId, attachmentId: attId });
            downloadBlob(data, name, ct);
          }}
        />
      </div>
      {showCompose && (
        <ComposeModal
          provider="gmail"
          account={currentAccount ?? ""}
          theme={theme}
          defaultTo={composeInitial?.to ?? ""}
          defaultCc={composeInitial?.cc ?? ""}
          defaultSubject={composeInitial?.subject ?? ""}
          defaultBody={composeInitial?.body ?? ""}
          defaultQuote={composeInitial?.quote ?? ""}
          threadId={composeInitial?.threadId ?? ""}
          replyToMessageId={composeInitial?.replyToMessageId ?? ""}
          onClose={() => { setShowCompose(false); setComposeInitial(null); }}
        />
      )}
    </>
  );
}

// ── OutlookTab ────────────────────────────────────────────────────────────────

function OutlookTab({
  hidden,
  currentFolderId,
  theme,
  outlookMailbox,
  onOutlookMailboxChange,
  onInboxUnreadChange,
}: {
  hidden: boolean;
  currentFolderId: MailFolderId;
  theme: Theme;
  outlookMailbox: string;
  onOutlookMailboxChange: (mb: string) => void;
  onInboxUnreadChange?: (count: number) => void;
}) {
  const [emails, setEmails] = useState<OutlookEmail[]>([]);
  const [loading, setLoading] = useState(false);
  const [selected, setSelected] = useState<OutlookEmail | null>(null);
  const [_error, setError] = useState<string | null>(null);
  const [showCompose, setShowCompose] = useState(false);
  const [composeInitial, setComposeInitial] = useState<ComposeInitial | null>(null);
  const [thread, setThread] = useState<OutlookEmail[]>([]);
  const [threadBodies, setThreadBodies] = useState<Record<string, EmailBody | null>>({});
  const [expandedThreadIds, setExpandedThreadIds] = useState<Set<string>>(new Set());
  const [inputEmail, setInputEmail] = useState(outlookMailbox);
  const [dialogError, setDialogError] = useState<string | null>(null);
  const [showChangeEmail, setShowChangeEmail] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const [lastRefreshed, setLastRefreshed] = useState<Date | null>(null);
  const [silentRefreshing, setSilentRefreshing] = useState(false);
  const silentRefreshRef = useRef<() => void>(() => {});
  const manualRefreshRef = useRef<() => void>(() => {});
  const isRefreshingRef = useRef(false);
  const refreshTimerRef = useRef<ReturnType<typeof setInterval> | null>(null);
  const [searchQuery, setSearchQuery] = useState("");
  const emailCacheRef = useRef<Partial<Record<MailFolderId, OutlookEmail[]>>>({});
  const currentFolderRef = useRef(currentFolderId);
  currentFolderRef.current = currentFolderId;

  // ── Load emails when folder or mailbox changes ────────────────────────────
  useEffect(() => {
    if (!hidden && outlookMailbox) loadEmails(currentFolderId, outlookMailbox);
  }, [hidden, currentFolderId, outlookMailbox]); // eslint-disable-line react-hooks/exhaustive-deps

  // ── Keep silentRefresh closure up-to-date ─────────────────────────────────
  useEffect(() => {
    manualRefreshRef.current = async () => {
      const f = currentFolderRef.current;
      if (!outlookMailbox || isRefreshingRef.current) return;
      if (f === "drafts") return;
      isRefreshingRef.current = true;
      setLoading(true);
      try {
        const result = await invoke<OutlookEmail[]>("sync_outlook_emails", { folder: f, mailbox: outlookMailbox });
        const sorted = latestMailPerThread(result);
        emailCacheRef.current[f] = sorted;
        if (f === "inbox") onInboxUnreadChange?.(sorted.filter(e => !e.is_read).length);
        setEmails(sorted);
        setLastRefreshed(new Date());
      } catch { /* silent */ }
      finally { setLoading(false); isRefreshingRef.current = false; }
    };

    silentRefreshRef.current = async () => {
      const f = currentFolderRef.current;
      if (!outlookMailbox || isRefreshingRef.current) return;
      if (f === "drafts") return;
      isRefreshingRef.current = true;
      setSilentRefreshing(true);
      try {
        const result = await invoke<OutlookEmail[]>("sync_outlook_emails", { folder: f, mailbox: outlookMailbox });
        const sorted = latestMailPerThread(result);
        emailCacheRef.current[f] = sorted;
        if (f === "inbox") onInboxUnreadChange?.(sorted.filter(e => !e.is_read).length);
        setEmails(sorted);
        setLastRefreshed(new Date());
      } catch { /* silent */ }
      finally { setSilentRefreshing(false); isRefreshingRef.current = false; }
    };
  });

  // ── Stable auto-refresh interval ──────────────────────────────────────────
  useEffect(() => {
    if (!outlookMailbox || hidden) return;
    const id = setInterval(() => silentRefreshRef.current(), REFRESH_MS);
    refreshTimerRef.current = id;
    return () => clearInterval(id);
  }, [outlookMailbox, hidden]); // eslint-disable-line react-hooks/exhaustive-deps

  // ── Deep-link listener ────────────────────────────────────────────────────
  useEffect(() => {
    const handler = (event: Event) => {
      const emailId = (event as CustomEvent<string>).detail;
      if (!emailId) return;
      setEmails(prev => {
        const found = prev.find(e => e.id === emailId);
        if (found) setTimeout(() => openEmail(found), 0);
        return prev;
      });
    };
    window.addEventListener("mf-outlook-open-email-by-id", handler);
    return () => window.removeEventListener("mf-outlook-open-email-by-id", handler);
  }); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    const unlisten = listen<MailSyncEvent>("mail-sync-updated", event => {
      const payload = event.payload;
      if (payload.provider !== "outlook") return;
      if (payload.account !== outlookMailbox) return;
      invoke<OutlookEmail[]>("get_cached_outlook_emails", { folder: payload.folder, mailbox: outlookMailbox })
        .then(result => {
          const sorted = latestMailPerThread(result);
          emailCacheRef.current[payload.folder] = sorted;
          if (!hidden && payload.folder === currentFolderRef.current) {
            setEmails(sorted);
            setLastRefreshed(new Date(payload.updated_at));
          }
        })
        .catch(() => {});
    });
    return () => { void unlisten.then(fn => fn()); };
  }, [outlookMailbox, hidden]);

  // ── Email loading with per-folder cache ───────────────────────────────────
  async function readCachedEmails(f: MailFolderId, mb: string) {
    if (f === "drafts") return [] as OutlookEmail[];
    return invoke<OutlookEmail[]>("get_cached_outlook_emails", { folder: f, mailbox: mb });
  }

  async function loadEmails(f: MailFolderId, mb: string) {
    setSelected(null); setThread([]); setThreadBodies({}); setExpandedThreadIds(new Set());
    if (f === "drafts") {
      const drafts = loadLocalDrafts("outlook", mb);
      if (currentFolderRef.current === f) {
        setEmails(drafts as any);
        setLoading(false);
      }
      return;
    }
    setError(null);
    try {
      const stored = await readCachedEmails(f, mb);
      if (stored.length > 0) {
        const sorted = latestMailPerThread(stored);
        emailCacheRef.current[f] = sorted;
        if (currentFolderRef.current === f) setEmails(sorted);
        setTimeout(() => silentRefreshRef.current(), 200);
        return;
      }

      const cached = emailCacheRef.current[f];
      if (cached && cached.length > 0) {
        if (currentFolderRef.current === f) {
          setEmails(latestMailPerThread(cached));
          setLoading(false);
        }
        setTimeout(() => silentRefreshRef.current(), 200);
        return;
      }

      if (currentFolderRef.current === f) setLoading(true);
      const result = await invoke<OutlookEmail[]>("sync_outlook_emails", { folder: f, mailbox: mb });
      const sorted = latestMailPerThread(result);
      emailCacheRef.current[f] = sorted;
      if (currentFolderRef.current === f) {
        setEmails(sorted);
        setLastRefreshed(new Date());
      }
    } catch (e) { if (currentFolderRef.current === f) setError(String(e)); }
    finally { if (currentFolderRef.current === f) setLoading(false); }
  }

  // ── Mailbox change dialog ─────────────────────────────────────────────────
  function isMicrosoftEmail(email: string): boolean {
    const domain = email.split("@")[1]?.toLowerCase() ?? "";
    return !GMAIL_DOMAINS.includes(domain);
  }

  function handleChangeEmail() {
    const trimmed = inputEmail.trim();
    if (!trimmed.includes("@")) { setDialogError("Enter a valid email address."); return; }
    if (!isMicrosoftEmail(trimmed)) { setDialogError("Only Outlook / Exchange / Azure AD addresses are supported."); return; }
    setDialogError(null);
    emailCacheRef.current = {};
    onOutlookMailboxChange(trimmed);
    setShowChangeEmail(false);
  }

  // ── Email interaction ─────────────────────────────────────────────────────
  async function openEmail(email: OutlookEmail) {
    const readEmail = { ...email, is_read: true };
    setSelected(readEmail);
    setEmails(prev => prev.map(e => e.id === email.id ? readEmail : e));
    if (emailCacheRef.current[currentFolderRef.current]) {
      emailCacheRef.current[currentFolderRef.current] = emailCacheRef.current[currentFolderRef.current]!
        .map(e => e.id === email.id ? readEmail : e);
      if (currentFolderRef.current === "inbox") {
        onInboxUnreadChange?.(emailCacheRef.current["inbox"]!.filter(e => !e.is_read).length);
      }
    }
    setThread([readEmail]);
    setThreadBodies({ [email.id]: null });
    setExpandedThreadIds(new Set([email.id]));
    try {
      const result = await invoke<EmailBody>("fetch_outlook_email_body", { messageId: email.id, mailbox: outlookMailbox });
      setThreadBodies(prev => ({ ...prev, [email.id]: result }));
    } catch (e) { setError(String(e)); }
    if (!email.is_read) invoke("mark_outlook_email_read", { messageId: email.id, isRead: true, mailbox: outlookMailbox }).catch(() => {});

    if (email.conversation_id) {
      try {
        const msgs = await invoke<OutlookEmail[]>("fetch_outlook_thread", { conversationId: email.conversation_id, mailbox: outlookMailbox });
        const sorted = sortThreadNewestFirst(msgs);
        if (sorted[0]) {
          setSelected({
            ...sorted[0],
            is_read: sorted[0].id === email.id ? true : sorted[0].is_read,
            thread_count: sorted.length > 1 ? sorted.length : sorted[0].thread_count,
          });
        }
        setThread(sorted);
        const newestId = sorted[0]?.id ?? email.id;
        setExpandedThreadIds(new Set([newestId]));
        if (newestId !== email.id) {
          setThreadBodies(prev => ({ ...prev, [newestId]: null }));
          invoke<EmailBody>("fetch_outlook_email_body", { messageId: newestId, mailbox: outlookMailbox })
            .then(body => setThreadBodies(prev => ({ ...prev, [newestId]: body })))
            .catch(() => {});
        }
      } catch { /* ignore thread load failure */ }
    }
  }

  function handleExpandThread(messageId: string) {
    setExpandedThreadIds(prev => {
      const next = new Set(prev);
      if (next.has(messageId)) next.delete(messageId); else next.add(messageId);
      return next;
    });
    if (threadBodies[messageId] !== undefined) return;
    setThreadBodies(prev => ({ ...prev, [messageId]: null }));
    invoke<EmailBody>("fetch_outlook_email_body", { messageId, mailbox: outlookMailbox })
      .then(body => setThreadBodies(prev => ({ ...prev, [messageId]: body })))
      .catch(() => {});
  }

  function handleToggleRead() {
    if (!selected) return;
    const newIsRead = !selected.is_read;
    setEmails(prev => prev.map(e => e.id === selected.id ? { ...e, is_read: newIsRead } : e));
    setSelected(prev => prev ? { ...prev, is_read: newIsRead } : prev);
    if (emailCacheRef.current[currentFolderRef.current]) {
      emailCacheRef.current[currentFolderRef.current] = emailCacheRef.current[currentFolderRef.current]!
        .map(e => e.id === selected.id ? { ...e, is_read: newIsRead } : e);
      if (currentFolderRef.current === "inbox") {
        onInboxUnreadChange?.(emailCacheRef.current["inbox"]!.filter(e => !e.is_read).length);
      }
    }
    invoke("mark_outlook_email_read", { messageId: selected.id, isRead: newIsRead, mailbox: outlookMailbox }).catch(() => {});
  }

  // ── Render ────────────────────────────────────────────────────────────────
  const folderName = currentFolderId === "inbox" ? "Inbox" : currentFolderId === "sent" ? "Sent" : "Drafts";
  const unreadCount = currentFolderId === "inbox" ? emails.filter(e => !e.is_read).length : 0;
  const D = hidden ? "none" as const : undefined;

  // No mailbox configured
  if (!outlookMailbox) {
    return (
      <>
        <div className="list-col" style={{ display: D }}>
          <div style={{ display: "flex", flexDirection: "column", alignItems: "center", justifyContent: "center", height: "100%", gap: 16, padding: 24 }}>
            <svg width="52" height="52" viewBox="0 0 48 48" fill="none">
              <rect width="48" height="48" rx="12" fill="#0078D4" />
              <path d="M8 14h32v22H8V14z" fill="white" />
              <path d="M8 14l16 13L40 14" stroke="#0078D4" strokeWidth="2.5" fill="none" />
            </svg>
            <div style={{ textAlign: "center" }}>
              <div style={{ fontWeight: 600, fontSize: 15, marginBottom: 4 }}>Connect Outlook</div>
              <div style={{ fontSize: 12, color: "var(--text-3)", lineHeight: 1.5 }}>
                Enter your Outlook, Exchange, or Azure AD email
              </div>
            </div>
            <input
              ref={inputRef}
              style={{ width: "100%", height: 36, padding: "0 12px", borderRadius: 8, border: "1px solid var(--border-strong)", background: "var(--surface-2)", fontSize: 13, color: "var(--text)", outline: "none" }}
              placeholder="user@company.com"
              value={inputEmail}
              onChange={e => { setInputEmail(e.target.value); setDialogError(null); }}
              onKeyDown={e => e.key === "Enter" && handleChangeEmail()}
            />
            {dialogError && (
              <div style={{ display: "flex", alignItems: "center", gap: 6, color: "var(--danger)", fontSize: 11.5, width: "100%" }}>
                <Icon name="alert-circle" size={13} /> {dialogError}
              </div>
            )}
            <button
              className="btn primary"
              style={{ width: "100%", height: 38, fontSize: 13 }}
              onClick={handleChangeEmail}
              disabled={!inputEmail.trim()}
            >
              <Icon name="logo-outlook" size={16} /> Load mailbox
            </button>
          </div>
        </div>
        <div className="reading-col" style={{ display: D }}>
          <div className="reading-empty">
            <div className="empty-illustration"><Icon name="mail" size={36} /></div>
            <div><div className="empty-title">No mailbox connected</div></div>
          </div>
        </div>
      </>
    );
  }

  // Main email view
  return (
    <>
      <div style={{ display: D === "none" ? "none" : "contents" }}>
        <MailList
          emails={emails as any}
          selected={selected as any}
          onSelect={openEmail as any}
          folder={currentFolderId as MailFolderId}
          folderName={folderName}
          loading={loading}
          searchQuery={searchQuery}
          setSearchQuery={setSearchQuery}
          lastRefreshed={lastRefreshed}
          refreshing={loading || silentRefreshing}
          onRefresh={() => manualRefreshRef.current()}
          account={outlookMailbox}
          folderActions={
            <button
              className="icon-btn"
              title="Change mailbox"
              onClick={() => { setInputEmail(outlookMailbox); setDialogError(null); setShowChangeEmail(true); }}
            >
              <Icon name="edit" size={13} />
            </button>
          }
          unreadCount={unreadCount}
          onCompose={() => setShowCompose(true)}
          composeLabel="New Message"
        />
      </div>
      <div style={{ display: D === "none" ? "none" : "contents" }}>
        <ReadingPane
          selected={selected}
          onClose={() => { setSelected(null); setThread([]); setThreadBodies({}); setExpandedThreadIds(new Set()); }}
          thread={thread as any}
          threadBodies={threadBodies}
          expandedThreadIds={expandedThreadIds}
          onExpandThread={handleExpandThread}
          theme={theme}
          isRead={selected?.is_read}
          onToggleRead={handleToggleRead}
          onReply={d => { setComposeInitial(d); setShowCompose(true); }}
          onReplyAll={d => { setComposeInitial(d); setShowCompose(true); }}
          onForward={d => { setComposeInitial(d); setShowCompose(true); }}
          onDownloadAttachment={async (messageId, attId, name, ct) => {
            const data = await invoke<string>("download_outlook_attachment", { messageId, attachmentId: attId, mailbox: outlookMailbox });
            downloadBlob(data, name, ct);
          }}
        />
      </div>

      {showCompose && (
        <ComposeModal
          provider="outlook"
          mailbox={outlookMailbox}
          theme={theme}
          defaultTo={composeInitial?.to ?? ""}
          defaultCc={composeInitial?.cc ?? ""}
          defaultSubject={composeInitial?.subject ?? ""}
          defaultBody={composeInitial?.body ?? ""}
          defaultQuote={composeInitial?.quote ?? ""}
          threadId={composeInitial?.threadId ?? ""}
          replyToMessageId={composeInitial?.replyToMessageId ?? ""}
          onClose={() => { setShowCompose(false); setComposeInitial(null); }}
        />
      )}

      {showChangeEmail && (
        <div className="dialog-overlay" onClick={() => { setShowChangeEmail(false); setDialogError(null); }}>
          <div className="dialog" onClick={e => e.stopPropagation()}>
            <h3>Change Mailbox</h3>
            <input
              ref={inputRef}
              type="text"
              placeholder="user@company.com"
              value={inputEmail}
              onChange={e => { setInputEmail(e.target.value); setDialogError(null); }}
              onKeyDown={e => e.key === "Enter" && handleChangeEmail()}
              style={{ width: "100%", marginBottom: dialogError ? 8 : 16 }}
              autoFocus
            />
            {dialogError && (
              <div style={{ color: "var(--danger)", fontSize: 12, marginBottom: 12, display: "flex", alignItems: "center", gap: 6 }}>
                <Icon name="alert-circle" size={13} /> {dialogError}
              </div>
            )}
            <div className="dialog-footer">
              <button className="btn" onClick={() => { setShowChangeEmail(false); setDialogError(null); }}>Cancel</button>
              <button className="btn primary" onClick={handleChangeEmail} disabled={!inputEmail.trim()}>Load Emails</button>
            </div>
          </div>
        </div>
      )}
    </>
  );
}

// ── Root App ──────────────────────────────────────────────────────────────────

export default function App() {
  const [activeProvider, setActiveProvider] = useState<"gmail" | "outlook">("outlook");
  const [currentFolderId, setCurrentFolderId] = useState<FolderId>("inbox");
  const [theme, setTheme] = useState<Theme>(() => {
    const saved = localStorage.getItem("mf-theme");
    if (saved === "dark" || saved === "light") return saved;
    return window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  });
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [outlookMailbox, setOutlookMailbox] = useState(() =>
    localStorage.getItem("mf-outlook-mailbox") || "");
  const [density, setDensity] = useState<"comfortable" | "compact">(() =>
    (localStorage.getItem("mf-density") as "comfortable" | "compact") ?? "comfortable");
  const [notifs, setNotifs] = useState(() => localStorage.getItem("mf-notifs") !== "false");
  const [threadByDefault, setThreadByDefault] = useState(() => localStorage.getItem("mf-thread") !== "false");
  const [globalSearch, setGlobalSearch] = useState("");
  const [inboxUnread, setInboxUnread] = useState(0);
  const [updatesUnread, setUpdatesUnread] = useState(0);

  // Gmail accounts for LeftRail
  const { accounts: gmailAccounts, currentAccount: gmailCurrent, removeAccount: removeGmailAccount } = useAccountStore();

  const activeFolder = isMailFolder(currentFolderId) ? currentFolderId : "inbox";

  const gmailHidden = !isMailFolder(currentFolderId) || activeProvider !== "gmail";
  const outlookHidden = !isMailFolder(currentFolderId) || activeProvider !== "outlook";

  function handleSetTheme(t: Theme) {
    setTheme(t);
    localStorage.setItem("mf-theme", t);
  }

  useEffect(() => {
    document.documentElement.setAttribute("data-theme", theme);
    document.body.setAttribute("data-theme", theme);
    getCurrentWindow().setTheme(theme).catch(() => {});
  }, [theme]);

  function handleOutlookMailboxChange(mb: string) {
    setOutlookMailbox(mb);
    localStorage.setItem("mf-outlook-mailbox", mb);
    if (mb.trim()) {
      invoke("remember_outlook_mailbox", { mailbox: mb.trim() }).catch(() => {});
    }
  }

  useEffect(() => {
    if (!outlookMailbox.trim()) return;
    invoke("remember_outlook_mailbox", { mailbox: outlookMailbox.trim() }).catch(() => {});
  }, [outlookMailbox]);

  function handleSwitchProvider(p: "gmail" | "outlook") {
    setActiveProvider(p);
    if (!isMailFolder(currentFolderId)) setCurrentFolderId("inbox");
  }

  function handleOpenEmail(emailId: string, provider: "gmail" | "outlook") {
    setActiveProvider(provider);
    setCurrentFolderId("inbox");
    const evtName = provider === "gmail" ? "mf-open-email-by-id" : "mf-outlook-open-email-by-id";
    window.dispatchEvent(new CustomEvent(evtName, { detail: emailId }));
  }

  const intelligenceAccount = activeProvider === "gmail" ? gmailCurrent : (outlookMailbox || null);

  useEffect(() => {
    if (!intelligenceAccount) return;
    const fetchUpdates = async () => {
      try {
        const intel = await invoke<any>("get_cached_mail_intelligence", {
          provider: activeProvider,
          account: activeProvider === "gmail" ? intelligenceAccount : null,
          mailbox: activeProvider === "outlook" ? intelligenceAccount : null,
        });
        if (intel && intel.summaries) {
           const today = new Date().toISOString().split("T")[0];
           const todaySummary = intel.summaries.find((s: any) => s.date_key === today);
           const totalCount = todaySummary ? todaySummary.email_count : 0;
           
           const key = `seen_updates_${activeProvider}_${intelligenceAccount}_${today}`;
           
           if (currentFolderId === "updates") {
             localStorage.setItem(key, totalCount.toString());
             setUpdatesUnread(0);
           } else {
             const seenCount = parseInt(localStorage.getItem(key) || "0", 10);
             // Provide a simple boolean dot if there are unseen updates
             setUpdatesUnread(totalCount > seenCount ? 1 : 0);
           }
        }
      } catch { /* ignore */ }
    };
    fetchUpdates();
    const unlisten = listen<any>("mail-intelligence-updated", fetchUpdates);
    return () => { unlisten.then(f => f()); };
  }, [activeProvider, intelligenceAccount, currentFolderId]);

  // LeftRail rail folders
  const railFolders: RailFolder[] = [
    { id: "inbox", name: "Inbox", icon: "inbox", unread: inboxUnread },
    { id: "sent", name: "Sent", icon: "send" },
    { id: "drafts", name: "Drafts", icon: "drafts" },
    { id: "updates", name: "Updates", icon: "sparkles", unread: updatesUnread },
    { id: "bills", name: "Bills & Finance", icon: "receipt" },
    { id: "chat", name: "Mail Chat", icon: "message-circle" },
  ];

  // Accounts for LeftRail
  const railAccounts = activeProvider === "gmail" ? gmailAccounts : (outlookMailbox ? [outlookMailbox] : []);
  const railCurrentAccount = activeProvider === "gmail" ? gmailCurrent : (outlookMailbox || null);

  return (
    <div className="app" data-theme={theme} data-density={density}>
      <TitleBar
        activeProvider={activeProvider}
        onSwitchProvider={handleSwitchProvider}
        theme={theme}
        setTheme={handleSetTheme}
        onOpenSettings={() => setSettingsOpen(true)}
        onCompose={() => {
          // Trigger compose in the active tab via a custom event
          window.dispatchEvent(new CustomEvent(
            activeProvider === "gmail" ? "mf-compose-gmail" : "mf-compose-outlook"
          ));
        }}
        globalSearch={globalSearch}
        setGlobalSearch={setGlobalSearch}
      />

      <div className="shell">
        <LeftRail
          folders={railFolders}
          currentFolderId={currentFolderId}
          onFolderChange={id => setCurrentFolderId(id as FolderId)}
          accounts={railAccounts}
          currentAccount={railCurrentAccount}
          onSwitchAccount={email => {
            if (activeProvider === "gmail") {
              window.dispatchEvent(new CustomEvent("mf-gmail-switch-account", { detail: email }));
            }
          }}
          onAddAccount={() => {
            if (activeProvider === "gmail") window.dispatchEvent(new CustomEvent("mf-gmail-add-account"));
            else window.dispatchEvent(new CustomEvent("mf-outlook-add-account"));
          }}
          provider={activeProvider}
        />

        {/* Intelligence view: shown for updates / bills */}
        {!isMailFolder(currentFolderId) && currentFolderId !== "chat" && (
          <div style={{ gridColumn: "2 / -1", overflow: "hidden auto", display: "flex", flexDirection: "column" }}>
            <IntelligenceView
              kind={currentFolderId}
              provider={activeProvider}
              account={intelligenceAccount}
              onOpenEmail={handleOpenEmail}
            />
          </div>
        )}

        {/* Mail Chat stays mounted while hidden so in-flight PI responses survive folder switches. */}
        <div style={{
          gridColumn: "2 / -1",
          overflow: "hidden auto",
          display: currentFolderId === "chat" ? "flex" : "none",
          flexDirection: "column",
        }}>
          <IntelligenceView
            kind="chat"
            provider={activeProvider}
            account={intelligenceAccount}
            onOpenEmail={handleOpenEmail}
          />
        </div>

        {/* Gmail tab — ALWAYS mounted; hidden via display:none ─────────────── */}
        <GmailTab
          hidden={gmailHidden}
          currentFolderId={activeFolder}
          theme={theme}
          onInboxUnreadChange={setInboxUnread}
        />

        {/* Outlook tab — ALWAYS mounted; hidden via display:none ────────────── */}
        <OutlookTab
          hidden={outlookHidden}
          currentFolderId={activeFolder}
          theme={theme}
          outlookMailbox={outlookMailbox}
          onOutlookMailboxChange={handleOutlookMailboxChange}
          onInboxUnreadChange={setInboxUnread}
        />
      </div>

      <SettingsPanel
        open={settingsOpen}
        onClose={() => setSettingsOpen(false)}
        theme={theme}
        setTheme={handleSetTheme}
        density={density}
        setDensity={d => { setDensity(d); localStorage.setItem("mf-density", d); }}
        notifs={notifs}
        setNotifs={n => { setNotifs(n); localStorage.setItem("mf-notifs", String(n)); }}
        threadByDefault={threadByDefault}
        setThreadByDefault={t => { setThreadByDefault(t); localStorage.setItem("mf-thread", String(t)); }}
        accounts={railAccounts}
        onSignOut={email => {
          if (activeProvider === "gmail") removeGmailAccount(email);
          else handleOutlookMailboxChange("");
        }}
        onAddAccount={() => {
          if (activeProvider === "gmail") window.dispatchEvent(new CustomEvent("mf-gmail-add-account"));
        }}
        provider={activeProvider}
      />
    </div>
  );
}
