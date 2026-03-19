# Developer Setup Guide

## Gmail OAuth Credentials

MailFusion uses the `gws` CLI tool for all Gmail operations. You must supply your own
Google OAuth 2.0 **Desktop App** credentials before building or running the app.

### Steps

1. **Open Google Cloud Console**
   - Go to https://console.cloud.google.com/
   - Select or create a project (e.g. `mailfusion-dev`)

2. **Enable Gmail API**
   - Navigate to **APIs & Services → Library**
   - Search for **Gmail API** and click **Enable**

3. **Configure OAuth Consent Screen**
   - Go to **APIs & Services → OAuth consent screen**
   - Choose **External** (for personal use / testing)
   - Fill in App name (`MailFusion`), user support email, developer email
   - Add scopes: `https://mail.google.com/` (full Gmail access)
   - Add your Google account as a **Test user**
   - Save and continue

4. **Create OAuth 2.0 Credentials**
   - Go to **APIs & Services → Credentials**
   - Click **Create Credentials → OAuth client ID**
   - Application type: **Desktop app**
   - Name: `MailFusion Desktop`
   - Click **Create**

5. **Download `client_secret.json`**
   - After creating the credential, click the **Download JSON** button
   - The downloaded file will be named something like `client_secret_<id>.apps.googleusercontent.com.json`

6. **Place the file**
   - Rename / copy it to: `src-tauri/resources/client_secret.json`
   - The file must have this structure:
     ```json
     {
       "installed": {
         "client_id": "YOUR_CLIENT_ID.apps.googleusercontent.com",
         "client_secret": "YOUR_CLIENT_SECRET",
         "auth_uri": "https://accounts.google.com/o/oauth2/auth",
         "token_uri": "https://oauth2.googleapis.com/token",
         "redirect_uris": ["urn:ietf:wg:oauth:2.0:oob", "http://localhost"]
       }
     }
     ```

7. **Do NOT commit this file**
   - `src-tauri/resources/client_secret.json` is in `.gitignore`
   - Never push real credentials to source control

### After Setup

Run the app normally:
```
npm run tauri dev
```

The first time a user signs in with their Gmail address, the app will:
1. Silently install `@googleworkspace/cli` (gws) via npm if not present
2. Copy your `client_secret.json` to a per-user isolated config folder
3. Open the Google OAuth URL in the system browser
4. Complete authentication and load the inbox automatically

## Outlook / Microsoft Azure Credentials

Outlook uses the Microsoft Graph REST API. Credentials are loaded from a `.env` file
at build time (compile-time constants via `env!()`).

Create `src-tauri/.env`:
```
AZURE_CLIENT_ID=your_azure_app_client_id
AZURE_TENANT_ID=common
```

### Azure App Registration Steps

1. Go to https://portal.azure.com/ → **Azure Active Directory → App registrations**
2. Click **New registration**
   - Name: `MailFusion`
   - Supported account types: **Accounts in any organizational directory and personal Microsoft accounts**
   - Redirect URI: **Public client/native** → `http://localhost`
3. After registration, copy the **Application (client) ID** → use as `AZURE_CLIENT_ID`
4. Go to **API permissions → Add a permission → Microsoft Graph → Delegated**
   - Add: `Mail.Read`, `Mail.ReadWrite`, `Mail.Send`, `User.Read`
5. Click **Grant admin consent** (if you have permission) or test with a personal account
