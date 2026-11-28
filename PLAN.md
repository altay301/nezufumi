# Nezufumi — Plan

A light, fast desktop e-mail client in the same retro "platinum" style as Nezuyomi.
"Nezu" (mouse) + "fumi" (letter). The mail engine is **melib**, the library behind the
`meli` terminal client; Nezufumi is a GTK4 front end on top of it.

## Goals

- **Low RAM and CPU:** target < 80 MB RSS with two accounts and a 10 000-message inbox,
  ~0 % CPU when idle (IMAP IDLE, no polling timers in the UI).
- **Never block the UI:** network, disk and MIME parsing run on the engine thread; the GTK main
  thread only builds widgets from finished data.
- **Full mail client:** reading, writing, sending, attachments, folders, search, new-mail notices.
- Same machine and input as Nezuyomi (ThinkPad X1 Yoga, touch + pen, Fedora KDE Wayland):
  touch targets ≥ 44 px.

## Technology

| Part | Choice | Why |
|---|---|---|
| UI | GTK4 (`gtk4-rs`), own CSS, no libadwaita | same as Nezuyomi; light |
| Mail engine | `melib` 0.9 (features: `imap`, `smtp`, `maildir`, `tls`) | mature IMAP/SMTP/MIME in Rust, async, runtime-agnostic |
| Async runtime | `smol` on one engine thread | melib already depends on it |
| UI ↔ engine | `async-channel` (commands in, events out) | no locks shared with the UI |
| Passwords | Secret Service (KWallet) through `secret-tool` | never in a file of ours; melib reads them via `server_password = { command = … }` |
| Config | `~/.config/nezufumi/accounts.toml` | plain TOML, no secrets |
| HTML mail | `html2text` → plain text | no web engine in the process: the biggest RAM saving over Thunderbird |

## Architecture

```
GTK main thread                         engine thread (smol)
───────────────                         ────────────────────
Window ── Command ──(async-channel)──▶  Engine
  ▲                                       ├─ Account "work"  → melib IMAP backend + SMTP
  └──── Event ◀──(async-channel)───────   └─ Account "gmail" → melib IMAP backend + SMTP
```

- `Command`: `Mailboxes`, `Fetch(mailbox)`, `Open(envelope)`, `SetFlags`, `Move`, `Delete`,
  `Search`, `Send(draft)`, `SaveAttachment`.
- `Event`: `Mailboxes`, `Envelopes` (batches, so the list fills progressively), `Message`
  (parsed text + attachment list), `Changed` (from IMAP IDLE), `Sent`, `Error`, `Status`.
- The UI holds only lightweight rows (hash, from, subject, date, flags) in a `gio::ListStore`;
  `GtkListView` recycles row widgets, so a 50 000-message folder costs the same as 50.
- Message bodies are fetched on demand and not kept after the reader moves on.

## Visual style

Same palette and widgets as Nezuyomi (`#DDDDDD` grey, white/grey bevels, `#CCCCFF` hover,
`#6666CC` selection, pinstriped title bars). No shadows, blur or animation.

```
┌ toolbar: [New] [Reply] [Reply all] [Forward] [Delete] [Mark] [Star] [search……] ┐
├──────────────┬───────────────────────────────┬──────────────────────────────────┤
│ Accounts     │ ★ ● From         Subject  Date │ Subject (bold)                   │
│  ▸ Gmail     │   ● Ali          Re: …   12:04 │ From / To / Date                 │
│    Inbox (3) │     Maria        Invoice Yest │ ─────────────────────────────── │
│    Sent      │                                │ body text (selectable)           │
│    Trash     │                                │ [📎 report.pdf  Save]            │
├──────────────┴───────────────────────────────┴──────────────────────────────────┤
│ status bar: "Gmail · Inbox · 1 204 messages, 3 unread"                          │
└─────────────────────────────────────────────────────────────────────────────────┘
```

Compose opens in its own retro window (To, Cc, Bcc, Subject, body, attachments, Send).

## Accounts

- **Gmail:** IMAP `imap.gmail.com:993` (TLS), SMTP `smtp.gmail.com:587` (STARTTLS), login with an
  **app password** (Google account → Security → 2-Step Verification → App passwords).
  OAuth2 is a later phase.
- **Other IMAP:** host/port/security entered by hand; common presets (Yandex, Outlook-via-IMAP
  where allowed, Fastmail, iCloud, Proton Bridge on localhost).
- Account dialog tests the connection before saving.

## Phases

1. **Core (MVP):** account dialog (Gmail + generic IMAP), folder tree with unread counts,
   message list, reader (plain text, HTML converted to text), read/unread, star, delete
   (to Trash), move, compose/reply/reply-all/forward, send via SMTP (copy saved to Sent),
   attachments (save and attach), new mail via IMAP IDLE, quick filter + server search.
2. **Comfort:** offline header cache (melib `sqlite3` feature), threaded view, desktop
   notifications, address autocomplete from seen senders, signatures, several identities,
   keyboard shortcuts, drafts folder.
3. **Extras:** OAuth2 for Gmail/Outlook, PGP (needs `gpgme-devel`: one `sudo dnf install`),
   optional "show HTML" in a separate light viewer, filters/rules.

## System tray

- `ksni` (StatusNotifierItem over D-Bus, `async-io` backend, no tokio), shown by Plasma.
- The close button hides the window; the app keeps running for new-mail notifications.
  Tray: click opens the window (with the XDG activation token so Wayland gives it focus);
  menu Open / New message / Check for new mail / Quit; tooltip shows the unread count of the
  inboxes and the status is NeedsAttention while there is unread mail. Ctrl+Q quits.
- Without a tray host the close button quits as before. Measured: 78 MB RSS while hidden.

## Performance rules

- Nothing on the main thread may touch the network, disk or parse MIME.
- No polling in the UI; the engine wakes on IMAP IDLE or a user action.
- Lists are `GtkListView` (virtualized), never a `GtkBox` of rows.
- No web engine. Images in mail are not loaded (also a privacy win: no tracking pixels).
- Release profile: `opt-level = 3`, thin LTO, `panic = "abort"`.
- Renderer: `GSK_RENDERER=cairo` by default (unlike Nezuyomi). Measured with the demo Maildir:
  cairo 83 MB RSS / 20 MB anonymous, gl 121 MB / 33 MB; idle CPU 0 ticks in 5 s for both.

## Testing

- Maildir caveat: melib derives a Maildir message's hash from its file name, and a flag change
  renames the file, so the hash changes (IMAP hashes are stable UIDs). Maildir accounts are
  for tests and simple local mail only.
- Engine tests run against a temporary **Maildir** (melib's `maildir` backend, same API as IMAP),
  so they need no network or account.
- `--probe <account>` CLI: connects, lists folders and the newest 10 subjects, for checking a
  real account without the UI.
