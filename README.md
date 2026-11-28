<p align="center">
  <img src="branding/logo.svg" alt="Nezufumi logo: a hand-drawn mouse" width="320">
</p>

# Nezufumi

A light, fast desktop e-mail client for Linux with a late-90s "platinum" look.
- IMAP + SMTP: Gmail (app password), Yandex, Fastmail, iCloud, Proton Bridge or any IMAP server
- Read, write, reply, reply all, forward (with attachments), attach and save files
- Read/unread, star, delete to Trash, move between folders
- Instant filter in the list; Enter runs a full-text search on the server
- New mail through IMAP IDLE, desktop notification when the window is in the background
- Closing the window keeps Nezufumi in the system tray (unread count in the tooltip); Quit in
  the tray menu or Ctrl+Q closes it
- HTML mail is shown as text; remote images are never loaded (no tracking pixels)
- Passwords live only in the system keyring (Secret Service / KWallet), never in a file

Measured on the demo mailbox (release build): about 83 MB RSS, 20 MB of it the app's own
memory, and 0 % CPU when idle.

## Built with

- [melib](https://crates.io/crates/melib), the mail library of the [meli](https://meli-email.org)
  terminal client, for IMAP, SMTP and MIME. Nezufumi is a separate GTK front end on top of it,
  not a fork of meli.
- GTK4 through [gtk4-rs](https://gtk-rs.org), with its own CSS theme (no libadwaita).

## Build and install

Fedora packages: `gtk4-devel`, `openssl-devel`, `libsecret` (for `secret-tool`).

```sh
cargo build --release
tools/install-desktop.sh   # launcher + icon in ~/.local/share, no root needed
```

## Gmail

Turn on 2-Step Verification, create an app password (Google Account → Security →
2-Step Verification → App passwords), then add the account with the "Gmail" provider and that
password.

## Development

- `cargo test` runs the engine against a temporary Maildir (no network needed).
- `nezufumi --probe <account-id>` connects without the UI and prints the folders and the newest
  subjects. Account ids are in `~/.config/nezufumi/accounts.toml`.
- Test hooks: `NEZUFUMI_ACCOUNTS=<file>`, `NEZUFUMI_NON_UNIQUE=1`, `NEZUFUMI_SELECT_FIRST=1`,
  `NEZUFUMI_ACTION=reply|forward|add-account|window.close`, `NEZUFUMI_NO_TRAY=1`, `NEZUFUMI_SCREENSHOT=out.png@2`.

See [PLAN.md](PLAN.md) for the architecture and the next phases.

## Icon

The hand-drawn mouse in [branding/logo.svg](branding/logo.svg); `tools/export-icons.sh` renders all
icon sizes from it.

## License

GPL-3.0-or-later (melib is GPL-3.0).
