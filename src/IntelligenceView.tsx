import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Icon, Spinner } from "./ui";
import type { BillItem, DailyBrief, MailChatEvent, MailChatResponse, MailIntelligence, MailIntelligenceEvent } from "./types";

type Provider = "gmail" | "outlook";
type ChatMessage = {
  role: "user" | "assistant";
  text: string;
  sourceIds?: string[];
};
type ChatSession = {
  id: string;
  title: string;
  messages: ChatMessage[];
  createdAt: string;
  updatedAt: string;
};

function createChatSession(title = "New chat"): ChatSession {
  const now = new Date().toISOString();
  return {
    id: `chat-${Date.now()}-${Math.random().toString(16).slice(2)}`,
    title,
    messages: [],
    createdAt: now,
    updatedAt: now,
  };
}

function chatStorageKey(provider: Provider, account: string) {
  return `mailfusion.chat.${provider}.${account}`;
}

function activeChatStorageKey(provider: Provider, account: string) {
  return `${chatStorageKey(provider, account)}.active`;
}

function loadChatSessions(provider: Provider, account: string): ChatSession[] {
  try {
    const raw = localStorage.getItem(chatStorageKey(provider, account));
    if (!raw) return [];
    const parsed = JSON.parse(raw) as ChatSession[];
    if (!Array.isArray(parsed)) return [];
    return parsed
      .filter(session => session && typeof session.id === "string" && Array.isArray(session.messages))
      .map(session => ({
        id: session.id,
        title: session.title || "Untitled chat",
        messages: session.messages,
        createdAt: session.createdAt || new Date().toISOString(),
        updatedAt: session.updatedAt || session.createdAt || new Date().toISOString(),
      }))
      .sort((a, b) => new Date(b.updatedAt).getTime() - new Date(a.updatedAt).getTime());
  } catch {
    return [];
  }
}

function loadActiveChatId(provider: Provider, account: string) {
  try {
    return localStorage.getItem(activeChatStorageKey(provider, account));
  } catch {
    return null;
  }
}

function saveChatSessions(provider: Provider, account: string, sessions: ChatSession[]) {
  try {
    localStorage.setItem(chatStorageKey(provider, account), JSON.stringify(sessions.slice(0, 30)));
  } catch {
    /* ignore storage failures */
  }
}

function saveActiveChatId(provider: Provider, account: string, activeChatId: string | null) {
  try {
    if (activeChatId) {
      localStorage.setItem(activeChatStorageKey(provider, account), activeChatId);
    } else {
      localStorage.removeItem(activeChatStorageKey(provider, account));
    }
  } catch {
    /* ignore storage failures */
  }
}

function titleFromQuestion(question: string) {
  const compact = question.replace(/\s+/g, " ").trim();
  return compact.length > 42 ? `${compact.slice(0, 42)}...` : compact || "New chat";
}

function formatChatDate(iso: string) {
  const parsed = new Date(iso);
  if (Number.isNaN(parsed.getTime())) return "";
  const today = new Date();
  if (parsed.toDateString() === today.toDateString()) {
    return parsed.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
  }
  return parsed.toLocaleDateString([], { month: "short", day: "numeric" });
}

function buildChatSuggestions() {
  const now = new Date();
  const today = now.toLocaleDateString([], { month: "short", day: "numeric", year: "numeric" });
  const month = now.toLocaleDateString([], { month: "long", year: "numeric" });
  const lastWeekStart = new Date(now);
  lastWeekStart.setDate(now.getDate() - 6);
  const weekRange = `${lastWeekStart.toLocaleDateString([], { month: "short", day: "numeric" })} to ${now.toLocaleDateString([], { month: "short", day: "numeric" })}`;

  return [
    {
      label: "Latest received mail",
      prompt: "What is the latest email I received? Include the sender, received time, subject, and what I need to know.",
    },
    {
      label: `Actions from ${today}`,
      prompt: `What mandatory actions do I need to take from emails received on ${today}?`,
    },
    {
      label: `${month} bills`,
      prompt: `Find bills, invoices, receipts, and payment-related emails from ${month}.`,
    },
    {
      label: `Attachments from ${weekRange}`,
      prompt: `Which emails with attachments arrived from ${weekRange}, and what are those attachments about?`,
    },
  ];
}

function formatUpdated(iso?: string) {
  if (!iso) return "—";
  const parsed = new Date(iso);
  if (Number.isNaN(parsed.getTime())) return "—";
  return parsed.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
}

function formatReceived(iso: string) {
  const parsed = new Date(iso);
  if (Number.isNaN(parsed.getTime())) return iso || "—";
  return parsed.toLocaleDateString([], { month: "short", day: "numeric" });
}

function formatSourceTimes(values?: string[]) {
  const dates = (values ?? [])
    .map(value => new Date(value))
    .filter(date => !Number.isNaN(date.getTime()))
    .sort((a, b) => b.getTime() - a.getTime());
  if (dates.length === 0) return "";
  const latest = dates[0].toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
  return dates.length === 1 ? latest : `${latest} latest`;
}

function cleanFailureMessage(message?: string | null) {
  if (!message) return "Summarizing failed. Refresh to try again.";
  const compact = message.replace(/\s+/g, " ").trim();
  const lower = compact.toLowerCase();
  if (lower.includes("raw content") || lower.includes("eof while parsing") || lower.includes("invalid json")) {
    return "Summarizing failed because the AI returned an incomplete response. Refresh to try again.";
  }
  if (compact.length > 180) return `${compact.slice(0, 180)}...`;
  return compact;
}

function sanitizeChatText(text: string) {
  return text
    .replace(/<bash>[\s\S]*?<\/bash>/gi, " ")
    .replace(/```(?:bash|sh|shell|sql|sqlite)[\s\S]*?```/gi, " ")
    .replace(/^\s*(sqlite3|SELECT|WITH|PRAGMA)\b.*$/gim, " ")
    .replace(/\bI (?:will|can|am going to) search for [^\n.]*[.]?/gi, " ")
    .replace(/\bI will search [^\n.]*[.]?/gi, " ")
    .replace(/\n{3,}/g, "\n\n")
    .trim();
}

function questionReferencesPriorSource(question: string) {
  return /\b(source\s*#?\s*\d+|\d+(?:st|nd|rd|th)\s+one|first one|second one|third one|this one|that one)\b/i.test(question);
}

function Confidence({ value }: { value: number }) {
  const pct = Math.max(0, Math.min(100, Math.round(value * 100)));
  return (
    <div className="intel-confidence" title={`${pct}% confidence`}>
      <span style={{ width: `${pct}%` }} />
    </div>
  );
}

// ─── Updates panel ────────────────────────────────────────────────────────────

function renderBoldText(text: string) {
  const parts = text.split(/(\*\*.*?\*\*)/g);
  return parts.map((part, i) => {
    if (part.startsWith("**") && part.endsWith("**")) {
      return <strong key={i} style={{ color: "var(--text-1)", fontWeight: 600 }}>{part.slice(2, -2)}</strong>;
    }
    return part;
  });
}


function BulletItem({
  bullet,
  onOpen,
}: {
  bullet: { text: string; source_ids: string[]; source_received_at?: string[] };
  onOpen?: (id: string) => void;
}) {
  const hasSource = bullet.source_ids.length > 0;
  const sourceTime = formatSourceTimes(bullet.source_received_at);
  return (
    <li className="intel-bullet-row">
      <span className="intel-bullet-text">{renderBoldText(bullet.text)}</span>
      {sourceTime && <span className="intel-bullet-time tabular">{sourceTime}</span>}
      {hasSource && onOpen && (
        <button
          className="intel-source-btn"
          title={`Open source email${bullet.source_ids.length > 1 ? "s" : ""}`}
          onClick={() => onOpen(bullet.source_ids[0])}
        >
          <Icon name="external-link" size={11} />
        </button>
      )}
    </li>
  );
}

function UpdatesPanel({
  summaries,
  onOpenEmail,
}: {
  summaries: DailyBrief[];
  onOpenEmail?: (id: string) => void;
}) {
  const [activeDate, setActiveDate] = useState<string>("");
  const selected = useMemo(() => {
    if (!summaries.length) return null;
    return summaries.find(s => s.date_key === activeDate) ?? summaries[0];
  }, [activeDate, summaries]);

  useEffect(() => {
    if (summaries[0] && !summaries.some(s => s.date_key === activeDate)) {
      setActiveDate(summaries[0].date_key);
    }
  }, [activeDate, summaries]);

  return (
    <div className="intel-grid">
      <div className="intel-day-list">
        {summaries.map(day => (
          <button
            key={day.date_key}
            className="intel-day"
            data-active={selected?.date_key === day.date_key}
            onClick={() => setActiveDate(day.date_key)}
          >
            <span>{day.label}</span>
            <strong className="tabular">{day.email_count}</strong>
          </button>
        ))}
      </div>

      <div className="intel-panel">
        <div className="intel-panel-head">
          <div>
            <h2>{selected?.label ?? "Updates"}</h2>
            <p>{selected?.email_count ?? 0} received message{selected?.email_count === 1 ? "" : "s"}</p>
          </div>
        </div>

        {selected && selected.bullets.length > 0 ? (
          <ul className="intel-bullets">
            {selected.bullets.map((bullet, idx) => (
              <BulletItem
                key={`${selected.date_key}-${idx}`}
                bullet={bullet}
                onOpen={onOpenEmail}
              />
            ))}
          </ul>
        ) : (
          <div className="intel-empty">
            <Icon name="mail" size={28} />
            <span>No updates for this day.</span>
          </div>
        )}
      </div>
    </div>
  );
}

// ─── Bills panel ──────────────────────────────────────────────────────────────

function BillCard({
  bill,
  onOpenEmail,
}: {
  bill: BillItem;
  onOpenEmail?: (id: string) => void;
}) {
  const statusColor: Record<string, string> = {
    Paid: "var(--success, #22c55e)",
    Due: "var(--warning, #f59e0b)",
    Overdue: "var(--danger)",
    Detected: "var(--text-3)",
  };
  const color = statusColor[bill.status ?? "Detected"] ?? "var(--text-3)";

  return (
    <div className="bill-card">
      <div className="bill-icon"><Icon name="receipt" size={16} /></div>
      <div className="bill-main">
        <div className="bill-top">
          <div className="bill-info">
            <h3>{bill.vendor || "Unknown sender"}</h3>
            <p>{bill.subject || "(no subject)"}</p>
          </div>
          <div className="bill-right">
            {bill.amount && <div className="bill-amount">{bill.amount}</div>}
            {bill.status && (
              <span className="bill-status" style={{ color }}>{bill.status}</span>
            )}
          </div>
        </div>
        <div className="bill-meta">
          <span>Received {formatReceived(bill.received_at)}</span>
          {bill.due_date && <span>Due {bill.due_date}</span>}
          {bill.invoice_number && <span>Invoice {bill.invoice_number}</span>}
          <span className="bill-source">{bill.provider}</span>
        </div>
        <div className="bill-footer">
          <Confidence value={bill.confidence} />
          {onOpenEmail && (
            <button
              className="intel-source-btn"
              title="Open source email"
              onClick={() => onOpenEmail(bill.source_email_id)}
            >
              <Icon name="external-link" size={11} />
              View email
            </button>
          )}
        </div>
      </div>
    </div>
  );
}

function BillsPanel({
  bills,
  onOpenEmail,
}: {
  bills: BillItem[];
  onOpenEmail?: (id: string) => void;
}) {
  if (bills.length === 0) {
    return (
      <div className="intel-panel intel-empty-panel">
        <div className="intel-empty">
          <Icon name="receipt" size={30} />
          <span>No monthly bills found yet.</span>
        </div>
      </div>
    );
  }

  return (
    <div className="bill-list">
      {bills.map(bill => (
        <BillCard key={bill.id} bill={bill} onOpenEmail={onOpenEmail} />
      ))}
    </div>
  );
}

function FailurePanel({ message }: { message?: string | null }) {
  return (
    <div className="intel-panel intel-empty-panel intel-failed-panel">
      <div className="intel-empty">
        <Icon name="alert-circle" size={30} />
        <span>Summarizing failed</span>
        <p>{cleanFailureMessage(message)}</p>
      </div>
    </div>
  );
}

function UpdatesChat({
  sessions,
  activeSessionId,
  messages,
  streamingText,
  input,
  loading,
  disabled,
  accountReady,
  onNewChat,
  onSelectSession,
  onDeleteSession,
  onInput,
  onAsk,
  onOpenEmail,
}: {
  sessions: ChatSession[];
  activeSessionId: string | null;
  messages: ChatMessage[];
  streamingText: string;
  input: string;
  loading: boolean;
  disabled: boolean;
  accountReady: boolean;
  onNewChat: () => void;
  onSelectSession: (id: string) => void;
  onDeleteSession: (id: string) => void;
  onInput: (value: string) => void;
  onAsk: () => void;
  onOpenEmail?: (id: string) => void;
}) {
  const logRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const suggestions = useMemo(() => buildChatSuggestions(), []);

  useEffect(() => {
    if (logRef.current) {
      logRef.current.scrollTop = logRef.current.scrollHeight;
    }
  }, [messages, loading, streamingText]);

  const handleSuggestion = useCallback((prompt: string) => {
    onInput(prompt);
    requestAnimationFrame(() => {
      inputRef.current?.focus();
      inputRef.current?.setSelectionRange(prompt.length, prompt.length);
    });
  }, [onInput]);

  return (
    <div className="mail-chat-page">
      <div className="mail-chat-header">
        <div className="mail-chat-header-left">
          <div className="mail-chat-avatar">
            <Icon name="message-circle" size={15} />
          </div>
          <div>
            <h2>Ask MailFusion</h2>
            <p>Indexed Inbox and Sent mail</p>
          </div>
        </div>
        <div className="mail-chat-header-actions">
          <div className="mail-chat-header-badge">
            <Icon name="sparkles" size={11} />
            PI
          </div>
          <button className="btn" onClick={onNewChat} disabled={!accountReady}>
            <Icon name="plus" size={12} />
            New Chat
          </button>
        </div>
      </div>

      <div className="mail-chat-workspace">
        <aside className="mail-chat-history">
          <div className="mail-chat-history-title">History</div>
          {sessions.map(session => (
            <div key={session.id} className="mail-chat-history-row">
              <button
                className="mail-chat-history-item"
                data-active={session.id === activeSessionId}
                onClick={() => onSelectSession(session.id)}
              >
                <span>{session.title}</span>
                <small>{formatChatDate(session.updatedAt)}</small>
              </button>
              <button
                className="mail-chat-history-delete"
                title="Delete chat"
                onClick={e => { e.stopPropagation(); onDeleteSession(session.id); }}
              >
                <Icon name="trash" size={12} />
              </button>
            </div>
          ))}
        </aside>

        <div className="mail-chat-main">
          <div className="mail-chat-log" ref={logRef}>
            {messages.length === 0 ? (
              <div className="mail-chat-empty">
                <div className="mail-chat-empty-icon">
                  <Icon name="message-circle" size={24} />
                </div>
                <div className="mail-chat-empty-title">Ask across your mail</div>
                <div className="mail-chat-suggestions">
                  {suggestions.map(suggestion => (
                    <button
                      key={suggestion.label}
                      className="mail-chat-suggestion"
                      disabled={disabled || loading}
                      onClick={() => handleSuggestion(suggestion.prompt)}
                    >
                      <Icon name="chevron-right" size={12} />
                      {suggestion.label}
                    </button>
                  ))}
                </div>
              </div>
            ) : messages.map((message, index) => (
              <div key={index} className="mail-chat-msg" data-role={message.role}>
                {message.role === "assistant" && (
                  <div className="mail-chat-msg-avatar">
                    <Icon name="sparkles" size={12} />
                  </div>
                )}
                <div className="mail-chat-msg-bubble">
                  <p>{message.text}</p>
                  {message.role === "assistant" && message.sourceIds && message.sourceIds.length > 0 && onOpenEmail && (
                    <div className="mail-chat-sources">
                      {message.sourceIds.slice(0, 4).map((id, sourceIndex) => (
                        <button key={`${id}-${sourceIndex}`} className="mail-chat-source-btn" onClick={() => onOpenEmail(id)}>
                          <Icon name="external-link" size={10} />
                          Source {sourceIndex + 1}
                        </button>
                      ))}
                    </div>
                  )}
                </div>
              </div>
            ))}
            {loading && (
              <div className="mail-chat-msg" data-role="assistant">
                <div className="mail-chat-msg-avatar">
                  <Icon name="sparkles" size={12} />
                </div>
                <div className="mail-chat-msg-bubble">
                  {streamingText ? (
                    <p>{streamingText}</p>
                  ) : (
                    <div className="mail-chat-typing">
                      <span /><span /><span />
                    </div>
                  )}
                </div>
              </div>
            )}
          </div>

          <div className="mail-chat-input-bar">
            <div className="mail-chat-input-wrap">
              <input
                id="mail-chat-input"
                ref={inputRef}
                className="mail-chat-input"
                value={input}
                disabled={disabled || loading}
                onChange={event => onInput(event.target.value)}
                onKeyDown={event => {
                  if (event.key === "Enter" && !event.shiftKey) {
                    event.preventDefault();
                    onAsk();
                  }
                }}
                placeholder="Ask anything about your indexed mail..."
                autoComplete="off"
              />
              <button
                id="mail-chat-send-btn"
                className="mail-chat-send-btn"
                disabled={disabled || loading || !input.trim()}
                onClick={onAsk}
              >
                {loading ? <Spinner size={13} /> : <Icon name="send" size={13} />}
                Ask
              </button>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}

// ─── Root ─────────────────────────────────────────────────────────────────────

export default function IntelligenceView({
  kind,
  provider,
  account,
  onOpenEmail,
}: {
  kind: "updates" | "bills" | "chat";
  provider: Provider;
  account: string | null;
  onOpenEmail?: (emailId: string, provider: Provider) => void;
}) {
  const [data, setData] = useState<MailIntelligence | null>(null);
  const [loading, setLoading] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [chatInput, setChatInput] = useState("");
  const [chatSessions, setChatSessions] = useState<ChatSession[]>([]);
  const [activeChatId, setActiveChatId] = useState<string | null>(null);
  const [chatHydrated, setChatHydrated] = useState(false);
  const [chatLoading, setChatLoading] = useState(false);
  const [chatLoadingId, setChatLoadingId] = useState<string | null>(null);
  const [chatStreamingTextById, setChatStreamingTextById] = useState<Record<string, string>>({});
  const [syncProgress, setSyncProgress] = useState<{ phase: string; fetched: number; total: number } | null>(null);
  const lastSourceMapByChatIdRef = useRef<Record<string, string[]>>({});

  const activeChat = useMemo(
    () => chatSessions.find(session => session.id === activeChatId) ?? chatSessions[0] ?? null,
    [activeChatId, chatSessions],
  );
  const chatMessages = activeChat?.messages ?? [];

  const readCache = useCallback(async () => {
    if (!account) return null;
    return invoke<MailIntelligence | null>("get_cached_mail_intelligence", {
      provider,
      account: provider === "gmail" ? account : null,
      mailbox: provider === "outlook" ? account : null,
    });
  }, [account, provider]);

  const load = useCallback(async (silent = false) => {
    if (!account) return;
    if (silent) setRefreshing(true); else setLoading(true);
    setError(null);
    try {
      const result = await invoke<MailIntelligence>("generate_mail_intelligence", {
        mode: kind === "bills" ? "bills" : "updates",
        provider,
        account: provider === "gmail" ? account : null,
        mailbox: provider === "outlook" ? account : null,
      });
      setData(result);
    } catch (e) {
      setError(String(e));
    } finally {
      if (silent) setRefreshing(false); else setLoading(false);
    }
  }, [account, provider, kind]);

  useEffect(() => {
    if (!account) {
      setData(null);
      setLoading(false);
      return;
    }
    if (kind === "chat") {
      setLoading(false);
      setError(null);
      return;
    }
    let cancelled = false;
    setError(null);
    setLoading(true);
    readCache()
      .then(cached => {
        if (cancelled) return;
        if (cached) {
          setData(cached);
          setLoading(false);
          if (kind === "bills" && !(cached as any).bills_updated_at) {
            void load(true);
          }
        } else {
          void load(false);
        }
      })
      .catch(() => {
        if (!cancelled) void load(false);
      });
    return () => { cancelled = true; };
  }, [account, kind, readCache, load]);

  useEffect(() => {
    setChatInput("");
    setChatHydrated(false);
    setChatLoading(false);
    setChatLoadingId(null);
    setChatStreamingTextById({});
    lastSourceMapByChatIdRef.current = {};
    if (!account) {
      setChatSessions([]);
      setActiveChatId(null);
      setChatHydrated(true);
      return;
    }
    const saved = loadChatSessions(provider, account);
    // Collapse any duplicate empty sessions — keep at most one empty slot
    const withMessages = saved.filter(s => s.messages.length > 0);
    const firstEmpty = saved.find(s => s.messages.length === 0);
    const deduped = firstEmpty ? [firstEmpty, ...withMessages] : withMessages;
    const sessions = deduped.length ? deduped : [createChatSession()];
    lastSourceMapByChatIdRef.current = Object.fromEntries(
      sessions.map(session => {
        const sourceMessage = [...session.messages]
          .reverse()
          .find(message => message.role === "assistant" && (message.sourceIds?.length ?? 0) > 0);
        return [session.id, sourceMessage?.sourceIds ?? []];
      }),
    );
    const savedActiveId = loadActiveChatId(provider, account);
    setChatSessions(sessions);
    setActiveChatId(sessions.some(session => session.id === savedActiveId) ? savedActiveId : sessions[0]?.id ?? null);
    setChatHydrated(true);
  }, [account, provider]);

  useEffect(() => {
    if (!account) return;
    const unlisten = listen<MailChatEvent>("mail-chat-event", event => {
      const payload = event.payload;
      if (payload.provider !== provider || payload.account !== account) return;
      if (payload.type === "agent_start") {
        setChatLoading(true);
        setChatLoadingId(payload.chat_id);
        setChatStreamingTextById(prev => ({ ...prev, [payload.chat_id]: "" }));
      } else if (payload.type === "text_delta" && payload.delta) {
        setChatStreamingTextById(prev => ({
          ...prev,
          [payload.chat_id]: `${prev[payload.chat_id] ?? ""}${payload.delta}`,
        }));
      }
    });
    return () => { void unlisten.then(fn => fn()); };
  }, [account, provider]);

  useEffect(() => {
    if (!account || !chatHydrated) return;
    saveChatSessions(provider, account, chatSessions);
    saveActiveChatId(provider, account, activeChatId);
  }, [account, activeChatId, chatHydrated, chatSessions, provider]);

  useEffect(() => {
    if (!account) return;
    const unlisten = listen<MailIntelligenceEvent>("mail-intelligence-updated", event => {
      const payload = event.payload;
      if (payload.provider !== provider || payload.account !== account) return;
      readCache()
        .then(cached => {
          if (cached) setData(cached);
        })
        .catch(() => {});
    });
    
    const unlistenSync = listen<any>("full-sync-progress", event => {
      const payload = event.payload;
      if (payload.provider !== provider || payload.account !== account) return;
      if (payload.phase === "done") {
        setSyncProgress(null);
      } else {
        setSyncProgress({ phase: payload.phase, fetched: payload.fetched, total: payload.total });
      }
    });
    
    return () => { 
      void unlisten.then(fn => fn());
      void unlistenSync.then(fn => fn());
    };
  }, [account, provider, readCache]);

  const handleOpenEmail = useCallback((emailId: string) => {
    onOpenEmail?.(emailId, provider);
  }, [onOpenEmail, provider]);

  const handleNewChat = useCallback(() => {
    setChatSessions(prev => {
      // Always check the freshest state — prev[0] is the most recently updated session
      const topSession = prev[0];
      if (topSession && topSession.messages.length === 0) {
        // Already have an empty chat at the top — just focus it
        setActiveChatId(topSession.id);
        setChatInput("");
        return prev;
      }
      const session = createChatSession();
      setActiveChatId(session.id);
      setChatInput("");
      return [session, ...prev];
    });
  }, []);

  const handleSelectChat = useCallback((id: string) => {
    setActiveChatId(id);
    setChatInput("");
  }, []);

  const handleDeleteChat = useCallback((id: string) => {
    setChatSessions(prev => {
      const next = prev.filter(s => s.id !== id);
      setActiveChatId(current => {
        if (current !== id) return current;
        if (next.length > 0) return next[0].id;
        const fresh = createChatSession();
        setChatSessions([fresh]);
        return fresh.id;
      });
      if (next.length === 0) {
        const fresh = createChatSession();
        return [fresh];
      }
      return next;
    });
    setChatInput("");
  }, []);

  const appendChatMessage = useCallback((message: ChatMessage, questionTitle?: string, explicitChatId?: string | null) => {
    const now = new Date().toISOString();
    setChatSessions(prev => {
      const sessionId = explicitChatId ?? activeChatId ?? prev[0]?.id ?? null;
      if (!sessionId) {
        const created = createChatSession(questionTitle ? titleFromQuestion(questionTitle) : undefined);
        setActiveChatId(created.id);
        return [{
          ...created,
          messages: [message],
          updatedAt: now,
        }];
      }
      let found = false;
      const next = prev.map(session => {
        if (session.id !== sessionId) return session;
        found = true;
        const isFirstUserMessage = session.messages.length === 0 && message.role === "user";
        return {
          ...session,
          title: isFirstUserMessage && questionTitle ? titleFromQuestion(questionTitle) : session.title,
          messages: [...session.messages, message],
          updatedAt: now,
        };
      });
      if (found) {
        return next.sort((a, b) => new Date(b.updatedAt).getTime() - new Date(a.updatedAt).getTime());
      }

      const created = createChatSession(questionTitle ? titleFromQuestion(questionTitle) : undefined);
      if (sessionId) {
        created.id = sessionId;
      }
      setActiveChatId(created.id);
      return [{
        ...created,
        messages: [message],
        updatedAt: now,
      }, ...next];
    });
  }, [activeChatId]);

  const askChat = useCallback(async () => {
    if (!account || !chatInput.trim() || chatLoading) return;
    const question = chatInput.trim();
    
    // Determine the explicit chat ID up front so the UI and backend are strictly synced
    let targetChatId = activeChatId ?? chatSessions[0]?.id ?? null;
    if (!targetChatId) {
      const created = createChatSession(titleFromQuestion(question));
      targetChatId = created.id;
      setActiveChatId(targetChatId);
      // Let appendChatMessage handle adding it to the list using the explicitChatId
    }

    const priorAssistantWithSources = [...chatMessages]
      .reverse()
      .find(message => message.role === "assistant" && (message.sourceIds?.length ?? 0) > 0);
    const priorSourceMap = priorAssistantWithSources?.sourceIds?.length
      ? priorAssistantWithSources.sourceIds
      : lastSourceMapByChatIdRef.current[targetChatId] ?? [];
    const chatHistory = chatMessages.slice(-8).map(message => ({
      role: message.role,
      text: message.text,
      source_ids: message.sourceIds ?? [],
    }));
    if (questionReferencesPriorSource(question) && priorSourceMap.length) {
      chatHistory.push({
        role: "assistant",
        text: `Previous answer source map: ${priorSourceMap.map((id, index) => `Source ${index + 1} = ${id}`).join("; ")}`,
        source_ids: priorSourceMap,
      });
    }
    setChatInput("");

    appendChatMessage({ role: "user", text: question }, question, targetChatId);
    setChatLoading(true);
    setChatLoadingId(targetChatId);
    setChatStreamingTextById(prev => ({ ...prev, [targetChatId!]: "" }));
    try {
      const result = await invoke<MailChatResponse>("ask_mail_intelligence", {
        provider,
        account: provider === "gmail" ? account : null,
        mailbox: provider === "outlook" ? account : null,
        question,
        chatId: targetChatId,
        chatHistory,
        priorSourceMap,
      });
      lastSourceMapByChatIdRef.current[targetChatId] = result.source_ids;
      appendChatMessage({
        role: "assistant",
        text: sanitizeChatText(result.answer),
        sourceIds: result.source_ids,
      }, undefined, targetChatId);
    } catch (e) {
      appendChatMessage({
        role: "assistant",
        text: cleanFailureMessage(String(e)),
        sourceIds: [],
      }, undefined, targetChatId);
    } finally {
      setChatLoading(false);
      setChatLoadingId(null);
      setChatStreamingTextById(prev => {
        const next = { ...prev };
        if (targetChatId) delete next[targetChatId];
        return next;
      });
    }
  }, [account, appendChatMessage, chatInput, chatLoading, chatMessages, provider, activeChatId, chatSessions]);

  const title = kind === "updates" ? "Updates" : kind === "chat" ? "Mail Chat" : "Bills";
  const failed = data?.source === "failed";

  return (
    <div className="intelligence-page">
      <div className="intel-toolbar">
        <div>
          <h1>{title}</h1>
          <p>
            {account || "No account selected"}
            {syncProgress ? (
              <span>
                {" · "}
                <span className="inline-spinner"><Spinner size={10} /></span>
                {syncProgress.phase === "fetching_ids" ? "Finding emails..." : `Syncing ${syncProgress.fetched} / ${syncProgress.total} emails`}
              </span>
            ) : data ? (
              <span> · Updated {formatUpdated(data.updated_at)}</span>
            ) : null}
          </p>
        </div>
        <div className="intel-toolbar-actions">
          {data?.source && (
            <span className="intel-source">
              <Icon
                name={data.source === "pi" ? "sparkles" : data.source === "failed" ? "alert-circle" : "filter"}
                size={11}
              />
              {data.source}
            </span>
          )}
          <button className="btn" onClick={() => load(true)} disabled={!account || loading || refreshing}>
            {refreshing ? <Spinner size={12} /> : <Icon name="refresh" size={12} />}
            Refresh
          </button>
        </div>
      </div>

      {error && (
        <div className="error-bar inline">
          <span><Icon name="alert-circle" size={12} />{cleanFailureMessage(error)}</span>
          <button onClick={() => setError(null)}><Icon name="close" size={12} /></button>
        </div>
      )}

      {data?.ai_error && !failed && (
        <div className="intel-note">
          <Icon name="alert-circle" size={12} />
          {cleanFailureMessage(data.ai_error)}
        </div>
      )}

      {!account ? (
        <div className="intel-panel intel-empty-panel">
          <div className="intel-empty">
            <Icon name={provider === "gmail" ? "logo-gmail" : "logo-outlook"} size={30} />
            <span>Connect an account first.</span>
          </div>
        </div>
      ) : loading ? (
        <div className="intel-loading"><Spinner size={22} /></div>
      ) : failed ? (
        <FailurePanel message={data?.ai_error} />
      ) : kind === "updates" ? (
        <UpdatesPanel summaries={data?.summaries ?? []} onOpenEmail={handleOpenEmail} />
      ) : kind === "chat" ? (
        <UpdatesChat
          sessions={chatSessions}
          activeSessionId={activeChat?.id ?? activeChatId}
          messages={chatMessages}
          streamingText={activeChat ? sanitizeChatText(chatStreamingTextById[activeChat.id] ?? "") : ""}
          input={chatInput}
          loading={chatLoading && activeChat?.id === chatLoadingId}
          disabled={!account || chatLoading}
          accountReady={!!account}
          onNewChat={handleNewChat}
          onSelectSession={handleSelectChat}
          onDeleteSession={handleDeleteChat}
          onInput={setChatInput}
          onAsk={askChat}
          onOpenEmail={handleOpenEmail}
        />
      ) : (
        <BillsPanel bills={data?.bills ?? []} onOpenEmail={handleOpenEmail} />
      )}
    </div>
  );
}
