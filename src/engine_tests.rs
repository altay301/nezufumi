//! Engine tests on a temporary Maildir: same melib API as IMAP, no network needed.

use std::path::Path;
use std::time::{Duration, Instant};

use super::*;
use crate::config::{Account, Kind};

fn write_msg(dir: &Path, name: &str, from: &str, subject: &str, body: &str, flags: &str) {
    let text = format!(
        "From: {from}\r\nTo: Me <me@example.com>\r\nCc: Other <other@example.com>\r\nSubject: {subject}\r\nDate: Thu, 26 Nov 2026 10:00:00 +0300\r\nMessage-ID: <{name}@example.com>\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n"
    );
    std::fs::write(dir.join("cur").join(format!("{name}:2,{flags}")), text).unwrap();
}

fn maildir(root: &Path) {
    for sub in ["", "Sent", "Trash"] {
        for d in ["cur", "new", "tmp"] {
            std::fs::create_dir_all(root.join(sub).join(d)).unwrap();
        }
    }
    write_msg(root, "one", "Ali <ali@example.com>", "Hello", "First line\nSecond line", "S");
    write_msg(root, "two", "Fatma <fatma@example.com>", "Invoice", "Please pay.", "");
    std::fs::write(
        root.join("cur/three:2,S"),
        "From: news@example.com\r\nTo: me@example.com\r\nSubject: Newsletter\r\nDate: Wed, 25 Nov 2026 09:00:00 +0000\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<html><body><h1>Big news</h1><p>Read <b>this</b>.</p></body></html>\r\n",
    )
    .unwrap();
}

struct Rig {
    h: Handle,
    rx: async_channel::Receiver<Event>,
}

impl Rig {
    fn wait<T>(&self, what: &str, mut f: impl FnMut(Event) -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            match smol::block_on(smol::future::or(async { self.rx.recv().await.ok() }, async {
                smol::Timer::after(Duration::from_millis(200)).await;
                None
            })) {
                Some(Event::Error { text, .. }) => panic!("engine error while waiting for {what}: {text}"),
                Some(ev) => {
                    if let Some(v) = f(ev) {
                        return v;
                    }
                }
                None => {}
            }
        }
        panic!("timed out waiting for {what}");
    }
}

fn start_rig(root: &Path) -> (Rig, Vec<MailboxInfo>) {
    let (h, rx) = start();
    let acc = Account {
        id: "local".into(),
        name: "Local".into(),
        kind: Kind::Maildir,
        email: "me@example.com".into(),
        display_name: "Me".into(),
        maildir_path: root.display().to_string(),
        ..Default::default()
    };
    h.send(Command::Connect(acc));
    let rig = Rig { h, rx };
    let list = rig.wait("mailboxes", |ev| match ev {
        Event::Mailboxes { list, .. } => Some(list),
        _ => None,
    });
    (rig, list)
}

fn fetch_all(rig: &Rig, mailbox: MailboxHash) -> Vec<Row> {
    rig.h.send(Command::Fetch { account: "local".into(), mailbox });
    let mut rows = Vec::new();
    rig.wait("envelopes", |ev| match ev {
        Event::Envelopes { rows: r, done, .. } => {
            rows.extend(r);
            done.then_some(())
        }
        _ => None,
    });
    rows
}

#[test]
fn reads_lists_flags_and_trashes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("Mail");
    maildir(&root);
    let (rig, list) = start_rig(&root);
    let inbox = list.iter().find(|m| m.usage == Usage::Inbox).expect("inbox detected");
    assert!(list.iter().any(|m| m.usage == Usage::Trash), "trash detected: {list:?}");
    assert!(list.iter().any(|m| m.usage == Usage::Sent));

    let rows = fetch_all(&rig, inbox.hash);
    assert_eq!(rows.len(), 3);
    let invoice = rows.iter().find(|r| r.subject == "Invoice").unwrap();
    assert!(!invoice.seen);
    assert_eq!(invoice.from, "Fatma");

    // Plain text body.
    let hello = rows.iter().find(|r| r.subject == "Hello").unwrap().hash;
    rig.h.send(Command::Open { account: "local".into(), hash: hello });
    let view = rig.wait("message", |ev| match ev {
        Event::Message { view, .. } => Some(view),
        _ => None,
    });
    assert!(view.body.contains("Second line"), "{:?}", view.body);
    assert!(!view.was_html);

    // HTML-only mail becomes text.
    let news = rows.iter().find(|r| r.subject == "Newsletter").unwrap().hash;
    rig.h.send(Command::Open { account: "local".into(), hash: news });
    let view = rig.wait("html message", |ev| match ev {
        Event::Message { view, .. } => Some(view),
        _ => None,
    });
    assert!(view.was_html);
    assert!(view.body.contains("Big news") && view.body.contains("this") && !view.body.contains("<b>"), "{:?}", view.body);

    // Reply-all template: quoted body, no copy to ourselves, Re: subject.
    rig.h.send(Command::Open { account: "local".into(), hash: hello });
    rig.wait("reopen", |ev| matches!(ev, Event::Message { .. }).then_some(()));
    rig.h.send(Command::Template { account: "local".into(), hash: hello, mode: ReplyMode::ReplyAll });
    let c = rig.wait("template", |ev| match ev {
        Event::Template { compose, .. } => Some(compose),
        _ => None,
    });
    assert!(c.subject.starts_with("Re:"), "{}", c.subject);
    assert!(c.to.contains("ali@example.com"), "to={}", c.to);
    assert!(!c.to.contains("me@example.com") && !c.cc.contains("me@example.com"), "to={} cc={}", c.to, c.cc);
    assert!(c.body.contains("> First line"));
    assert!(c.in_reply_to.contains("one@example.com"), "in_reply_to={:?} refs={:?}", c.in_reply_to, c.references);

    // Mark read.
    rig.h.send(Command::SetFlags { account: "local".into(), mailbox: inbox.hash, hashes: vec![invoice.hash], flag: Flag::SEEN, value: true });
    let row = rig.wait("flag update", |ev| match ev {
        Event::Changed { change: Change::Updated(r), .. } => Some(r),
        _ => None,
    });
    assert!(row.seen);

    // Delete = move to Trash. (Not the message whose flags just changed: in a Maildir that
    // renames the file and so changes its hash; IMAP hashes are stable UIDs.)
    rig.h.send(Command::Delete { account: "local".into(), mailbox: inbox.hash, hashes: vec![hello] });
    rig.wait("removed", |ev| matches!(ev, Event::Changed { change: Change::Removed(_), .. }).then_some(()));
    rig.wait("moved", |ev| matches!(ev, Event::Status(ref s) if s == "Moved to Trash").then_some(()));
    let trash = list.iter().find(|m| m.usage == Usage::Trash).unwrap();
    let trashed = fetch_all(&rig, trash.hash);
    assert_eq!(trashed.len(), 1);
    assert_eq!(trashed[0].subject, "Hello");
    assert_eq!(fetch_all(&rig, inbox.hash).len(), 2);
}

#[test]
fn builds_message_with_hidden_bcc_and_attachment() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("report.txt");
    std::fs::write(&file, "numbers").unwrap();
    let acc = Account { email: "me@example.com".into(), display_name: "Me Myself".into(), signature: "Me".into(), ..Default::default() };
    let c = Compose {
        to: "Ali <ali@example.com>".into(),
        bcc: "secret@example.com".into(),
        subject: "February report".into(),
        body: "Hello, see the attachment.".into(),
        files: vec![file],
        ..Default::default()
    };
    let (text, rcpt) = build_message(&acc, &c, None).unwrap();
    let head = text.split("\r\n\r\n").next().unwrap();
    assert!(!head.to_ascii_lowercase().contains("bcc"), "Bcc leaked into headers:\n{head}");
    assert!(!head.contains("\r\nCc:"), "empty Cc header:\n{head}");
    assert!(head.contains("From: Me Myself <me@example.com>"));
    let emails: Vec<String> = rcpt.iter().map(|a| a.get_email().to_string()).collect();
    assert_eq!(emails, ["ali@example.com", "secret@example.com"]);
    assert!(text.contains("report.txt"));
    // The finished text parses back with subject, body and signature intact.
    let env = Envelope::from_bytes(text.as_bytes(), None).unwrap();
    assert_eq!(env.subject(), "February report");
    let body = env.body_bytes(text.as_bytes());
    let plain = body.text(Text::Plain);
    assert!(plain.contains("Hello, see the attachment.") && (plain.contains("-- \nMe") || plain.contains("-- \r\nMe")), "{plain:?}");
    assert_eq!(body.attachments().iter().filter(|a| a.filename().is_some()).count(), 1);
}

#[test]
fn rejects_missing_recipients() {
    let acc = Account { email: "me@example.com".into(), ..Default::default() };
    assert!(build_message(&acc, &Compose::default(), None).is_err());
}


#[test]
fn non_ascii_headers_are_encoded_whole_words() {
    let acc = Account { email: "me@example.com".into(), display_name: "Zoë Åberg".into(), ..Default::default() };
    let subject = "Café meeting: naïve résumé and a very long subject line that needs several encoded words ✓";
    let c = Compose {
        to: "José Navarro <jose@example.com>, \"Doe, Jane\" <jane@example.com>".into(),
        subject: subject.into(),
        body: "Crème brûlée".into(),
        ..Default::default()
    };
    let (text, _) = build_message(&acc, &c, None).unwrap();
    let head = text.split("\r\n\r\n").next().unwrap();
    assert!(head.is_ascii(), "headers must be ASCII:\n{head}");
    // No encoded word glued to the middle of a word.
    assert!(!head.contains("é=?") && !head.lines().any(|l| l.contains("=?") && l.split_whitespace().any(|w| w.contains("=?") && !w.starts_with("=?"))), "{head}");
    for line in head.lines() {
        assert!(line.len() <= 998, "line too long: {line}");
    }
    let env = Envelope::from_bytes(text.as_bytes(), None).unwrap();
    assert_eq!(env.subject(), subject);
    let from = &env.from()[0];
    assert_eq!(from.get_email(), "me@example.com");
    assert_eq!(from.get_display_name().as_deref(), Some("Zoë Åberg"));
    let to: Vec<(String, Option<String>)> = env.to().iter().map(|a| (a.get_email().to_string(), a.get_display_name().map(str::to_string))).collect();
    assert_eq!(to, [("jose@example.com".to_string(), Some("José Navarro".to_string())), ("jane@example.com".to_string(), Some("Doe, Jane".to_string()))]);
    assert!(env.body_bytes(text.as_bytes()).text(Text::Plain).contains("Crème brûlée"));
}

#[test]
fn decodes_modified_utf7_folder_names() {
    assert_eq!(decode_mutf7("Caf&AOk-"), "Café");
    assert_eq!(decode_mutf7("[Gmail]/&ZeVnLIqe-"), "[Gmail]/日本語");
    assert_eq!(decode_mutf7("&AMk-l&AOk-ments envoy&AOk-s"), "Éléments envoyés");
    assert_eq!(decode_mutf7("Important &- urgent"), "Important & urgent");
    assert_eq!(decode_mutf7("INBOX"), "INBOX");
    // Malformed input is kept.
    assert_eq!(decode_mutf7("a&b"), "a&b");
    assert_eq!(decode_mutf7("x&!!-y"), "x&!!-y");
}

#[test]
fn finds_all_mail_and_important_in_a_list_reply() {
    let reply = "* LIST (\\HasNoChildren) \"/\" \"INBOX\"\r\n\
                 * LIST (\\HasChildren \\Noselect) \"/\" \"[Gmail]\"\r\n\
                 * LIST (\\All \\HasNoChildren) \"/\" \"[Gmail]/Tous les messages\"\r\n\
                 * LIST (\\HasNoChildren \\Important) \"/\" \"[Gmail]/&AMk-l&AOk-ments importants\"\r\n\
                 * LIST (\\HasNoChildren \\Sent) \"/\" \"[Gmail]/&AMk-l&AOk-ments envoy&AOk-s\"\r\n\
                 * LIST (\\HasNoChildren \\All) \"/\" Archive\r\n\
                 M5 OK Success\r\n";
    let m = extra_special_use(reply);
    assert_eq!(m.len(), 3, "{m:?}");
    assert_eq!(m.get("[Gmail]/Tous les messages"), Some(&Usage::Archive));
    assert_eq!(m.get("[Gmail]/Éléments importants"), Some(&Usage::Important));
    assert_eq!(m.get("Archive"), Some(&Usage::Archive));
}
