// TitleBar, LeftRail, SettingsPanel — chrome around the mail tabs

import { useEffect, useRef, useState } from "react";
import { Icon, Avatar, getAvatarColor, getInitials, type Theme } from "./ui";

// ────────────────────────────────────────────────────────────────────────────
// TitleBar — sits at the top, contains app mark, provider tabs, global
// search, theme toggle, and settings button.
// ────────────────────────────────────────────────────────────────────────────
export function TitleBar({
  activeProvider, onSwitchProvider,
  theme, setTheme,
  onOpenSettings, onCompose,
  globalSearch, setGlobalSearch,
}: {
  activeProvider: "gmail" | "outlook";
  onSwitchProvider: (p: "gmail" | "outlook") => void;
  theme: Theme;
  setTheme: (t: Theme) => void;
  onOpenSettings: () => void;
  onCompose: () => void;
  globalSearch: string;
  setGlobalSearch: (s: string) => void;
}) {
  const [searchFocused, setSearchFocused] = useState(false);

  return (
    <div className="titlebar">
      <div className="titlebar-app draggable">
        <div className="app-mark">M</div>
        MailFusion
      </div>

      <div className="titlebar-tabs">
        <button
          className="titlebar-tab"
          data-active={activeProvider === "gmail"}
          onClick={() => onSwitchProvider("gmail")}
        >
          <span className="provider-dot gmail" />
          Gmail
        </button>
        <button
          className="titlebar-tab"
          data-active={activeProvider === "outlook"}
          onClick={() => onSwitchProvider("outlook")}
        >
          <span className="provider-dot outlook" />
          Outlook
        </button>
      </div>

      <div className={`titlebar-search ${searchFocused ? "focused" : ""}`}>
        <Icon name="search" size={13} />
        <input
          placeholder="Search across all accounts…"
          value={globalSearch}
          onChange={e => setGlobalSearch(e.target.value)}
          onFocus={() => setSearchFocused(true)}
          onBlur={() => setSearchFocused(false)}
        />
        {!globalSearch && !searchFocused && <span className="kbd">⌘K</span>}
      </div>

      <div className="titlebar-right">
        <button className="icon-btn" title="New message (⌘N)" onClick={onCompose}><Icon name="edit" size={14} /></button>
        <button
          className="icon-btn"
          title={theme === "dark" ? "Switch to light mode" : "Switch to dark mode"}
          onClick={() => setTheme(theme === "dark" ? "light" : "dark")}
        >
          <Icon name={theme === "dark" ? "sun" : "moon"} size={14} />
        </button>
        <button className="icon-btn" title="Settings" onClick={onOpenSettings}><Icon name="settings" size={14} /></button>
      </div>
    </div>
  );
}

// ────────────────────────────────────────────────────────────────────────────
// LeftRail — folders, account stack, add-account button
// ────────────────────────────────────────────────────────────────────────────
export type RailFolder = {
  id: string;
  name: string;
  icon: "inbox" | "send" | "drafts" | "star" | "sparkles" | "receipt" | "message-circle";
  unread?: number;
};

export function LeftRail({
  folders, currentFolderId, onFolderChange,
  accounts, currentAccount, onSwitchAccount, onAddAccount,
  provider,
}: {
  folders: RailFolder[];
  currentFolderId: string;
  onFolderChange: (id: string) => void;
  accounts: string[];
  currentAccount: string | null;
  onSwitchAccount: (email: string) => void;
  onAddAccount: () => void;
  provider: "gmail" | "outlook";
}) {
  const [accountMenuOpen, setAccountMenuOpen] = useState(false);
  const accountMenuRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    function closeOnOutsideClick(event: MouseEvent) {
      if (accountMenuRef.current && !accountMenuRef.current.contains(event.target as Node)) setAccountMenuOpen(false);
    }
    document.addEventListener("mousedown", closeOnOutsideClick);
    return () => document.removeEventListener("mousedown", closeOnOutsideClick);
  }, []);

  return (
    <div className="rail">
      <div className="rail-app-mark">M</div>

      <div className="rail-section">
        {folders.map(f => (
          <button
            key={f.id}
            className="rail-item"
            data-active={f.id === currentFolderId}
            data-tip={f.name}
            onClick={() => onFolderChange(f.id)}
          >
            <Icon name={f.icon} size={18} />
            {f.unread && f.unread > 0 ? (
              <span className="rail-badge dot" />
            ) : null}
          </button>
        ))}
      </div>

      <div className="rail-divider" />

      <div className="rail-section">
        {accounts.map(acc => (
          <button
            key={acc}
            className="rail-account"
            data-active={acc === currentAccount}
            onClick={() => onSwitchAccount(acc)}
            title={acc}
            style={{ background: getAvatarColor(acc) }}
          >
            {getInitials(acc)}
            <div className={`provider-badge ${provider}`}>
              <Icon name={provider === "gmail" ? "logo-gmail" : "logo-outlook"} size={8} />
            </div>
          </button>
        ))}
        <div className="rail-account-menu-wrap" ref={accountMenuRef}>
          <button
            className="rail-item"
            data-tip="Accounts"
            data-active={accountMenuOpen}
            onClick={() => setAccountMenuOpen(v => !v)}
            aria-haspopup="menu"
            aria-expanded={accountMenuOpen}
          >
            <Icon name="plus" size={16} />
          </button>
          {accountMenuOpen && (
            <div className="rail-account-menu" role="menu">
              <div className="rail-account-menu-title">{provider === "gmail" ? "Gmail accounts" : "Outlook accounts"}</div>
              {accounts.length === 0 ? (
                <div className="rail-account-menu-empty">No accounts connected</div>
              ) : (
                accounts.map(acc => (
                  <button
                    key={acc}
                    className="rail-account-menu-row"
                    data-active={acc === currentAccount}
                    onClick={() => { onSwitchAccount(acc); setAccountMenuOpen(false); }}
                    title={acc}
                  >
                    <Avatar from={acc} size={24} radius={6} />
                    <span>{acc}</span>
                    {acc === currentAccount && <Icon name="check" size={12} />}
                  </button>
                ))
              )}
              <button
                className="rail-account-menu-add"
                onClick={() => { onAddAccount(); setAccountMenuOpen(false); }}
              >
                <Icon name="plus" size={12} />
                Add {provider === "gmail" ? "Gmail" : "Outlook"} account
              </button>
            </div>
          )}
        </div>
      </div>

      <div className="rail-spacer" />

      <div className="rail-section">
        <button className="rail-item" data-tip="Keyboard shortcuts">
          <Icon name="command" size={17} />
        </button>
      </div>
    </div>
  );
}

// ────────────────────────────────────────────────────────────────────────────
// SettingsPanel — right-side drawer, persists prefs to localStorage via App
// ────────────────────────────────────────────────────────────────────────────
export function SettingsPanel({
  open, onClose,
  theme, setTheme,
  density, setDensity,
  notifs, setNotifs,
  threadByDefault, setThreadByDefault,
  accounts, onSignOut, onAddAccount,
  provider,
}: {
  open: boolean;
  onClose: () => void;
  theme: Theme;
  setTheme: (t: Theme) => void;
  density: "comfortable" | "compact";
  setDensity: (d: "comfortable" | "compact") => void;
  notifs: boolean;
  setNotifs: (b: boolean) => void;
  threadByDefault: boolean;
  setThreadByDefault: (b: boolean) => void;
  accounts: string[];
  onSignOut: (email: string) => void;
  onAddAccount: () => void;
  provider: "gmail" | "outlook";
}) {
  return (
    <>
      {open && <div className="dialog-overlay" style={{ background: "rgba(0,0,0,0.15)" }} onClick={onClose} />}
      <div className="panel" data-open={open}>
        <div className="panel-header">
          <h3>Settings</h3>
          <button className="icon-btn" onClick={onClose} aria-label="Close"><Icon name="close" size={14} /></button>
        </div>

        <div className="panel-body scroll">
          {/* Appearance */}
          <div className="panel-section">
            <div className="panel-section-title">Appearance</div>

            <div className="panel-row" style={{ flexDirection: "column", alignItems: "stretch", gap: 10, borderBottom: "none", paddingBottom: 8 }}>
              <div style={{ display: "flex", justifyContent: "space-between" }}>
                <div>
                  <div className="label">Theme</div>
                  <div className="sub">Light, dark, or follow system</div>
                </div>
              </div>
              <div className="theme-picker">
                <div className="theme-option" data-active={theme === "light"} onClick={() => setTheme("light")}>
                  <div className="theme-swatch">
                    <div className="half" style={{ background: "#ede7dc" }} />
                    <div className="half" style={{ background: "#f4efe6" }} />
                  </div>
                  Light
                </div>
                <div className="theme-option" data-active={theme === "dark"} onClick={() => setTheme("dark")}>
                  <div className="theme-swatch">
                    <div className="half" style={{ background: "#17191d" }} />
                    <div className="half" style={{ background: "#282c33" }} />
                  </div>
                  Dark
                </div>
                <div className="theme-option" onClick={() => {
                  const sys = window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
                  setTheme(sys);
                }}>
                  <div className="theme-swatch">
                    <div className="half" style={{ background: "#ede7dc" }} />
                    <div className="half" style={{ background: "#282c33" }} />
                  </div>
                  System
                </div>
              </div>
            </div>

            <div className="panel-row">
              <div>
                <div className="label">Density</div>
                <div className="sub">Compact rows fit more messages on screen</div>
              </div>
              <div style={{ display: "flex", gap: 4, background: "var(--surface-3)", padding: 3, borderRadius: 7 }}>
                {(["comfortable", "compact"] as const).map(d => (
                  <button
                    key={d}
                    onClick={() => setDensity(d)}
                    style={{
                      padding: "3px 10px", borderRadius: 5, fontSize: 11, fontWeight: 500,
                      background: density === d ? "var(--surface)" : "transparent",
                      color: density === d ? "var(--text)" : "var(--text-3)",
                      boxShadow: density === d ? "var(--shadow-sm)" : "none",
                    }}
                  >
                    {d[0].toUpperCase() + d.slice(1)}
                  </button>
                ))}
              </div>
            </div>

            <div className="panel-row">
              <div>
                <div className="label">Group by conversation</div>
                <div className="sub">Show replies as a single thread</div>
              </div>
              <div className="toggle" data-on={threadByDefault} onClick={() => setThreadByDefault(!threadByDefault)} />
            </div>
          </div>

          <div className="panel-section">
            <div className="panel-section-title">Notifications</div>
            <div className="panel-row">
              <div>
                <div className="label">Desktop notifications</div>
                <div className="sub">Show a banner when new mail arrives</div>
              </div>
              <div className="toggle" data-on={notifs} onClick={() => setNotifs(!notifs)} />
            </div>
          </div>

          <div className="panel-section">
            <div className="panel-section-title">Accounts ({provider})</div>
            {accounts.length === 0 && (
              <div style={{ fontSize: 11.5, color: "var(--text-3)", padding: "4px 0 10px" }}>
                No {provider} accounts connected yet.
              </div>
            )}
            {accounts.map(acc => (
              <div key={acc} className="panel-row">
                <div style={{ display: "flex", gap: 10, alignItems: "center" }}>
                  <Avatar from={acc} size={28} radius={7} />
                  <div>
                    <div className="label">{acc}</div>
                    <div className="sub">{provider === "gmail" ? "Gmail" : "Outlook / Exchange"}</div>
                  </div>
                </div>
                <button className="btn ghost" style={{ height: 24, fontSize: 11 }} onClick={() => onSignOut(acc)}>
                  Sign out
                </button>
              </div>
            ))}
            <button className="btn" style={{ marginTop: 10 }} onClick={onAddAccount}>
              <Icon name="plus" size={12} /> Add account
            </button>
          </div>

          <div className="panel-section">
            <div className="panel-section-title">Keyboard shortcuts</div>
            {[
              ["Compose new", "⌘ N"],
              ["Search", "⌘ K"],
              ["Reply", "R"],
              ["Reply all", "Shift R"],
              ["Forward", "F"],
              ["Archive", "E"],
              ["Mark read / unread", "Shift U"],
              ["Next / previous", "J / K"],
              ["Toggle theme", "⌘ ⇧ L"],
              ["Close / back", "Esc"],
            ].map(([k, v]) => (
              <div key={k} className="panel-row">
                <div className="label">{k}</div>
                <span className="kbd">{v}</span>
              </div>
            ))}
          </div>

          <div className="panel-section">
            <div className="panel-section-title">About</div>
            <div style={{ fontSize: 11.5, color: "var(--text-3)", lineHeight: 1.6 }}>
              MailFusion · Tauri 2 + React 19<br />
              Unified Gmail and Outlook for the desktop.
            </div>
          </div>
        </div>
      </div>
    </>
  );
}
