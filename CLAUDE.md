# Nezufumi

Full plan and technology choices: @PLAN.md

## Language

- **Everything in this repository is English**: code, identifiers, comments, UI strings, docs, commit messages.
- Chat with the user in Turkish (conversation only, never committed).

## Rules

- Rust + GTK4 (`gtk4-rs`) + our own retro CSS theme (**no** libadwaita), the same look as Nezuyomi (`~/Projeler/manga-okuyucu`).
- Mail engine is `melib`; do not reimplement IMAP/SMTP/MIME.
- Never touch the network or disk, or parse MIME, on the GTK main thread: send a `Command` to the engine thread.
- Passwords live only in the Secret Service via `secret-tool`; never in config files, logs, command lines or the repository.
- No web engine; HTML mail is converted to text. Remote images are never loaded.
- Never ask for or store the user's sudo password; when root is needed, tell the user the command to run themselves.
