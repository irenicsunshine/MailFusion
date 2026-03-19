# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project Overview

**MailFusion** - A unified Gmail and Outlook desktop email client built with Tauri 2, React 19, and TypeScript.

## Commands

```bash
# Development
npm run dev          # Start Vite dev server (port 1420)
npm run tauri dev    # Start full Tauri app (frontend + Rust backend)

# Build
npm run build        # TypeScript compile + Vite build
npm run tauri build  # Full desktop app build

# Preview
npm run preview      # Preview production frontend build
```

There are no test commands configured. TypeScript strict mode is enabled — run `npx tsc --noEmit` to type-check.

## Architecture

### Tech Stack
- **Frontend:** React 19 + TypeScript + Vite (port 1420)
- **Backend:** Rust (Tauri 2)
- **State:** Zustand (account list + current account)
- **Email providers:** Gmail via `gws` CLI, Outlook via Microsoft Graph REST API

### Gmail Integration: gws CLI (not Google API directly)
Gmail auth and email operations go through the **Google Workspace CLI (`gws`)**, not direct API calls. The CLI binary is bundled per platform (`GWS_BIN` constant in `lib.rs`). The `authenticate()` command runs a 10-step flow that:
1. Sets up per-user config at `~/.config/mailfusion/users/{email_sanitized}/gws_config/`
2. Launches `gws auth login` with `BROWSER=echo` to capture the OAuth URL
3. Opens the URL in the system browser and waits for the auth callback

### Outlook Integration: Microsoft Graph REST API
Outlook uses direct HTTPS calls to `https://graph.microsoft.com/v1.0/`. Credentials (`AZURE_TENANT_ID`, `AZURE_CLIENT_ID`, `AZURE_CLIENT_SECRET`) are injected at compile time from `.env` via `build.rs`.

### Filesystem Layout
```
~/.config/mailfusion/
├── accounts.json                     # Saved account list
└── users/
    └── {email_sanitized}/
        ├── session.json              # Saved session for auto-login
        └── gws_config/
            ├── client_secret.json    # Bundled Google OAuth credentials
            ├── config.yaml
            └── credentials/
```

### Credentials & Secrets
- **Google:** `client_secret.json` is bundled in the Tauri app resources (listed in `tauri.conf.json` resources). Copied per-user during auth setup.
- **Azure:** `AZURE_TENANT_ID`, `AZURE_CLIENT_ID`, `AZURE_CLIENT_SECRET` from `.env` → compile-time constants in Rust.
- **CI/CD:** GitHub Actions passes all secrets as env vars during the release build (triggered by `v*` tags).

### Rust Backend (`src-tauri/lib.rs`)
All Tauri commands are in `lib.rs`. Key structures:
- `AppState` — shared state with current account, Gmail credentials, reqwest HTTP client
- Commands are split: Gmail commands (gws CLI subprocess calls) and Outlook commands (reqwest HTTP calls)
- Concurrent email fetching uses `tokio::join` and batched futures (10 at a time)

### Frontend (`src/`)
- `App.tsx` — monolithic main component (~1000 lines); contains `GmailTab`, `OutlookTab`, `ReadingPane`, and root `App`
- `ComposeModal.tsx` — rich text compose UI using `contentEditable` with `document.execCommand`
- `store.ts` — Zustand store for account management
- `types.ts` — shared TypeScript interfaces mirroring Rust structs

## Key Patterns

- **Tauri commands** are invoked with `invoke('command_name', { arg })` from the frontend
- **Auth state updates** flow from Rust to frontend via `emit('auth-status-update', ...)` Tauri events
- **HTML emails** are rendered in sandboxed `<iframe>` elements (no scripts, same-origin isolation)
- **Email IDs** differ between providers: Gmail uses Gmail message IDs, Outlook uses Graph API UUIDs
- **`DEFAULT_MAILBOX`** constant (`agentzeusacs@ie.gt.com`) is the hardcoded Outlook mailbox used for all Outlook operations
