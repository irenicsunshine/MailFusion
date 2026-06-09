// ComposeModal — redesigned shell + preserved Tauri / AI / draft logic.
// Features:
//   • Minimize / expand / close with smooth transitions
//   • To / Cc / Bcc fields (Cc/Bcc collapse by default)
//   • Rich-text body via contentEditable + document.execCommand
//   • Attachments via file input
//   • AI Suggest (Gemini-style sparkle) — ghost text with Accept/Edit/Regen/Dismiss
//   • Local draft autosave to localStorage (key `mf-local-drafts`)
//   • Send via Tauri (send_gmail_email / send_outlook_email)
//   • Keyboard shortcuts: ⌘↵ send, Esc close, Tab accept-AI

import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Icon, Spinner, formatFileSize, type Theme } from "./ui";

interface ComposeModalProps {
  onClose: () => void;
  provider?: "gmail" | "outlook";
  mailbox?: string;
  account?: string;
  theme?: Theme;
  initialDraftId?: string;
  defaultTo?: string;
  defaultCc?: string;
  defaultSubject?: string;
  defaultBody?: string;
  defaultQuote?: string;
  threadId?: string;
  replyToMessageId?: string;
}

interface AttachFile {
  name: string;
  size: number;
  data: string;
  contentType: string;
}

type SendState = "idle" | "sending" | "sent" | "error";
type AiState   = "idle" | "loading" | "done" | "error";

const DRAFTS_KEY = "mf-local-drafts";

function ContactInput({
  label, value, onChange, placeholder, autoFocus, provider, account, mailbox, extra, inputRef
}: {
  label: string; value: string; onChange: (v: string) => void;
  placeholder?: string; autoFocus?: boolean;
  provider: string; account: string; mailbox?: string; extra?: React.ReactNode;
  inputRef?: React.RefObject<HTMLInputElement | null>;
}) {
  const [suggestions, setSuggestions] = useState<string[]>([]);
  const [showDropdown, setShowDropdown] = useState(false);
  const [activeIndex, setActiveIndex] = useState(0);

  // Debounce the search
  useEffect(() => {
    // Extract the part of value after the last comma
    const parts = value.split(',');
    const currentPart = parts[parts.length - 1].trim();
    
    if (currentPart.length < 2) {
      setSuggestions([]);
      setShowDropdown(false);
      return;
    }

    const timer = setTimeout(async () => {
      try {
        const results = await invoke<string[]>("search_contacts", {
          query: currentPart,
          provider,
          account: provider === "gmail" ? account : null,
          mailbox: provider === "outlook" ? mailbox : null,
        });
        setSuggestions(results);
        setShowDropdown(results.length > 0);
        setActiveIndex(0);
      } catch (e) {
        console.error("Failed to search contacts:", e);
      }
    }, 200);

    return () => clearTimeout(timer);
  }, [value, provider, account, mailbox]);

  const insertSuggestion = (suggestion: string) => {
    const parts = value.split(',');
    parts.pop(); // remove the partial text
    const newValue = [...parts, suggestion].map(p => p.trim()).filter(Boolean).join(', ') + ', ';
    onChange(newValue);
    setShowDropdown(false);
    inputRef?.current?.focus();
  };

  const handleKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (!showDropdown) return;
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setActiveIndex(i => (i + 1) % suggestions.length);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setActiveIndex(i => (i - 1 + suggestions.length) % suggestions.length);
    } else if (e.key === "Enter" || e.key === "Tab") {
      e.preventDefault();
      insertSuggestion(suggestions[activeIndex]);
    } else if (e.key === "Escape") {
      setShowDropdown(false);
    }
  };

  const handlePaste = (e: React.ClipboardEvent<HTMLInputElement>) => {
    e.preventDefault();
    const pastedText = e.clipboardData.getData('text');
    
    // Normalize newlines, semicolons, and commas into a standard comma separator.
    let normalized = pastedText
      .replace(/[\n\r;]+/g, ', ')
      .replace(/,\s*,/g, ',')
      .replace(/\s+/g, ' ')
      .trim();
      
    // Ensure it ends with a comma space if they are pasting multiple items
    if (normalized && !normalized.endsWith(',')) {
        normalized += ', ';
    }

    const input = e.currentTarget;
    const start = input.selectionStart || 0;
    const end = input.selectionEnd || 0;
    const newValue = value.slice(0, start) + normalized + value.slice(end);
    onChange(newValue);
    
    setTimeout(() => {
      if (inputRef?.current) {
        inputRef.current.selectionStart = start + normalized.length;
        inputRef.current.selectionEnd = start + normalized.length;
      }
    }, 0);
  };

  return (
    <div className="field-row" style={{ position: "relative" }}>
      <label>{label}</label>
      <input
        ref={inputRef}
        type="text"
        value={value}
        onChange={e => onChange(e.target.value)}
        onKeyDown={handleKeyDown}
        onPaste={handlePaste}
        placeholder={placeholder}
        autoFocus={autoFocus}
        onBlur={() => setTimeout(() => setShowDropdown(false), 150)}
        onFocus={() => { if (suggestions.length > 0) setShowDropdown(true); }}
      />
      {extra && <div className="extra">{extra}</div>}
      
      {showDropdown && (
        <div className="autocomplete-dropdown">
          {suggestions.map((sug, i) => (
            <div 
              key={sug}
              className={`autocomplete-item ${i === activeIndex ? "active" : ""}`}
              onMouseDown={(e) => { e.preventDefault(); insertSuggestion(sug); }}
              onMouseEnter={() => setActiveIndex(i)}
            >
              {sug}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

export default function ComposeModal({
  onClose,
  provider = "outlook",
  mailbox = "",
  account = "",
  initialDraftId = "",
  defaultTo = "",
  defaultCc = "",
  defaultSubject = "",
  defaultBody = "",
  defaultQuote = "",
  threadId = "",
}: ComposeModalProps) {
  // Window state
  const [windowState, setWindowState] = useState<"normal" | "minimized" | "expanded">("normal");

  // Recipients + subject
  const [to, setTo] = useState(defaultTo);
  const [cc, setCc] = useState(defaultCc);
  const [bcc, setBcc] = useState("");
  const [showCcBcc, setShowCcBcc] = useState(false);
  const [subject, setSubject] = useState(defaultSubject);

  // Body state
  const [bodyEmpty, setBodyEmpty] = useState(!defaultBody);
  const [bodyVersion, setBodyVersion] = useState(0);
  const [showQuote, setShowQuote] = useState(false);

  // Send state
  const [sendState, setSendState] = useState<SendState>("idle");
  const [errorMsg, setErrorMsg] = useState("");

  // Attachments
  const [attachments, setAttachments] = useState<AttachFile[]>([]);

  // AI state
  const [showAiInput, setShowAiInput] = useState(false);
  const [aiPromptText, setAiPromptText] = useState("");
  const [lastAiIntent, setLastAiIntent] = useState("");
  const [aiSuggestion, setAiSuggestion] = useState("");
  const [aiState, setAiState] = useState<AiState>("idle");
  const [aiError, setAiError] = useState("");

  // Link dialog
  const [showLinkDialog, setShowLinkDialog] = useState(false);
  const [linkUrl, setLinkUrl] = useState("");

  // Draft id (stable across saves)
  const [draftId] = useState(() => initialDraftId || `draft-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`);
  const [savedAt, setSavedAt] = useState<Date | null>(null);

  // Refs
  const toRef = useRef<HTMLInputElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const linkInputRef = useRef<HTMLInputElement>(null);
  const aiInputRef = useRef<HTMLInputElement>(null);
  const autoSaveTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  // ── Mount: load defaultBody, focus first empty field ──
  useEffect(() => {
    if (defaultBody && bodyRef.current) {
      bodyRef.current.innerHTML = defaultBody;
      setBodyEmpty(false);
    }
    if (!defaultTo) toRef.current?.focus();
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  useEffect(() => {
    if (showLinkDialog) setTimeout(() => linkInputRef.current?.focus(), 30);
  }, [showLinkDialog]);

  // ── Autosave to local drafts (debounced) ──
  useEffect(() => {
    if (autoSaveTimerRef.current) clearTimeout(autoSaveTimerRef.current);
    autoSaveTimerRef.current = setTimeout(() => {
      if (!to.trim() && !subject.trim() && bodyEmpty) return; // nothing to save
      try {
        const all = JSON.parse(localStorage.getItem(DRAFTS_KEY) || "[]");
        const updated = {
          id: draftId,
          provider,
          account: provider === "gmail" ? (account || null) : null,
          mailbox: provider === "outlook" ? mailbox : undefined,
          to, cc, subject,
          body: bodyRef.current?.innerHTML ?? "",
          updatedAt: new Date().toISOString(),
        };
        const idx = all.findIndex((d: any) => d.id === draftId);
        if (idx >= 0) all[idx] = updated; else all.push(updated);
        localStorage.setItem(DRAFTS_KEY, JSON.stringify(all));
        window.dispatchEvent(new CustomEvent("mf-drafts-updated"));
        setSavedAt(new Date());
      } catch { /* quota */ }
    }, 800);
    return () => { if (autoSaveTimerRef.current) clearTimeout(autoSaveTimerRef.current); };
  }, [to, cc, subject, bodyEmpty, bodyVersion, draftId, provider, account, mailbox]);

  function fmt(command: string, value?: string) {
    document.execCommand(command, false, value);
    bodyRef.current?.focus();
    onBodyInput();
  }

  function onBodyInput() {
    const html = bodyRef.current?.innerHTML ?? "";
    setBodyEmpty(html === "" || html === "<br>");
    setBodyVersion(v => v + 1);
  }

  function openLinkDialog() {
    setLinkUrl("");
    setShowLinkDialog(true);
  }
  function insertLink() {
    const url = linkUrl.trim();
    if (url) fmt("createLink", url);
    setShowLinkDialog(false);
    setLinkUrl("");
  }

  function handleFilePick(e: React.ChangeEvent<HTMLInputElement>) {
    const files = Array.from(e.target.files ?? []);
    files.forEach(file => {
      const reader = new FileReader();
      reader.onload = () => {
        const result = reader.result as string;
        const base64 = result.split(",")[1] ?? "";
        setAttachments(prev => [...prev, {
          name: file.name,
          size: file.size,
          data: base64,
          contentType: file.type || "application/octet-stream",
        }]);
      };
      reader.readAsDataURL(file);
    });
    e.target.value = "";
  }
  function removeAttachment(idx: number) {
    setAttachments(prev => prev.filter((_, i) => i !== idx));
  }

  // ── AI ghost-text machinery ──
  const GHOST_ID = "ai-ghost-span";
  function stripHtml(html: string): string {
    const div = document.createElement("div"); div.innerHTML = html;
    return div.innerText || div.textContent || "";
  }
  function removeGhostSpan() { bodyRef.current?.querySelector(`#${GHOST_ID}`)?.remove(); }
  function insertGhostText(text: string) {
    if (!bodyRef.current) return;
    removeGhostSpan();
    const ghost = document.createElement("span");
    ghost.id = GHOST_ID;
    ghost.className = "ai-ghost";
    ghost.setAttribute("contenteditable", "false");
    ghost.innerHTML = text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/\n/g, "<br>");
    bodyRef.current.appendChild(ghost);
    const sel = window.getSelection();
    const range = document.createRange();
    range.setStartBefore(ghost); range.collapse(true);
    sel?.removeAllRanges(); sel?.addRange(range);
    bodyRef.current.focus();
  }
  function acceptGhostText() {
    const ghost = bodyRef.current?.querySelector(`#${GHOST_ID}`) as HTMLElement | null;
    if (!ghost) return;
    ghost.removeAttribute("id"); ghost.removeAttribute("contenteditable");
    ghost.className = ""; ghost.style.color = ""; ghost.style.fontStyle = "";
    const sel = window.getSelection();
    const range = document.createRange();
    range.setStartAfter(ghost); range.collapse(true);
    sel?.removeAllRanges(); sel?.addRange(range);
    setAiSuggestion(""); setAiState("idle"); setBodyEmpty(false);
  }
  function editGhostText() {
    const ghost = bodyRef.current?.querySelector(`#${GHOST_ID}`) as HTMLElement | null;
    if (!ghost) return;
    ghost.removeAttribute("id"); ghost.removeAttribute("contenteditable");
    ghost.className = "ai-edit-highlight";
    const sel = window.getSelection();
    const range = document.createRange();
    range.setStart(ghost, 0); range.collapse(true);
    sel?.removeAllRanges(); sel?.addRange(range);
    bodyRef.current?.focus();
    setAiSuggestion(""); setAiState("idle"); setBodyEmpty(false);
  }
  function dismissGhost() {
    removeGhostSpan();
    setAiSuggestion(""); setAiState("idle");
  }

  function handleBodyKeyDown(e: React.KeyboardEvent<HTMLDivElement>) {
    if (!aiSuggestion) return;
    if (e.key === "Tab") { e.preventDefault(); acceptGhostText(); return; }
    if (e.key === "Escape" || e.key === "Backspace" || (e.key.length === 1 && !e.ctrlKey && !e.metaKey)) {
      dismissGhost();
    }
  }

  function handleAiButtonClick() {
    if (aiSuggestion) { dismissGhost(); return; }
    if (aiState === "loading") return;
    setAiError("");
    setShowAiInput(v => {
      const next = !v;
      if (next) setTimeout(() => aiInputRef.current?.focus(), 30);
      return next;
    });
  }

  async function runAiSuggest(isRegenerate: boolean, composeIntent?: string) {
    const requestedIntent = (composeIntent ?? (isRegenerate ? lastAiIntent : aiPromptText)).trim();
    if (!requestedIntent) {
      setShowAiInput(true);
      setTimeout(() => aiInputRef.current?.focus(), 30);
      return;
    }
    setLastAiIntent(requestedIntent);
    setAiState("loading"); setAiError(""); removeGhostSpan(); setAiSuggestion(""); setShowAiInput(false);
    const currentDraft = bodyRef.current?.innerText?.trim() || "";
    const replyType: string = defaultQuote ? "reply" : !bodyEmpty ? "improve" : "compose";
    let emailBody = "";
    if (defaultQuote) emailBody = stripHtml(defaultQuote);
    else if (replyType === "compose") emailBody = requestedIntent;
    else emailBody = currentDraft;

    try {
      const result = await invoke<string>("ai_suggest", {
        subject: subject.trim() || "No subject",
        senderName: defaultTo || "the sender",
        emailBody,
        userIntent: requestedIntent,
        currentDraft: currentDraft || null,
        replyType,
        regenerate: isRegenerate,
      });
      setAiSuggestion(result); setAiState("done");
      insertGhostText(result);
    } catch (err) {
      setAiError(err instanceof Error ? err.message : String(err));
      setAiState("error");
    }
  }

  function handleAiInputKeyDown(e: React.KeyboardEvent<HTMLInputElement>) {
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      if (aiPromptText.trim()) runAiSuggest(false, aiPromptText.trim());
    }
    if (e.key === "Escape") { setShowAiInput(false); setAiPromptText(""); }
  }

  // ── Send ──
  async function handleSend() {
    if (!to.trim()) { toRef.current?.focus(); return; }
    if (!subject.trim()) { setErrorMsg("Subject is required."); return; }
    const bodyHtml = bodyRef.current?.innerHTML ?? "";
    const fullBody = defaultQuote ? `${bodyHtml}${defaultQuote}` : bodyHtml;
    setSendState("sending"); setErrorMsg("");
    const attachPayload = attachments.map(a => ({ name: a.name, data: a.data, content_type: a.contentType }));
    try {
      const cmd = provider === "gmail" ? "send_gmail_email" : "send_outlook_email";
      await invoke(cmd, {
        to: to.trim(),
        subject: subject.trim(),
        body: fullBody,
        cc: cc.trim() || null,
        attachments: attachPayload.length > 0 ? attachPayload : null,
        thread_id: threadId || null,
        ...(provider === "outlook" ? { mailbox: mailbox || null } : {}),
      });
      setSendState("sent");
      // Remove this draft from local storage
      try {
        const all = JSON.parse(localStorage.getItem(DRAFTS_KEY) || "[]");
        localStorage.setItem(DRAFTS_KEY, JSON.stringify(all.filter((d: any) => d.id !== draftId)));
        window.dispatchEvent(new CustomEvent("mf-drafts-updated"));
      } catch {}
      setTimeout(onClose, 900);
    } catch (err) {
      setSendState("error");
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  }

  function discardDraft() {
    try {
      const all = JSON.parse(localStorage.getItem(DRAFTS_KEY) || "[]");
      localStorage.setItem(DRAFTS_KEY, JSON.stringify(all.filter((d: any) => d.id !== draftId)));
      window.dispatchEvent(new CustomEvent("mf-drafts-updated"));
    } catch {}
    onClose();
  }

  function forceSaveAndClose() {
    if (to.trim() || subject.trim() || !bodyEmpty) {
      try {
        const all = JSON.parse(localStorage.getItem(DRAFTS_KEY) || "[]");
        const updated = {
          id: draftId,
          provider,
          account: provider === "gmail" ? (account || null) : null,
          mailbox: provider === "outlook" ? mailbox : undefined,
          to, cc, subject,
          body: bodyRef.current?.innerHTML ?? "",
          updatedAt: new Date().toISOString(),
        };
        const idx = all.findIndex((d: any) => d.id === draftId);
        if (idx >= 0) all[idx] = updated; else all.push(updated);
        localStorage.setItem(DRAFTS_KEY, JSON.stringify(all));
        window.dispatchEvent(new CustomEvent("mf-drafts-updated"));
      } catch {}
    }
    onClose();
  }

  function handleKeyDown(e: React.KeyboardEvent) {
    if (e.key === "Tab" && aiSuggestion) { e.preventDefault(); acceptGhostText(); return; }
    if (e.key === "Escape") {
      if (windowState === "expanded") { setWindowState("normal"); return; }
      forceSaveAndClose();
    }
    if ((e.ctrlKey || e.metaKey) && e.key === "Enter") handleSend();
  }

  // ────────────────────────────────────────────────────────────────────────
  // Render
  // ────────────────────────────────────────────────────────────────────────
  return (
    <div className="compose-overlay">
      {windowState === "expanded" && (
        <div
          className="dialog-overlay"
          style={{ background: "rgba(0,0,0,0.25)", pointerEvents: "auto" }}
          onClick={() => setWindowState("normal")}
        />
      )}
      <div className="compose" data-state={windowState} onKeyDown={handleKeyDown}>
        <div
          className="compose-header"
          onDoubleClick={() => setWindowState(s => s === "normal" ? "minimized" : "normal")}
        >
          <div className="compose-title">
            {sendState === "sent" ? (
              <><Icon name="check" size={14} className="" /><span style={{ color: "var(--success)" }}>Sent</span></>
            ) : sendState === "sending" ? (
              <><Spinner size={13} /> Sending…</>
            ) : (
              <>
                {provider === "gmail" ? <Icon name="logo-gmail" size={13} /> : <Icon name="logo-outlook" size={13} />}
                <span>New message</span>
                {subject && <span style={{ color: "var(--text-3)", fontWeight: 500 }}> — {subject}</span>}
              </>
            )}
          </div>
          <div className="compose-actions">
            <button className="icon-btn" title={windowState === "minimized" ? "Restore" : "Minimize"}
              onClick={() => setWindowState(s => s === "minimized" ? "normal" : "minimized")}>
              <Icon name="minus" size={14} />
            </button>
            <button className="icon-btn" title={windowState === "expanded" ? "Exit full screen" : "Full screen"}
              onClick={() => setWindowState(s => s === "expanded" ? "normal" : "expanded")}>
              <Icon name="maximize" size={13} />
            </button>
            <button className="icon-btn" title="Close" onClick={forceSaveAndClose}>
              <Icon name="close" size={14} />
            </button>
          </div>
        </div>

        <div style={{ display: windowState === "minimized" ? "none" : "contents" }}>
          <>
            <div className="compose-fields">
              <ContactInput
                label="To"
                value={to}
                onChange={setTo}
                placeholder="recipient@domain.com"
                inputRef={toRef}
                provider={provider}
                account={account}
                mailbox={mailbox}
                extra={!showCcBcc && <button onClick={() => setShowCcBcc(true)}>Cc / Bcc</button>}
              />
              {showCcBcc && (
                <>
                  <ContactInput
                    label="Cc"
                    value={cc}
                    onChange={setCc}
                    provider={provider}
                    account={account}
                    mailbox={mailbox}
                  />
                  <ContactInput
                    label="Bcc"
                    value={bcc}
                    onChange={setBcc}
                    provider={provider}
                    account={account}
                    mailbox={mailbox}
                  />
                </>
              )}
              <div className="field-row" style={{ borderBottom: "1px solid var(--border)" }}>
                <label>Subject</label>
                <input type="text" value={subject} onChange={e => setSubject(e.target.value)} />
              </div>
            </div>

            <div className="compose-body-wrap">
              <div
                ref={bodyRef}
                className="compose-body scroll"
                contentEditable
                suppressContentEditableWarning
                onInput={onBodyInput}
                onKeyDown={handleBodyKeyDown}
                data-empty={bodyEmpty && !aiSuggestion}
              />
              {defaultQuote && (
                <div style={{ padding: "0 16px 8px" }}>
                  <button
                    onClick={() => setShowQuote(q => !q)}
                    style={{
                      fontSize: 11, color: "var(--text-3)",
                      padding: "2px 8px", borderRadius: 4, background: "var(--surface-2)",
                      letterSpacing: 1,
                    }}
                  >· · ·</button>
                  {showQuote && (
                    <div
                      style={{
                        marginTop: 6,
                        borderLeft: "2px solid var(--border-strong)",
                        paddingLeft: 12,
                        color: "var(--text-3)",
                        fontSize: 12,
                      }}
                      dangerouslySetInnerHTML={{ __html: defaultQuote }}
                    />
                  )}
                </div>
              )}
            </div>

            {/* AI suggestion bar — shows above the toolbar when a ghost is live */}
            {aiState === "done" && aiSuggestion && (
              <div className="ai-prompt-bar" style={{ background: "var(--accent-soft)" }}>
                <Icon name="sparkles" size={13} />
                <span style={{ fontSize: 11.5, color: "var(--text-2)", fontWeight: 500 }}>AI suggestion ready</span>
                <span style={{ flex: 1 }} />
                <button className="btn ghost" style={{ height: 24, fontSize: 11, padding: "0 8px" }} onMouseDown={e => { e.preventDefault(); acceptGhostText(); }}>
                  <Icon name="check" size={11} /> Accept
                </button>
                <button className="btn ghost" style={{ height: 24, fontSize: 11, padding: "0 8px" }} onMouseDown={e => { e.preventDefault(); editGhostText(); }}>
                  <Icon name="edit" size={11} /> Edit
                </button>
                <button className="btn ghost" style={{ height: 24, fontSize: 11, padding: "0 8px" }} onMouseDown={e => { e.preventDefault(); runAiSuggest(true); }}>
                  <Icon name="refresh" size={11} /> Regenerate
                </button>
                <button className="icon-btn" onMouseDown={e => { e.preventDefault(); dismissGhost(); }}>
                  <Icon name="x" size={11} />
                </button>
              </div>
            )}

            {aiState === "error" && aiError && (
              <div className="ai-prompt-bar" style={{ background: "rgba(220,38,38,0.08)", color: "var(--danger)" }}>
                <Icon name="alert-circle" size={13} />
                <span style={{ flex: 1, fontSize: 11.5 }}>{aiError}</span>
                <button className="icon-btn" onClick={() => setAiError("")}>
                  <Icon name="x" size={11} />
                </button>
              </div>
            )}

            {/* AI intent input — collect user direction before generating */}
            {showAiInput && (
              <div className="ai-prompt-bar">
                <Icon name="sparkles" size={13} />
                <input
                  autoFocus
                  ref={aiInputRef}
                  placeholder={defaultQuote ? "What should this reply say?" : "Describe what you want to write…"}
                  value={aiPromptText}
                  onChange={e => setAiPromptText(e.target.value)}
                  onKeyDown={handleAiInputKeyDown}
                />
                <button
                  className="btn primary"
                  style={{ height: 24, padding: "0 10px", fontSize: 11 }}
                  disabled={!aiPromptText.trim() || aiState === "loading"}
                  onMouseDown={e => { e.preventDefault(); if (aiPromptText.trim()) runAiSuggest(false, aiPromptText.trim()); }}
                >
                  {aiState === "loading" ? <Spinner size={11} /> : "Generate"}
                </button>
                <button className="icon-btn" onClick={() => { setShowAiInput(false); setAiPromptText(""); }}>
                  <Icon name="x" size={11} />
                </button>
              </div>
            )}

            {/* Attachment chips */}
            {attachments.length > 0 && (
              <div className="compose-attach-list">
                {attachments.map((a, i) => (
                  <span key={i} className="attach-pill">
                    <Icon name="paperclip" size={11} /> {a.name}
                    <span className="tabular text-faint" style={{ marginLeft: 4 }}>{formatFileSize(a.size)}</span>
                    <button onClick={() => removeAttachment(i)} title="Remove">
                      <Icon name="x" size={11} />
                    </button>
                  </span>
                ))}
              </div>
            )}

            {errorMsg && (
              <div className="ai-prompt-bar" style={{ background: "rgba(220,38,38,0.08)", color: "var(--danger)" }}>
                <Icon name="alert-circle" size={13} />
                <span style={{ flex: 1, fontSize: 11.5 }}>{errorMsg}</span>
                <button className="icon-btn" onClick={() => setErrorMsg("")}>
                  <Icon name="x" size={11} />
                </button>
              </div>
            )}

            <div className="compose-toolbar">
              <div className="group">
                <button className="tb-btn" title="Bold (⌘B)" onMouseDown={e => { e.preventDefault(); fmt("bold"); }}><Icon name="bold" size={12} /></button>
                <button className="tb-btn" title="Italic (⌘I)" onMouseDown={e => { e.preventDefault(); fmt("italic"); }}><Icon name="italic" size={12} /></button>
                <button className="tb-btn" title="Underline (⌘U)" onMouseDown={e => { e.preventDefault(); fmt("underline"); }}><Icon name="underline" size={12} /></button>
              </div>
              <div className="group">
                <button className="tb-btn" title="Bullet list" onMouseDown={e => { e.preventDefault(); fmt("insertUnorderedList"); }}><Icon name="list" size={12} /></button>
                <button className="tb-btn" title="Numbered list" onMouseDown={e => { e.preventDefault(); fmt("insertOrderedList"); }}><Icon name="list-ol" size={12} /></button>
              </div>
              <div className="group">
                <button className="tb-btn" title="Insert link" onMouseDown={e => { e.preventDefault(); openLinkDialog(); }}><Icon name="link" size={12} /></button>
                <button className="tb-btn" title="Attach file" onMouseDown={e => { e.preventDefault(); fileInputRef.current?.click(); }}><Icon name="paperclip" size={12} /></button>
              </div>
              <div className="group" style={{ marginLeft: "auto" }}>
                <button
                  className="btn ghost"
                  style={{
                    height: 26, padding: "0 10px", fontSize: 11.5,
                    color: aiSuggestion ? "var(--text)" : "var(--accent)",
                    background: aiSuggestion ? "var(--accent-soft)" : "transparent",
                  }}
                  onMouseDown={e => { e.preventDefault(); handleAiButtonClick(); }}
                  title={aiSuggestion ? "Dismiss suggestion" : "AI Suggest"}
                  disabled={aiState === "loading"}
                >
                  {aiState === "loading" ? <Spinner size={11} /> : <Icon name="sparkles" size={12} />}
                  Draft with AI
                </button>
              </div>

              <input
                ref={fileInputRef}
                type="file"
                multiple
                style={{ display: "none" }}
                onChange={handleFilePick}
              />
            </div>

            <div className="compose-footer">
              <div style={{ fontSize: 11, color: "var(--text-faint)" }}>
                {savedAt ? `Draft saved · ${savedAt.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })}` : "—"}
              </div>
              <div style={{ display: "flex", gap: 6 }}>
                <button className="btn ghost danger" onClick={discardDraft}>
                  <Icon name="trash" size={12} /> Discard
                </button>
                <button
                  className="btn primary"
                  onClick={handleSend}
                  disabled={sendState === "sending" || sendState === "sent"}
                >
                  {sendState === "sending" ? <Spinner size={11} className="" /> : <Icon name="send" size={11} />}
                  {sendState === "sending" ? "Sending" : sendState === "sent" ? "Sent" : "Send"}
                  <span className="kbd" style={{ marginLeft: 4, background: "rgba(255,255,255,0.15)", borderColor: "rgba(255,255,255,0.2)", color: "rgba(255,255,255,0.9)" }}>⌘↵</span>
                </button>
              </div>
            </div>

            {/* Insert-link dialog */}
            {showLinkDialog && (
              <div className="dialog-overlay" onClick={() => { setShowLinkDialog(false); setLinkUrl(""); }}>
                <div className="dialog" onClick={e => e.stopPropagation()}>
                  <h3>Insert link</h3>
                  <input
                    ref={linkInputRef}
                    type="url"
                    placeholder="https://example.com"
                    value={linkUrl}
                    onChange={e => setLinkUrl(e.target.value)}
                    onKeyDown={e => {
                      if (e.key === "Enter") { e.preventDefault(); insertLink(); }
                      if (e.key === "Escape") { setShowLinkDialog(false); setLinkUrl(""); }
                    }}
                  />
                  <div className="dialog-footer">
                    <button className="btn" onClick={() => { setShowLinkDialog(false); setLinkUrl(""); }}>Cancel</button>
                    <button className="btn primary" onClick={insertLink} disabled={!linkUrl.trim()}>Insert</button>
                  </div>
                </div>
              </div>
            )}
          </>
        </div>
      </div>
    </div>
  );
}
