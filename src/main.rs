mod account_dialog;
mod app;
mod compose;
mod config;
mod engine;
mod msglist;
mod reader;
mod secret;
mod sidebar;
mod tray;
mod util;

use std::time::Duration;

/// `--probe <account-id>`: connect, list folders and the newest subjects in the inbox.
fn probe(id: &str) -> i32 {
    let accounts = match config::load() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let Some(acc) = accounts.into_iter().find(|a| a.id == id) else {
        eprintln!("no account with id '{id}' in {}", config::config_dir().join("accounts.toml").display());
        return 1;
    };
    let (h, rx) = engine::start();
    h.send(engine::Command::Connect(acc));
    let mut inbox = None;
    let mut rows = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while std::time::Instant::now() < deadline {
        let ev = smol::block_on(smol::future::or(async { rx.recv().await.ok() }, async {
            smol::Timer::after(Duration::from_millis(500)).await;
            None
        }));
        match ev {
            Some(engine::Event::Mailboxes { list, .. }) => {
                println!("{} folders:", list.len());
                for m in &list {
                    let parent = m.parent.and_then(|p| list.iter().find(|x| x.hash == p)).map(|x| x.path.as_str()).unwrap_or("-");
                    println!("  {:<14} {:?}\t{}\t(parent: {parent})", sidebar::display_name(m), m.usage, m.path);
                }
                inbox = list.iter().find(|m| m.usage == engine::Usage::Inbox).map(|m| m.hash);
                match inbox {
                    Some(mb) => h.send(engine::Command::Fetch { account: id.into(), mailbox: mb }),
                    None => return 0,
                }
            }
            Some(engine::Event::Envelopes { rows: r, done, .. }) => {
                rows.extend(r);
                if done {
                    rows.sort_by_key(|r| -r.date);
                    println!("inbox: {} messages, newest:", rows.len());
                    for r in rows.iter().take(10) {
                        println!("  {}  {:<24.24}  {}", util::short_date(r.date), r.from, r.subject);
                    }
                    return 0;
                }
            }
            Some(engine::Event::Error { text, .. }) => {
                eprintln!("error: {text}");
                return 1;
            }
            Some(engine::Event::Status(s)) => eprintln!("{s}"),
            _ => {}
        }
    }
    eprintln!("timed out{}", if inbox.is_some() { " while loading the inbox" } else { " while connecting" });
    1
}

fn main() -> gtk::glib::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--probe") {
        std::process::exit(probe(args.get(1).map(String::as_str).unwrap_or("")));
    }
    // Cairo (software) rendering: a mail window redraws little, and skipping the GPU driver
    // saves ~38 MB of RSS (measured: 83 MB vs 121 MB with "gl"). GSK_RENDERER=gl overrides it.
    if std::env::var_os("GSK_RENDERER").is_none() {
        // SAFETY: nothing else is running yet; this is the first statement of main.
        unsafe { std::env::set_var("GSK_RENDERER", "cairo") };
    }
    app::run()
}
