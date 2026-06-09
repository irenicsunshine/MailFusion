// MailList + ReadingPane + ThreadMessage — shared between Gmail and Outlook tabs

import { useState, useEffect, useLayoutEffect, useMemo } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";
import {
  Avatar, Icon, Spinner,
  parseSender, formatDate, formatFullDate, formatFileSize, attTypeFromName,
} from "./ui";
import type { Theme } from "./ui";
import type { Attachment, EmailBody } from "./types";

// ────────────────────────────────────────────────────────────────────────────
// Open links inside email iframes via the system browser
// ────────────────────────────────────────────────────────────────────────────
export function setupIframeLinks(iframe: HTMLIFrameElement) {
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

function extractEmailBodyMarkup(html: string): string {
  const bodyMatch = html.match(/<body\b[^>]*>([\s\S]*?)<\/body>/i);
  if (bodyMatch) return bodyMatch[1];
  return html
    .replace(/<!doctype[^>]*>/gi, "")
    .replace(/<head\b[^>]*>[\s\S]*?<\/head>/gi, "")
    .replace(/<\/?(html|body)\b[^>]*>/gi, "");
}

function colorLooksLight(value: string | null | undefined): boolean {
  const color = (value ?? "").trim().toLowerCase();
  if (!color || color === "transparent" || color === "none" || color === "inherit") return false;
  if (["white", "snow", "ivory", "ghostwhite", "whitesmoke", "floralwhite"].includes(color)) return true;

  const hex = color.match(/#([0-9a-f]{3,8})\b/i);
  if (hex) {
    let raw = hex[1];
    if (raw.length === 3 || raw.length === 4) {
      raw = raw.split("").map(ch => ch + ch).join("");
    }
    if (raw.length >= 6) {
      const r = parseInt(raw.slice(0, 2), 16);
      const g = parseInt(raw.slice(2, 4), 16);
      const b = parseInt(raw.slice(4, 6), 16);
      const a = raw.length >= 8 ? parseInt(raw.slice(6, 8), 16) / 255 : 1;
      if (a < 0.05) return false;
      return (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255 > 0.82;
    }
  }

  const rgb = color.match(/rgba?\(\s*([\d.]+%?)\D+([\d.]+%?)\D+([\d.]+%?)/i);
  if (rgb) {
    const to255 = (part: string) => part.endsWith("%") ? parseFloat(part) * 2.55 : parseFloat(part);
    const r = to255(rgb[1]);
    const g = to255(rgb[2]);
    const b = to255(rgb[3]);
    return (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255 > 0.82;
  }

  return false;
}

function meaningfulText(node: Node | null): string {
  return (node?.textContent ?? "").replace(/\s+/g, " ").trim();
}

function looksLikeReplyHeader(node: Node | null): boolean {
  const text = meaningfulText(node).toLowerCase();
  if (!text.startsWith("from:")) return false;
  return text.includes(" sent:") && text.includes(" to:") && text.includes(" subject:");
}

function looksLikeMeetingHeader(node: Node | null): boolean {
  const text = meaningfulText(node).toLowerCase();
  return looksLikeReplyHeader(node) && text.includes(" when:") && text.includes(" where:");
}

function previousMeaningfulSibling(node: ChildNode): ChildNode | null {
  let sibling = node.previousSibling;
  while (sibling && meaningfulText(sibling) === "") {
    sibling = sibling.previousSibling;
  }
  return sibling;
}

function nextMeaningfulSibling(node: ChildNode): ChildNode | null {
  let sibling = node.nextSibling;
  while (sibling && meaningfulText(sibling) === "") {
    sibling = sibling.nextSibling;
  }
  return sibling;
}

function hideNodeAndFollowing(node: ChildNode, label = "Show previous message") {
  const parent = node.parentNode;
  if (!parent) return;

  const details = document.createElement("details");
  details.style.marginTop = "1em";
  details.style.cursor = "pointer";
  
  const summary = document.createElement("summary");
  summary.style.color = "#888";
  summary.style.fontWeight = "bold";
  summary.style.userSelect = "none";
  summary.style.outline = "none";
  summary.textContent = label;
  details.appendChild(summary);

  const wrapper = document.createElement("div");
  wrapper.style.marginTop = "0.5em";
  wrapper.style.paddingLeft = "0.5em";
  wrapper.style.borderLeft = "2px solid #ccc";
  details.appendChild(wrapper);

  parent.insertBefore(details, node);

  let current: ChildNode | null = node;
  while (current) {
    const nextSibling: ChildNode | null = current.nextSibling;
    wrapper.appendChild(current);
    current = nextSibling;
  }
}

function stripQuotedReplyHistory(root: DocumentFragment) {
  root.querySelectorAll<HTMLElement>(".gmail_quote, .yahoo_quoted, blockquote[type='cite']").forEach(el => {
    const parent = el.parentNode;
    if (!parent) return;
    const details = document.createElement("details");
    details.style.marginTop = "1em";
    details.style.cursor = "pointer";
    const summary = document.createElement("summary");
    summary.style.color = "#888";
    summary.style.fontWeight = "bold";
    summary.style.userSelect = "none";
    summary.style.outline = "none";
    summary.textContent = "• • •";
    details.appendChild(summary);
    parent.insertBefore(details, el);
    details.appendChild(el);
  });

  root.querySelectorAll("hr").forEach(hr => {
    const next = nextMeaningfulSibling(hr);
    if (next && looksLikeMeetingHeader(next)) return;
    if (next && looksLikeReplyHeader(next)) {
      hideNodeAndFollowing(hr);
    }
  });

  Array.from(root.querySelectorAll<HTMLElement>("*")).forEach(el => {
    if (!root.contains(el)) return;

    const id = el.id.toLowerCase();
    const className = typeof el.className === "string" ? el.className.toLowerCase() : "";
    const isKnownReplyMarker =
      id.includes("divrplyfwdmsg") ||
      id.includes("replyfwdmsg") ||
      className.includes("moz-cite-prefix");

    if (!isKnownReplyMarker && !looksLikeReplyHeader(el)) return;
    if (looksLikeMeetingHeader(el)) return;

    const previous = previousMeaningfulSibling(el);
    const cutoff = previous instanceof HTMLHRElement ? previous : el;
    hideNodeAndFollowing(cutoff);
  });
}

function normalizeEmailBodyMarkup(markup: string, dark: boolean): string {
  try {
    const template = document.createElement("template");
    template.innerHTML = markup;
    stripQuotedReplyHistory(template.content);
    template.content.querySelectorAll<HTMLElement>("[style]").forEach(el => {
      el.style.removeProperty("color");
      if (dark && colorLooksLight(el.style.backgroundColor || el.style.background)) {
        el.style.removeProperty("background");
        el.style.removeProperty("background-color");
        el.style.removeProperty("background-image");
      }
    });
    template.content.querySelectorAll("font[color]").forEach(el => {
      el.removeAttribute("color");
    });
    if (dark) {
      template.content.querySelectorAll<HTMLElement>("[bgcolor]").forEach(el => {
        if (colorLooksLight(el.getAttribute("bgcolor"))) {
          el.removeAttribute("bgcolor");
        }
      });
    }
    return template.innerHTML;
  } catch {
    return markup;
  }
}

function buildThemedEmailDocument(html: string, theme: Theme): string {
  const dark = theme === "dark";
  const text = dark ? "#e4e4e7" : "#18181b";
  const muted = dark ? "#a1a1aa" : "#52525b";
  const link = dark ? "#a5b4fc" : "#4f46e5";
  const quoteBorder = dark ? "#3f3f46" : "#d4d4d8";
  const body = normalizeEmailBodyMarkup(extractEmailBodyMarkup(html), dark);
  const darkContainerBackgroundReset = dark ? `
    #mailfusion-email-root table,
    #mailfusion-email-root tbody,
    #mailfusion-email-root thead,
    #mailfusion-email-root tfoot,
    #mailfusion-email-root tr,
    #mailfusion-email-root td,
    #mailfusion-email-root th,
    #mailfusion-email-root div,
    #mailfusion-email-root p,
    #mailfusion-email-root center,
    #mailfusion-email-root section,
    #mailfusion-email-root article {
      background: transparent !important;
      background-color: transparent !important;
      background-image: none !important;
    }` : "";

  return `<!doctype html>
<html data-mailfusion-email="true">
<head>
  <meta charset="utf-8" />
  <meta name="color-scheme" content="${theme}" />
  <style>
    :root { color-scheme: ${theme}; }
    html,
    body {
      overflow: hidden !important;
      margin: 0 !important;
      padding: 0 !important;
      background: transparent !important;
      background-color: transparent !important;
      color: ${text} !important;
      font-family: Georgia, "Times New Roman", Times, serif !important;
      font-size: 14px !important;
      font-weight: 400 !important;
      line-height: 1.6 !important;
      min-width: 0 !important;
    }
    #mailfusion-email-root {
      background: transparent !important;
      color: ${text} !important;
      font-weight: 400 !important;
      max-width: 100% !important;
      overflow-wrap: break-word !important;
      word-break: normal !important;
    }
    #mailfusion-email-root,
    #mailfusion-email-root > div,
    #mailfusion-email-root > center,
    #mailfusion-email-root > table,
    #mailfusion-email-root > div > table {
      background: transparent !important;
      background-color: transparent !important;
    }
    ${darkContainerBackgroundReset}
    #mailfusion-email-root * {
      box-sizing: border-box !important;
      font-family: inherit !important;
      color: ${text} !important;
      max-width: 100% !important;
    }
    #mailfusion-email-root p,
    #mailfusion-email-root div,
    #mailfusion-email-root span,
    #mailfusion-email-root font,
    #mailfusion-email-root font *,
    #mailfusion-email-root table,
    #mailfusion-email-root tbody,
    #mailfusion-email-root tr,
    #mailfusion-email-root td,
    #mailfusion-email-root th,
    #mailfusion-email-root li {
      color: ${text} !important;
      font-weight: 400 !important;
    }
    #mailfusion-email-root b,
    #mailfusion-email-root strong,
    #mailfusion-email-root b *,
    #mailfusion-email-root strong * {
      font-weight: 700 !important;
    }
    #mailfusion-email-root h1,
    #mailfusion-email-root h2,
    #mailfusion-email-root h3,
    #mailfusion-email-root h4,
    #mailfusion-email-root h5,
    #mailfusion-email-root h6 {
      font-weight: 700 !important;
    }
    #mailfusion-email-root a,
    #mailfusion-email-root a span {
      color: ${link} !important;
      text-decoration-color: ${link} !important;
    }
    #mailfusion-email-root img {
      max-width: 100% !important;
      height: auto !important;
    }
    #mailfusion-email-root img.mailfusion-logo-image {
      display: inline-block !important;
      padding: 6px 8px !important;
      border-radius: 8px !important;
      background: ${dark ? "rgba(248, 241, 232, 0.92)" : "transparent"} !important;
      box-shadow: ${dark ? "0 0 0 1px rgba(255,255,255,0.12), 0 6px 18px rgba(0,0,0,0.18)" : "none"} !important;
      vertical-align: middle !important;
    }
    #mailfusion-email-root table {
      max-width: 100% !important;
      border-collapse: collapse;
    }
    #mailfusion-email-root blockquote,
    #mailfusion-email-root blockquote * {
      border-color: ${quoteBorder} !important;
      color: ${muted} !important;
    }
    #mailfusion-email-root pre {
      white-space: pre-wrap !important;
    }
    #mailfusion-email-root > *:first-child {
      margin-top: 0 !important;
    }
    #mailfusion-email-root > *:last-child {
      margin-bottom: 0 !important;
    }
  </style>
</head>
<body>
  <main id="mailfusion-email-root">${body}</main>
</body>
</html>`;
}

function setupIframeWheelForwarding(iframe: HTMLIFrameElement) {
  try {
    const doc = iframe.contentDocument;
    const parentScroller = iframe.closest(".reading-scroll") as HTMLElement | null;
    if (!doc || !parentScroller) return;

    doc.addEventListener("wheel", (event) => {
      const wheel = event as WheelEvent;
      if (wheel.ctrlKey) return;
      parentScroller.scrollBy({
        top: wheel.deltaY,
        left: wheel.deltaX,
        behavior: "auto",
      });
      wheel.preventDefault();
    }, { passive: false, capture: true });
  } catch { /* cross-origin guard */ }
}

function setupIframeImageContrast(iframe: HTMLIFrameElement, theme: Theme) {
  try {
    const doc = iframe.contentDocument;
    if (!doc) return;

    const decorate = () => {
      Array.from(doc.images).forEach(img => {
        img.classList.remove("mailfusion-logo-image");
        if (theme !== "dark") return;

        const width = img.naturalWidth || img.clientWidth || Number(img.getAttribute("width")) || 0;
        const height = img.naturalHeight || img.clientHeight || Number(img.getAttribute("height")) || 0;
        if (width < 24 || height < 12) return;

        const ratio = width / Math.max(height, 1);
        const markers = [
          img.alt,
          img.title,
          img.getAttribute("aria-label"),
          img.getAttribute("src"),
          img.className,
        ].join(" ").toLowerCase();
        const looksNamed = /(logo|brand|signature|wordmark)/.test(markers);
        const looksLikeSignatureLogo = width <= 700 && height <= 220 && ratio >= 1.6;

        if (looksNamed || looksLikeSignatureLogo) {
          img.classList.add("mailfusion-logo-image");
        }
      });
    };

    decorate();
    Array.from(doc.images).forEach(img => {
      if (img.complete) return;
      img.addEventListener("load", decorate, { once: true });
    });
  } catch { /* cross-origin guard */ }
}

type ManagedIframe = HTMLIFrameElement & {
  __mailfusionAutoHeightCleanup?: () => void;
};

function setupIframeAutoHeight(iframe: HTMLIFrameElement) {
  try {
    const managed = iframe as ManagedIframe;
    managed.__mailfusionAutoHeightCleanup?.();

    const doc = iframe.contentDocument;
    if (!doc) return;

    let disposed = false;
    let animationFrame = 0;
    const cleanups: Array<() => void> = [];

    const measure = () => {
      if (disposed) return;
      const root = doc.documentElement;
      const body = doc.body;
      const height = Math.max(
        root?.scrollHeight ?? 0,
        root?.offsetHeight ?? 0,
        body?.scrollHeight ?? 0,
        body?.offsetHeight ?? 0,
      );
      if (height > 0) iframe.style.height = `${Math.ceil(height) + 2}px`;
    };

    const scheduleMeasure = () => {
      if (disposed) return;
      if (animationFrame) cancelAnimationFrame(animationFrame);
      animationFrame = requestAnimationFrame(measure);
    };

    const ResizeObserverCtor = typeof ResizeObserver !== "undefined" ? ResizeObserver : undefined;
    const observer = ResizeObserverCtor ? new ResizeObserverCtor(scheduleMeasure) : null;
    if (observer) {
      observer.observe(doc.documentElement);
      if (doc.body) observer.observe(doc.body);
      cleanups.push(() => observer.disconnect());
    }

    Array.from(doc.images).forEach((img) => {
      if (img.complete) return;
      img.addEventListener("load", scheduleMeasure);
      img.addEventListener("error", scheduleMeasure);
      cleanups.push(() => {
        img.removeEventListener("load", scheduleMeasure);
        img.removeEventListener("error", scheduleMeasure);
      });
    });

    doc.fonts?.ready.then(scheduleMeasure).catch(() => {});
    scheduleMeasure();

    managed.__mailfusionAutoHeightCleanup = () => {
      disposed = true;
      if (animationFrame) cancelAnimationFrame(animationFrame);
      cleanups.forEach((cleanup) => cleanup());
    };
  } catch { /* cross-origin guard */ }
}

// ────────────────────────────────────────────────────────────────────────────
// Email row (list)
// ────────────────────────────────────────────────────────────────────────────
type RowEmail = {
  id: string; from: string; to?: string; subject: string;
  snippet: string; date: string; is_read: boolean;
  has_attachment?: boolean; thread_count?: number;
};

export function MailRow({
  email, active, onClick, folder,
}: {
  email: RowEmail;
  active: boolean;
  onClick: () => void;
  folder: "inbox" | "sent" | "drafts";
}) {
  const sender = parseSender(email.from);
  const isSent = folder === "sent" || folder === "drafts";
  const displayName = isSent ? `To: ${parseSender(email.to || "").name || email.to || "—"}` : sender.name;
  const avatarFrom = isSent ? (email.to || email.from) : email.from;
  return (
    <div className="mail-row" data-active={active} data-unread={!email.is_read} onClick={onClick}>
      <Avatar from={avatarFrom} size={32} radius={5} />
      <div className="row-top">
        <span className="row-sender">
          {folder === "drafts" && <span style={{ color: "var(--danger)", fontWeight: 600 }}>Draft · </span>}
          {displayName}
        </span>
        <span className="row-date tabular">{formatDate(email.date)}</span>
      </div>
      <div className="row-subject">
        <span className="subject-text">{email.subject || "(no subject)"}</span>
        {email.snippet && <span className="row-snippet">— {email.snippet}</span>}
      </div>
      <div className="row-meta">
        {email.thread_count && email.thread_count > 1 ? <span className="row-tag">{email.thread_count}</span> : null}
        {email.has_attachment ? <Icon name="paperclip" size={12} className="row-attach" /> : null}
      </div>
    </div>
  );
}

// ────────────────────────────────────────────────────────────────────────────
// MailList — left/center column
// ────────────────────────────────────────────────────────────────────────────
export type MailFolderId = "inbox" | "sent" | "drafts";
export type FolderId = MailFolderId | "updates" | "bills" | "chat";

export function MailList<T extends RowEmail>({
  emails, selected, onSelect,
  folder, folderName, folderActions,
  loading, searchQuery, setSearchQuery,
  lastRefreshed, refreshing, onRefresh,
  account, accountSwitcher,
  unreadCount,
  onCompose,
  composeLabel = "Compose",
}: {
  emails: T[];
  selected: T | null;
  onSelect: (e: T) => void;
  folder: MailFolderId;
  folderName: string;
  folderActions?: React.ReactNode;
  loading: boolean;
  searchQuery: string;
  setSearchQuery: (s: string) => void;
  lastRefreshed: Date | null;
  refreshing: boolean;
  onRefresh: () => void;
  account: string | null;
  accountSwitcher?: React.ReactNode;
  unreadCount: number;
  onCompose: () => void;
  composeLabel?: string;
}) {
  const q = searchQuery.trim().toLowerCase();
  const filtered = q
    ? emails.filter(e =>
        e.from.toLowerCase().includes(q) ||
        (e.subject || "").toLowerCase().includes(q) ||
        (e.snippet || "").toLowerCase().includes(q))
    : emails;

  return (
    <div className="list-col" style={{ position: "relative" }}>
      <div className="list-header">
        <div className="list-account-row">
          {accountSwitcher ?? (
            <div className="list-account">
              <span className={`dot ${folder === "drafts" ? "gmail" : ""}`} />
              {account || "—"}
            </div>
          )}
          <button className="icon-btn" title="Refresh" onClick={onRefresh} disabled={refreshing}>
            <Icon name="refresh" size={14} className={refreshing ? "spin-icon" : ""} />
          </button>
        </div>

        <div className="list-title-row">
          <div className="list-title">
            {folderName}
            {unreadCount > 0 && <span className="count tabular">{unreadCount}</span>}
          </div>
          <div className="list-actions">{folderActions}</div>
        </div>

        <div className="titlebar-search" style={{ width: "100%", maxWidth: "none", margin: 0 }}>
          <Icon name="search" size={12} />
          <input
            placeholder={`Search ${folderName.toLowerCase()}…`}
            value={searchQuery}
            onChange={e => setSearchQuery(e.target.value)}
          />
          {searchQuery && (
            <button className="icon-btn" style={{ width: 18, height: 18 }} onClick={() => setSearchQuery("")}>
              <Icon name="close" size={11} />
            </button>
          )}
        </div>
      </div>

      <div className="mail-list scroll">
        {loading ? (
          <div className="list-placeholder"><Spinner size={20} /></div>
        ) : filtered.length === 0 ? (
          <div className="list-placeholder">
            <Icon name={q ? "search" : "inbox"} size={32} className="text-faint" />
            <div>{q ? `No results for "${searchQuery}"` : `${folderName} is empty.`}</div>
            {!q && folder === "inbox" && (
              <div style={{ fontSize: 11, color: "var(--text-faint)" }}>You're all caught up.</div>
            )}
          </div>
        ) : (
          filtered.map(email => (
            <MailRow
              key={email.id}
              email={email}
              active={selected?.id === email.id}
              onClick={() => onSelect(email)}
              folder={folder}
            />
          ))
        )}
      </div>

      <div className="list-footer">
        <div className="flex items-center gap-2">
          <div className="live-dot" />
          <span>Live sync</span>
        </div>
        <span>
          {refreshing
            ? "Refreshing…"
            : lastRefreshed
              ? `Updated ${lastRefreshed.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" })}`
              : "—"}
        </span>
      </div>

      <button
        className="btn primary lg"
        style={{ position: "absolute", left: 16, bottom: 50, boxShadow: "var(--shadow-lg)", zIndex: 3 }}
        onClick={onCompose}
      >
        <Icon name="edit" size={13} />
        {composeLabel}
      </button>
    </div>
  );
}

// ────────────────────────────────────────────────────────────────────────────
// AttachmentChip
// ────────────────────────────────────────────────────────────────────────────
function AttachmentChip({ att, onClick, downloading }: { att: Attachment; onClick?: () => void; downloading?: boolean }) {
  const type = attTypeFromName(att.name);
  return (
    <div
      className="att-chip"
      title={onClick ? `Download ${att.name}` : att.name}
      onClick={onClick}
      style={{ cursor: onClick ? "pointer" : "default" }}
    >
      <div className={`att-icon ${type}`}>{downloading ? "…" : (type === "default" ? "FILE" : type.toUpperCase())}</div>
      <div className="att-info">
        <div className="att-name">{att.name}</div>
        <div className="att-size tabular">{formatFileSize(att.size)}</div>
      </div>
    </div>
  );
}

// ────────────────────────────────────────────────────────────────────────────
// ThreadMessage — collapsed pill OR expanded card
// ────────────────────────────────────────────────────────────────────────────
export type ThreadItem = {
  id: string;
  from: string;
  to?: string;
  date: string;
  subject: string;
  snippet: string;
  is_read?: boolean;
};

function ThreadMessage({
  msg, expanded, body, theme, onToggle, onReply, onDownloadAttachment,
}: {
  msg: ThreadItem;
  expanded: boolean;
  body: EmailBody | null | undefined;
  theme: Theme;
  onToggle: () => void;
  onReply?: () => void;
  onDownloadAttachment?: (attId: string, name: string, contentType: string) => Promise<void>;
}) {
  const [downloadingIds, setDownloadingIds] = useState<Set<string>>(new Set());
  const sender = parseSender(msg.from);
  const iframeSrcDoc = useMemo(
    () => body?.html ? buildThemedEmailDocument(body.html, theme) : "",
    [body?.html, theme],
  );
  const [iframeLoaded, setIframeLoaded] = useState(false);
  useLayoutEffect(() => {
    setIframeLoaded(false);
    const fallback = window.setTimeout(() => setIframeLoaded(true), 240);
    return () => window.clearTimeout(fallback);
  }, [iframeSrcDoc]);

  if (!expanded) {
    return (
      <div className="msg-collapsed" onClick={onToggle}>
        <Avatar from={msg.from} size={32} radius={8} />
        <div className="msg-collapsed-main">
          <div className="msg-collapsed-top">
            <span className="name">{sender.name}</span>
            <span className="subject">{msg.subject || "(no subject)"}</span>
          </div>
          <span className="snippet">{msg.snippet || "No preview available"}</span>
        </div>
        <span className="date tabular">{formatDate(msg.date)}</span>
        <Icon name="chevron-down" size={14} className="msg-collapsed-icon" />
      </div>
    );
  }

  return (
    <div className="msg-card">
      <div className="msg-card-header" onClick={onToggle}>
        <Avatar from={msg.from} size={40} radius={10} />
        <div className="msg-card-meta">
          <div className="top">
            <span className="name">{sender.name}</span>
            <span className="email">&lt;{sender.email}&gt;</span>
          </div>
          {msg.to && <div className="to">to {msg.to}</div>}
        </div>
        <div className="msg-card-date">
          <span className="when tabular">{formatFullDate(msg.date)}</span>
          <div className="msg-card-actions" onClick={e => e.stopPropagation()}>
            <button className="icon-btn" title="Reply" onClick={() => onReply?.()}><Icon name="reply" size={14} /></button>
            <button className="icon-btn" title="More"><Icon name="more-v" size={14} /></button>
          </div>
        </div>
      </div>

      {body === null ? (
        <div className="msg-card-body" style={{ display: "flex", alignItems: "center", gap: 10, color: "var(--text-3)" }}>
          <Spinner size={14} /> Loading message…
        </div>
      ) : body ? (
        <>
          {body.meeting && (
            <div className="meeting-card">
              <div className="meeting-card-icon">
                <Icon name="calendar" size={14} />
              </div>
              <div className="meeting-card-main">
                <div className="meeting-card-title">{body.meeting.subject || "Meeting"}</div>
                <div className="meeting-card-meta">
                  {body.meeting.start}
                  {body.meeting.location ? ` · ${body.meeting.location}` : ""}
                </div>
              </div>
              {(body.meeting.join_url || body.meeting.web_link) && (
                <button
                  className="btn primary"
                  onClick={() => openUrl(body.meeting?.join_url || body.meeting?.web_link || "").catch(() => {})}
                >
                  <Icon name="external-link" size={12} />
                  {body.meeting.join_url ? "Join" : "Open"}
                </button>
              )}
              {!body.meeting.join_url && !body.meeting.web_link && (
                <div className="meeting-card-status">No online link found</div>
              )}
            </div>
          )}

          {body.html ? (
            <div className="msg-card-body msg-card-body-iframe" data-loaded={iframeLoaded}>
              <iframe
                srcDoc={iframeSrcDoc}
                className="msg-iframe"
                style={{ width: "100%", border: "none", display: "block", background: "transparent", height: 120 }}
                sandbox="allow-same-origin allow-popups allow-popups-to-escape-sandbox"
                aria-label="Email body"
                onLoad={e => {
                  const f = e.currentTarget;
                  setupIframeLinks(f);
                  setupIframeWheelForwarding(f);
                  setupIframeImageContrast(f, theme);
                  setupIframeAutoHeight(f);
                  requestAnimationFrame(() => requestAnimationFrame(() => setIframeLoaded(true)));
                }}
              />
            </div>
          ) : (
            <div className="msg-card-body" style={{ whiteSpace: "pre-wrap", fontFamily: "var(--font-serif)", fontWeight: 400 }}>
              {body.plain || ""}
            </div>
          )}

          {body.attachments && body.attachments.length > 0 && (
            <div className="attachments">
              <div className="attachments-header">
                <Icon name="paperclip" size={11} />
                {body.attachments.length} attachment{body.attachments.length > 1 ? "s" : ""}
              </div>
              <div className="attachments-grid">
                {body.attachments.map(att => {
                  const dl = downloadingIds.has(att.id);
                  return (
                    <AttachmentChip
                      key={att.id}
                      att={att}
                      downloading={dl}
                      onClick={onDownloadAttachment ? async () => {
                        if (dl) return;
                        setDownloadingIds(prev => new Set(prev).add(att.id));
                        try { await onDownloadAttachment(att.id, att.name, att.content_type); }
                        finally { setDownloadingIds(prev => { const s = new Set(prev); s.delete(att.id); return s; }); }
                      } : undefined}
                    />
                  );
                })}
              </div>
            </div>
          )}
        </>
      ) : null}
    </div>
  );
}

// ────────────────────────────────────────────────────────────────────────────
// ReadingPane
// ────────────────────────────────────────────────────────────────────────────
export type ComposeInitial = { draftId?: string; to: string; cc?: string; subject: string; body: string; quote?: string; threadId?: string; replyToMessageId?: string };

function buildQuotedBody(msg: ThreadItem, body: EmailBody | null | undefined): string {
  let content = "";
  if (body?.plain) {
    const escaped = body.plain.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/\n/g, "<br>");
    content = `<div style="font-family:inherit;font-size:13px">${escaped}</div>`;
  } else if (body?.html) {
    const bodyMatch = body.html.match(/<body[^>]*>([\s\S]*?)<\/body>/i);
    content = bodyMatch ? bodyMatch[1] : body.html.replace(/<\/?(html|head|body)[^>]*>/gi, "");
  }
  return (
    `<br><br>` +
    `<div class="quote" style="border-left:2px solid #d4d4d8;padding-left:12px;color:#52525b;margin-top:8px">` +
    `<div style="margin-bottom:6px;font-size:12px;color:#71717a">` +
    `On ${formatDate(msg.date)}, <b>${msg.from}</b> wrote:</div>` +
    content +
    `</div>`
  );
}

export function ReadingPane({
  selected, onClose,
  thread, threadBodies, expandedThreadIds, onExpandThread,
  theme,
  isRead, onToggleRead,
  onReply, onReplyAll, onForward,
  onDownloadAttachment,
}: {
  selected: { id: string; subject: string; from: string; date: string } | null;
  onClose: () => void;
  thread?: ThreadItem[];
  threadBodies?: Record<string, EmailBody | null>;
  expandedThreadIds?: Set<string>;
  onExpandThread?: (id: string) => void;
  theme: Theme;
  isRead?: boolean;
  onToggleRead?: () => void;
  onReply?: (d: ComposeInitial) => void;
  onReplyAll?: (d: ComposeInitial) => void;
  onForward?: (d: ComposeInitial) => void;
  onDownloadAttachment?: (messageId: string, attId: string, name: string, contentType: string) => Promise<void>;
}) {
  const [showAllThread, setShowAllThread] = useState(false);
  const [threadPreviewExpandedIds, setThreadPreviewExpandedIds] = useState<Set<string>>(new Set());
  useEffect(() => {
    setShowAllThread(false);
    setThreadPreviewExpandedIds(new Set());
  }, [thread]);

  if (!selected) {
    return (
      <div className="reading-col">
        <div className="reading-empty">
          <div className="empty-illustration">
            <Icon name="mail" size={36} />
          </div>
          <div>
            <div className="empty-title">Nothing selected</div>
            <div className="empty-sub">
              Choose a message from the list, or press <span className="kbd">⌘ N</span> to compose a new one.
            </div>
          </div>
          <div className="empty-shortcuts">
            <div className="shortcut"><span className="kbd">J</span><span className="kbd">K</span><span>navigate</span></div>
            <div className="shortcut"><span className="kbd">↵</span><span>open</span></div>
            <div className="shortcut"><span className="kbd">R</span><span>reply</span></div>
            <div className="shortcut"><span className="kbd">E</span><span>archive</span></div>
          </div>
        </div>
      </div>
    );
  }

  const latestMsg = thread?.[0];
  const senderName = parseSender(latestMsg?.from ?? selected.from).name;
  const showReplyAll = (latestMsg?.to ?? "").split(",").map(s => s.trim()).filter(Boolean).length > 1;

  function doReply() {
    if (!latestMsg) return;
    const subject = selected!.subject.startsWith("Re:") ? selected!.subject : `Re: ${selected!.subject}`;
    const ccRecipients = ((latestMsg as any).cc ?? "").split(",").map((s:string) => s.trim()).filter(Boolean);
    onReply?.({
      to: parseSender(latestMsg.from).email,
      cc: ccRecipients.join(", "),
      subject, body: "",
      quote: buildQuotedBody(latestMsg, threadBodies?.[latestMsg.id]),
      threadId: (latestMsg as any).thread_id,
      replyToMessageId: latestMsg.id,
    });
  }

  function doReplyAll() {
    if (!latestMsg) return;
    const subject = selected!.subject.startsWith("Re:") ? selected!.subject : `Re: ${selected!.subject}`;
    const fromEmail = parseSender(latestMsg.from).email;
    const toRecipients = (latestMsg.to ?? "").split(",").map(s => s.trim()).filter(Boolean);
    const ccRecipients = ((latestMsg as any).cc ?? "").split(",").map((s:string) => s.trim()).filter(Boolean);
    
    const allTo = [fromEmail, ...toRecipients].filter((e, i, a) => a.indexOf(e) === i).join(", ");
    const allCc = ccRecipients.filter((e:string, i:number, a:string[]) => a.indexOf(e) === i).join(", ");
    
    onReplyAll?.({
      to: allTo,
      cc: allCc,
      subject, body: "",
      quote: buildQuotedBody(latestMsg, threadBodies?.[latestMsg.id]),
      threadId: (latestMsg as any).thread_id,
      replyToMessageId: latestMsg.id,
    });
  }

  function doForward() {
    if (!latestMsg) return;
    const subject = selected!.subject.startsWith("Fwd:") ? selected!.subject : `Fwd: ${selected!.subject}`;
    onForward?.({
      to: "", subject, body: "",
      quote: buildQuotedBody(latestMsg, threadBodies?.[latestMsg.id]),
    });
  }

  return (
    <div className="reading-col" style={{ position: "relative" }}>
      <div className="reading-toolbar">
        <div className="reading-toolbar-left">
          <button className="icon-btn" onClick={onClose} title="Back to inbox"><Icon name="chevron-left" size={16} /></button>
          <div className="tb-divider" />
          <button className="icon-btn" title="Archive"><Icon name="archive" size={15} /></button>
          <button className="icon-btn" title="Delete"><Icon name="trash" size={15} /></button>
          {onToggleRead !== undefined && (
            <button
              className="icon-btn"
              onClick={onToggleRead}
              title={isRead ? "Mark as unread" : "Mark as read"}
            >
              <Icon name={isRead ? "mail" : "mail-open"} size={15} />
            </button>
          )}
          <button className="icon-btn" title="Snooze"><Icon name="moon" size={15} /></button>
          <div className="tb-divider" />
          <button className="icon-btn" title="Label"><Icon name="filter" size={15} /></button>
        </div>
        <div className="reading-toolbar-right">
          <button className="icon-btn" title="Previous"><Icon name="chevron-up" size={15} /></button>
          <button className="icon-btn" title="Next"><Icon name="chevron-down" size={15} /></button>
          <div className="tb-divider" />
          <button className="icon-btn" title="More"><Icon name="more" size={15} /></button>
        </div>
      </div>

      <div className="reading-scroll scroll">
        <div className="reading-subject-block">
          <h2 className="reading-subject">{selected.subject || "(no subject)"}</h2>
          <div className="reading-meta-row">
            {thread && thread.length > 1 && (
              <button
                type="button"
                className="thread-pill"
                onClick={() => {
                  setShowAllThread(v => {
                    const next = !v;
                    if (next) setThreadPreviewExpandedIds(new Set());
                    return next;
                  });
                }}
                title={showAllThread ? "Collapse thread" : "Show full thread"}
              >
                <Icon name="mail" size={11} />
                {showAllThread ? `Showing ${thread.length} messages` : `${thread.length} messages in thread`}
              </button>
            )}
          </div>
        </div>

        <div className="thread">
          {thread && thread.length > 0 ? (() => {
            const latest = thread[0];
            const msgs = showAllThread ? thread : [latest];

            return msgs.map((msg, idx) => {
              const expanded = showAllThread
                ? threadPreviewExpandedIds.has(msg.id)
                : msg.id === latest.id || (expandedThreadIds?.has(msg.id) ?? false);
              return (
                <ThreadMessage
                  key={msg.id || idx}
                  msg={msg}
                  expanded={expanded}
                  body={expanded ? (threadBodies?.[msg.id] ?? null) : threadBodies?.[msg.id]}
                  theme={theme}
                  onToggle={() => {
                    if (showAllThread) {
                      setThreadPreviewExpandedIds(prev => {
                        const next = new Set(prev);
                        if (next.has(msg.id)) next.delete(msg.id); else next.add(msg.id);
                        return next;
                      });
                      if (threadBodies?.[msg.id] === undefined) onExpandThread?.(msg.id);
                    } else {
                      onExpandThread?.(msg.id);
                    }
                  }}
                  onReply={() => {
                    const replySubject = selected.subject.startsWith("Re:") ? selected.subject : `Re: ${selected.subject}`;
                    const ccRecipients = ((msg as any).cc ?? "").split(",").map((s:string) => s.trim()).filter(Boolean);
                    onReply?.({
                      to: parseSender(msg.from).email,
                      cc: ccRecipients.join(", "),
                      subject: replySubject,
                      body: "",
                      quote: buildQuotedBody(msg, threadBodies?.[msg.id]),
                      threadId: (msg as any).thread_id,
                      replyToMessageId: msg.id,
                    });
                  }}
                  onDownloadAttachment={onDownloadAttachment
                    ? (attId, name, ct) => onDownloadAttachment(msg.id, attId, name, ct)
                    : undefined}
                />
              );
            });
          })() : (
            <div style={{ padding: 40, display: "flex", alignItems: "center", gap: 10, color: "var(--text-3)" }}>
              <Spinner size={14} /> Loading thread…
            </div>
          )}
        </div>
      </div>

      <div className="reply-dock">
        <div className="reply-dock-inner">
          <div className="reply-dock-prompt" onClick={doReply}>
            Reply to {senderName}…
          </div>
          <div className="reply-dock-actions">
            <button className="btn ghost" onClick={doReply}><Icon name="reply" size={13} /> Reply</button>
            {showReplyAll && (
              <button className="btn ghost" onClick={doReplyAll}><Icon name="reply-all" size={13} /> Reply all</button>
            )}
            <button className="btn ghost" onClick={doForward}><Icon name="forward" size={13} /> Forward</button>
          </div>
        </div>
      </div>
    </div>
  );
}
