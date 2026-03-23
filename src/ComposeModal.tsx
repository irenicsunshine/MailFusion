import { useState, useRef, useEffect } from "react";
import { invoke } from "@tauri-apps/api/core";

interface ComposeModalProps {
  onClose: () => void;
  provider?: "gmail" | "outlook";
  mailbox?: string;
  defaultTo?: string;
  defaultSubject?: string;
  defaultBody?: string;
  defaultQuote?: string;
}

interface AttachFile {
  name: string;
  size: number;
  data: string;       // base64
  contentType: string;
}

type SendState = "idle" | "sending" | "sent" | "error";

export default function ComposeModal({
  onClose,
  provider = "outlook",
  mailbox = "",
  defaultTo = "",
  defaultSubject = "",
  defaultBody = "",
  defaultQuote = "",
}: ComposeModalProps) {
  const [to, setTo] = useState(defaultTo);
  const [cc, setCc] = useState("");
  const [subject, setSubject] = useState(defaultSubject);
  const [sendState, setSendState] = useState<SendState>("idle");
  const [errorMsg, setErrorMsg] = useState("");
  const [minimized, setMinimized] = useState(false);
  const [expanded, setExpanded] = useState(false);
  const [bodyEmpty, setBodyEmpty] = useState(!defaultBody);
  const [showQuote, setShowQuote] = useState(false);
  const [attachments, setAttachments] = useState<AttachFile[]>([]);
  const [showLinkDialog, setShowLinkDialog] = useState(false);
  const [linkUrl, setLinkUrl] = useState("");

  const toRef = useRef<HTMLInputElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const linkInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (defaultBody) {
      const apply = () => {
        if (bodyRef.current) {
          bodyRef.current.innerHTML = defaultBody;
          setBodyEmpty(false);
        }
      };
      requestAnimationFrame(apply);
    }
    if (!defaultTo) toRef.current?.focus();
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  // Focus link input when dialog opens
  useEffect(() => {
    if (showLinkDialog) {
      setTimeout(() => linkInputRef.current?.focus(), 30);
    }
  }, [showLinkDialog]);

  function fmt(command: string, value?: string) {
    document.execCommand(command, false, value);
    bodyRef.current?.focus();
  }

  function handleBodyInput() {
    const html = bodyRef.current?.innerHTML ?? "";
    setBodyEmpty(html === "" || html === "<br>");
  }

  function openLinkDialog() {
    // Save selection so we can apply it after the dialog
    setLinkUrl("");
    setShowLinkDialog(true);
  }

  function insertLink() {
    const url = linkUrl.trim();
    if (url) fmt("createLink", url);
    setShowLinkDialog(false);
    setLinkUrl("");
  }

  function handleLinkKeyDown(e: React.KeyboardEvent) {
    if (e.key === "Enter") { e.preventDefault(); insertLink(); }
    if (e.key === "Escape") { setShowLinkDialog(false); setLinkUrl(""); }
  }

  function handleFilePick(e: React.ChangeEvent<HTMLInputElement>) {
    const files = Array.from(e.target.files ?? []);
    files.forEach(file => {
      const reader = new FileReader();
      reader.onload = () => {
        const result = reader.result as string;
        // result is "data:<mime>;base64,<data>" — strip the prefix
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
    // Reset so picking the same file again re-triggers
    e.target.value = "";
  }

  function removeAttachment(idx: number) {
    setAttachments(prev => prev.filter((_, i) => i !== idx));
  }

  async function handleSend() {
    if (!to.trim()) { toRef.current?.focus(); return; }
    if (!subject.trim()) { setErrorMsg("Subject is required."); return; }

    const bodyHtml = bodyRef.current?.innerHTML ?? "";
    const fullBody = defaultQuote ? `${bodyHtml}${defaultQuote}` : bodyHtml;
    setSendState("sending");
    setErrorMsg("");

    const attachPayload = attachments.map(a => ({
      name: a.name,
      data: a.data,
      content_type: a.contentType,
    }));

    try {
      const cmd = provider === "gmail" ? "send_gmail_email" : "send_outlook_email";
      await invoke(cmd, {
        to: to.trim(),
        subject: subject.trim(),
        body: fullBody,
        cc: cc.trim() || null,
        attachments: attachPayload.length > 0 ? attachPayload : null,
        ...(provider === "outlook" ? { mailbox: mailbox || null } : {}),
      });
      setSendState("sent");
      setTimeout(onClose, 1200);
    } catch (err) {
      setSendState("error");
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  }

  function handleKeyDown(e: React.KeyboardEvent) {
    if (e.key === "Escape") { if (expanded) { setExpanded(false); return; } onClose(); }
    if ((e.ctrlKey || e.metaKey) && e.key === "Enter") handleSend();
  }

  function formatSize(bytes: number) {
    if (bytes < 1024) return `${bytes} B`;
    if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  }

  const containerStyle: React.CSSProperties = minimized
    ? { width: 300, height: 48 }
    : expanded
    ? { width: "min(860px, 88vw)", height: "85vh", top: "50%", left: "50%", transform: "translate(-50%, -50%)", bottom: "unset", right: "unset" }
    : { width: 560, height: attachments.length > 0 ? 580 : 540 };

  return (
    <>
      {expanded && !minimized && (
        <div className="compose-backdrop" onClick={() => setExpanded(false)} />
      )}
      <div
        className="compose-modal"
        style={containerStyle}
        onKeyDown={handleKeyDown}
      >
        {/* ── Title bar ── */}
        <div className="compose-titlebar">
          <div className="compose-titlebar-left">
            {provider === "gmail" ? (
              <svg width="14" height="14" viewBox="0 0 48 48" fill="none">
                <rect width="48" height="48" rx="4" fill="#EA4335" />
                <path d="M8 14h32v22H8V14z" fill="white" />
                <path d="M8 14l16 13L40 14" stroke="#EA4335" strokeWidth="2.5" fill="none" />
              </svg>
            ) : (
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none">
                <rect width="24" height="24" rx="3" fill="#0078D4" />
                <ellipse cx="9" cy="12" rx="4" ry="5" fill="white" />
                <ellipse cx="9" cy="12" rx="2.5" ry="3.5" fill="#0078D4" />
                <rect x="13" y="8" width="9" height="8" rx="1" fill="#50D9FF" opacity="0.9" />
              </svg>
            )}
            <span>New Message</span>
          </div>
          <div className="compose-titlebar-right">
            <button className="compose-ctrl-btn" title={minimized ? "Restore" : "Minimize"}
              onClick={() => setMinimized(m => !m)}>
              <svg width="12" height="12" viewBox="0 0 12 12"><rect y="5.5" width="12" height="1.5" fill="currentColor" /></svg>
            </button>
            {!minimized && (
              <button className="compose-ctrl-btn" title={expanded ? "Shrink" : "Expand"}
                onClick={() => { setExpanded(e => !e); setMinimized(false); }}>
                {expanded
                  ? <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.5"><path d="M8 4L4 8M4 4v4h4" /></svg>
                  : <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.5"><path d="M4 8l4-4M8 8V4H4" /></svg>
                }
              </button>
            )}
            <button className="compose-ctrl-btn" title="Close" onClick={onClose}>
              <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.8">
                <path d="M1 1l10 10M11 1L1 11" />
              </svg>
            </button>
          </div>
        </div>

        {!minimized && (
          <>
            {/* ── Header fields ── */}
            <div className="compose-fields">
              <div className="compose-field-row">
                <span className="compose-field-label">To</span>
                <input ref={toRef} type="email" value={to} onChange={e => setTo(e.target.value)}
                  placeholder="Recipients" className="compose-field-input" />
              </div>
              <div className="compose-field-row">
                <span className="compose-field-label">Cc</span>
                <input type="email" value={cc} onChange={e => setCc(e.target.value)}
                  placeholder="Cc recipients" className="compose-field-input" />
              </div>
              <div className="compose-field-row">
                <span className="compose-field-label">Subject</span>
                <input type="text" value={subject} onChange={e => setSubject(e.target.value)}
                  placeholder="Subject" className="compose-field-input" />
              </div>
            </div>

            {/* ── Body ── */}
            <div className="compose-body-wrap">
              {bodyEmpty && <p className="compose-placeholder">Write your message…</p>}
              <div ref={bodyRef} contentEditable suppressContentEditableWarning
                onInput={handleBodyInput} className="compose-body" />
            </div>

            {/* ── Quoted body toggle ── */}
            {defaultQuote && (
              <div className="compose-quote-section">
                <button
                  className="compose-quote-toggle"
                  title={showQuote ? "Hide quoted text" : "Show quoted text"}
                  onClick={() => setShowQuote(q => !q)}
                >
                  · · ·
                </button>
                {showQuote && (
                  <div
                    className="compose-quote-body"
                    dangerouslySetInnerHTML={{ __html: defaultQuote }}
                  />
                )}
              </div>
            )}

            {/* ── Attachments chips ── */}
            {attachments.length > 0 && (
              <div className="compose-attachments">
                {attachments.map((f, i) => (
                  <div key={i} className="compose-attach-chip">
                    <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                      <path d="M21.44 11.05l-9.19 9.19a6 6 0 0 1-8.49-8.49l9.19-9.19a4 4 0 0 1 5.66 5.66l-9.2 9.19a2 2 0 0 1-2.83-2.83l8.49-8.48" />
                    </svg>
                    <span className="compose-attach-name">{f.name}</span>
                    <span className="compose-attach-size">{formatSize(f.size)}</span>
                    <button className="compose-attach-remove" onClick={() => removeAttachment(i)} title="Remove">
                      <svg width="10" height="10" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="2">
                        <path d="M1 1l10 10M11 1L1 11" />
                      </svg>
                    </button>
                  </div>
                ))}
              </div>
            )}

            {errorMsg && <p className="compose-error">{errorMsg}</p>}

            {/* ── Toolbar + Send ── */}
            <div className="compose-footer">
              <div className="compose-toolbar">
                <FmtBtn title="Bold (Ctrl+B)"      onClick={() => fmt("bold")}>
                  <svg width="13" height="13" viewBox="0 0 14 14"><text y="12" fontSize="13" fontWeight="900" fill="currentColor">B</text></svg>
                </FmtBtn>
                <FmtBtn title="Italic (Ctrl+I)"    onClick={() => fmt("italic")}>
                  <svg width="13" height="13" viewBox="0 0 14 14"><text x="3" y="12" fontSize="13" fontStyle="italic" fill="currentColor">I</text></svg>
                </FmtBtn>
                <FmtBtn title="Underline (Ctrl+U)" onClick={() => fmt("underline")}>
                  <svg width="13" height="13" viewBox="0 0 14 14">
                    <text y="11" fontSize="12" textDecoration="underline" fill="currentColor">U</text>
                    <line x1="1" y1="13" x2="11" y2="13" stroke="currentColor" strokeWidth="1.2" />
                  </svg>
                </FmtBtn>
                <div className="compose-divider" />
                <FmtBtn title="Bullet list" onClick={() => fmt("insertUnorderedList")}>
                  <svg width="13" height="13" viewBox="0 0 14 14" fill="currentColor">
                    <circle cx="2" cy="4" r="1.2" /><rect x="5" y="3.2" width="8" height="1.4" />
                    <circle cx="2" cy="9" r="1.2" /><rect x="5" y="8.2" width="8" height="1.4" />
                  </svg>
                </FmtBtn>
                <FmtBtn title="Numbered list" onClick={() => fmt("insertOrderedList")}>
                  <svg width="13" height="13" viewBox="0 0 14 14" fill="currentColor">
                    <text x="0" y="5.5" fontSize="5">1.</text>
                    <rect x="5" y="3.2" width="8" height="1.4" />
                    <text x="0" y="10.5" fontSize="5">2.</text>
                    <rect x="5" y="8.2" width="8" height="1.4" />
                  </svg>
                </FmtBtn>
                <div className="compose-divider" />
                <FmtBtn title="Insert link" onClick={openLinkDialog}>
                  <svg width="13" height="13" viewBox="0 0 14 14" fill="none" stroke="currentColor" strokeWidth="1.5">
                    <path d="M5.5 8.5a3 3 0 0 0 4.2 0l1.5-1.5a3 3 0 0 0-4.2-4.2L6 3.8" />
                    <path d="M8.5 5.5a3 3 0 0 0-4.2 0L2.8 7A3 3 0 0 0 7 11.2l1-.9" />
                  </svg>
                </FmtBtn>
                <div className="compose-divider" />
                {/* Attach file button */}
                <FmtBtn title="Attach file" onClick={() => fileInputRef.current?.click()}>
                  <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                    <path d="M21.44 11.05l-9.19 9.19a6 6 0 0 1-8.49-8.49l9.19-9.19a4 4 0 0 1 5.66 5.66l-9.2 9.19a2 2 0 0 1-2.83-2.83l8.49-8.48" />
                  </svg>
                </FmtBtn>
                <input
                  ref={fileInputRef}
                  type="file"
                  multiple
                  style={{ display: "none" }}
                  onChange={handleFilePick}
                />
              </div>

              <div className="compose-send-row">
                <button className={`compose-send-btn${sendState === "sent" ? " sent" : ""}`}
                  onClick={handleSend}
                  disabled={sendState === "sending" || sendState === "sent"}>
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                    <path d="M22 2L11 13M22 2L15 22l-4-9-9-4 20-7z" />
                  </svg>
                  {sendState === "sending" ? "Sending…" : sendState === "sent" ? "Sent!" : "Send"}
                </button>
                <div className="compose-send-hint">
                  <span>Ctrl+Enter</span>
                  <button className="compose-discard-btn" title="Discard" onClick={onClose}>
                    <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                      <polyline points="3 6 5 6 21 6" />
                      <path d="M19 6l-1 14H6L5 6M10 11v6M14 11v6M9 6V4h6v2" />
                    </svg>
                  </button>
                </div>
              </div>
            </div>

            {/* ── Custom link dialog ── */}
            {showLinkDialog && (
              <div className="compose-link-dialog-overlay" onClick={() => { setShowLinkDialog(false); setLinkUrl(""); }}>
                <div className="compose-link-dialog" onClick={e => e.stopPropagation()}>
                  <p className="compose-link-dialog-title">Insert link</p>
                  <input
                    ref={linkInputRef}
                    type="url"
                    className="compose-link-input"
                    placeholder="https://example.com"
                    value={linkUrl}
                    onChange={e => setLinkUrl(e.target.value)}
                    onKeyDown={handleLinkKeyDown}
                  />
                  <div className="compose-link-dialog-btns">
                    <button className="compose-link-cancel" onClick={() => { setShowLinkDialog(false); setLinkUrl(""); }}>
                      Cancel
                    </button>
                    <button className="compose-link-insert" onClick={insertLink}>
                      Insert
                    </button>
                  </div>
                </div>
              </div>
            )}
          </>
        )}
      </div>
    </>
  );
}

function FmtBtn({ onClick, title, children }: {
  onClick: () => void;
  title: string;
  children: React.ReactNode;
}) {
  return (
    <button className="compose-fmt-btn"
      onMouseDown={e => { e.preventDefault(); onClick(); }}
      title={title}>
      {children}
    </button>
  );
}
