//! The mail engine: one thread running a `smol` executor that owns every melib backend.
//! The GTK side talks to it only through `Command`s and receives `Event`s; nothing here
//! ever runs on the UI thread.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use futures::StreamExt;
use melib::email::compose::{Draft, attachment_from_file};
use melib::email::headers::HeaderName;
use melib::email::{Address, Envelope, EnvelopeHash, Flag};
use melib::smtp::{SmtpConnection, SmtpServerConf};
use melib::email::attachment_types::Text;
use melib::{
    BackendEvent, BackendEventConsumer, Backends, EnvelopeHashBatch, FlagOp, MailBackend, MailboxHash,
    RefreshEventKind, SpecialUsageMailbox,
};

use crate::config::Account;

// ---------------------------------------------------------------------------------------
// Data sent to the UI. Plain owned values only.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Usage {
    Inbox,
    Drafts,
    Sent,
    Junk,
    Trash,
    Archive,
    Flagged,
    /// Gmail's "Important" (IMAP `\Important`).
    Important,
    Normal,
}

#[derive(Clone, Debug)]
pub struct MailboxInfo {
    pub hash: MailboxHash,
    pub name: String,
    pub path: String,
    pub parent: Option<MailboxHash>,
    pub usage: Usage,
    pub unseen: usize,
}

#[derive(Clone, Debug)]
pub struct Row {
    pub hash: EnvelopeHash,
    pub from: String,
    pub to: String,
    pub subject: String,
    pub date: i64,
    pub seen: bool,
    pub flagged: bool,
    pub replied: bool,
    pub attachments: bool,
}

#[derive(Clone, Debug)]
pub struct AttachmentInfo {
    pub index: usize,
    pub name: String,
    pub mime: String,
    pub size: usize,
}

#[derive(Clone, Debug)]
pub struct MessageView {
    pub hash: EnvelopeHash,
    pub subject: String,
    pub from: String,
    pub to: String,
    pub cc: String,
    pub date: String,
    pub body: String,
    pub was_html: bool,
    pub attachments: Vec<AttachmentInfo>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplyMode {
    Reply,
    ReplyAll,
    Forward,
}

/// What the compose window starts with (and sends back).
#[derive(Clone, Debug, Default)]
pub struct Compose {
    /// Chosen by the UI; echoed in `Sent` / `SendFailed`.
    pub id: u64,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
    pub in_reply_to: String,
    pub references: String,
    /// Files to attach.
    pub files: Vec<PathBuf>,
    /// Message whose attachments a forward carries along.
    pub forward_of: Option<EnvelopeHash>,
    /// Message to mark as answered once this one is sent.
    pub replying_to: Option<(MailboxHash, EnvelopeHash)>,
}

#[derive(Clone, Debug)]
pub enum Change {
    /// `fresh`: mail that arrived while Nezufumi runs (worth a notification), as opposed to
    /// mail the server reports while it first syncs a folder.
    Added { row: Row, fresh: bool },
    Updated(Row),
    Removed(EnvelopeHash),
    Rescan,
}

#[derive(Debug)]
pub enum Event {
    Mailboxes { account: String, list: Vec<MailboxInfo> },
    /// A batch of a folder listing; `done` marks the last one.
    Envelopes { account: String, mailbox: MailboxHash, rows: Vec<Row>, done: bool },
    Message { account: String, view: MessageView },
    Changed { account: String, mailbox: MailboxHash, change: Change },
    SearchResult { account: String, mailbox: MailboxHash, hashes: Vec<EnvelopeHash> },
    Template { account: String, compose: Compose },
    Sent { id: u64 },
    SendFailed { id: u64, error: String },
    Saved { path: PathBuf },
    /// Answer to `Command::Test`: Ok(folder count) or the error.
    TestResult(Result<usize, String>),
    Error { account: String, text: String },
    Status(String),
}

pub enum Command {
    /// Adds or replaces an account and connects it.
    Connect(Account),
    Remove(String),
    Fetch { account: String, mailbox: MailboxHash },
    /// Asks the server for news; changes arrive as `Changed` events.
    Refresh { account: String, mailbox: MailboxHash },
    Open { account: String, hash: EnvelopeHash },
    SetFlags { account: String, mailbox: MailboxHash, hashes: Vec<EnvelopeHash>, flag: Flag, value: bool },
    Move { account: String, from: MailboxHash, to: MailboxHash, hashes: Vec<EnvelopeHash> },
    /// Moves to Trash, or deletes for good when already in Trash.
    Delete { account: String, mailbox: MailboxHash, hashes: Vec<EnvelopeHash> },
    Search { account: String, mailbox: MailboxHash, text: String },
    Template { account: String, hash: EnvelopeHash, mode: ReplyMode },
    Send { account: String, compose: Box<Compose> },
    SaveAttachment { account: String, hash: EnvelopeHash, index: usize, path: PathBuf },
    /// Connects with these settings without keeping the account (account dialog).
    Test(Account),
    /// From melib's event consumer (IMAP IDLE etc.).
    Backend(String, BackendEvent),
}

#[derive(Clone)]
pub struct Handle {
    tx: async_channel::Sender<Command>,
}

impl Handle {
    pub fn send(&self, cmd: Command) {
        let _ = self.tx.send_blocking(cmd);
    }
}

pub fn start() -> (Handle, async_channel::Receiver<Event>) {
    let (cmd_tx, cmd_rx) = async_channel::unbounded::<Command>();
    let (ev_tx, ev_rx) = async_channel::unbounded::<Event>();
    let handle = Handle { tx: cmd_tx.clone() };
    std::thread::Builder::new()
        .name("mail-engine".into())
        .spawn(move || {
            lower_priority();
            let ex = Rc::new(smol::LocalExecutor::new());
            let engine = Engine { ex: ex.clone(), events: ev_tx, commands: cmd_tx, accounts: Default::default() };
            smol::block_on(ex.run(engine.run(cmd_rx)));
        })
        .expect("cannot start the mail engine thread");
    (handle, ev_rx)
}

fn lower_priority() {
    // SAFETY: plain libc call on the current thread.
    unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 5) };
}

// ---------------------------------------------------------------------------------------

struct AccountState {
    config: Account,
    backend: Box<dyn MailBackend>,
    smtp: Option<SmtpServerConf>,
    envelopes: HashMap<EnvelopeHash, Envelope>,
    mailboxes: HashMap<MailboxHash, MailboxInfo>,
    /// Raw bytes of the message open in the reader, for attachments and replies.
    open: Option<(EnvelopeHash, Arc<Vec<u8>>)>,
    online: bool,
    /// Unix time of the connection; older mail is never "new".
    connected_at: i64,
}

type Shared = Rc<RefCell<HashMap<String, AccountState>>>;

struct Engine {
    ex: Rc<smol::LocalExecutor<'static>>,
    events: async_channel::Sender<Event>,
    commands: async_channel::Sender<Command>,
    accounts: Shared,
}

fn err_text(e: impl std::fmt::Display) -> String {
    let s = e.to_string();
    s.lines().next().unwrap_or("").to_string()
}

fn new_backend(config: &Account, consumer: BackendEventConsumer) -> Result<Box<dyn MailBackend>, String> {
    let settings = config.melib_settings()?;
    let backends = Backends::new();
    let creator = backends.get(&settings.format);
    creator(&settings, Default::default(), consumer).map_err(err_text)
}

/// Decodes IMAP "modified UTF-7" mailbox names (RFC 3501 §5.1.3): `&ATE-` is UTF-16 in a
/// base64 variant, `&-` is a literal `&`. Anything malformed is kept as it is.
pub fn decode_mutf7(s: &str) -> String {
    use base64::Engine as _;
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        let Some(j) = rest.find('-') else {
            out.push('&');
            break;
        };
        let enc = &rest[..j];
        rest = &rest[j + 1..];
        if enc.is_empty() {
            out.push('&');
            continue;
        }
        let decoded = base64::engine::general_purpose::STANDARD_NO_PAD
            .decode(enc.replace(',', "/"))
            .ok()
            .filter(|b| b.len() % 2 == 0)
            .map(|b| String::from_utf16_lossy(&b.chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect::<Vec<_>>()));
        match decoded {
            Some(d) => out.push_str(&d),
            None => {
                out.push('&');
                out.push_str(enc);
                out.push('-');
            }
        }
    }
    out.push_str(rest);
    out
}

/// `\All` and `\Important` from a raw `LIST` reply (melib does not parse these two), keyed
/// by the decoded mailbox path.
pub fn extra_special_use(list_reply: &str) -> HashMap<String, Usage> {
    let mut out = HashMap::new();
    for line in list_reply.lines() {
        let line = line.trim_end();
        let Some(rest) = line.strip_prefix("* LIST (") else { continue };
        let Some((attrs, rest)) = rest.split_once(')') else { continue };
        let usage = attrs.split_whitespace().find_map(|a| match a.to_ascii_lowercase().as_str() {
            "\\all" => Some(Usage::Archive),
            "\\important" => Some(Usage::Important),
            _ => None,
        });
        let Some(usage) = usage else { continue };
        // rest = ` "/" "name"` or ` "/" name`
        let name = match rest.strip_suffix('"') {
            Some(r) => match r.rfind('"') {
                Some(k) => r[k + 1..].replace("\\\"", "\"").replace("\\\\", "\\"),
                None => continue,
            },
            None => rest.rsplit(' ').next().unwrap_or("").to_string(),
        };
        out.insert(decode_mutf7(&name), usage);
    }
    out
}

/// Asks an IMAP server for `LIST` attributes melib ignores. Errors only mean "no extras".
async fn imap_extra_special_use(conn: Arc<melib::imap::ConnectionMutex>) -> HashMap<String, Usage> {
    let r = async {
        let mut c = conn.lock().await?;
        c.send_command_raw(b"LIST \"\" \"*\"").await?;
        let mut res = Vec::new();
        c.read_response(&mut res, melib::imap::RequiredResponses::LIST).await?;
        Ok::<_, melib::Error>(String::from_utf8_lossy(&res).to_string())
    }
    .await;
    r.map(|s| extra_special_use(&s)).unwrap_or_default()
}

pub fn usage_of(u: SpecialUsageMailbox, path: &str) -> Usage {
    let by_usage = match u {
        SpecialUsageMailbox::Inbox => Usage::Inbox,
        SpecialUsageMailbox::Drafts => Usage::Drafts,
        SpecialUsageMailbox::Sent => Usage::Sent,
        SpecialUsageMailbox::Junk => Usage::Junk,
        SpecialUsageMailbox::Trash => Usage::Trash,
        SpecialUsageMailbox::Archive => Usage::Archive,
        SpecialUsageMailbox::Flagged => Usage::Flagged,
        SpecialUsageMailbox::Normal => Usage::Normal,
    };
    if by_usage != Usage::Normal {
        return by_usage;
    }
    let last = path.rsplit(['/', '.']).next().unwrap_or(path).to_ascii_lowercase();
    match last.as_str() {
        "inbox" => Usage::Inbox,
        "sent" | "sent mail" | "sent items" | "sent messages" => Usage::Sent,
        "drafts" | "draft" => Usage::Drafts,
        "trash" | "deleted" | "deleted items" | "deleted messages" | "bin" => Usage::Trash,
        "junk" | "spam" | "bulk mail" => Usage::Junk,
        "archive" | "all mail" => Usage::Archive,
        "starred" | "flagged" => Usage::Flagged,
        _ => Usage::Normal,
    }
}

pub fn row_of(env: &Envelope) -> Row {
    let from = env
        .from()
        .first()
        .map(|a| a.get_display_name().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| a.get_email()))
        .unwrap_or_default();
    let flags = env.flags();
    Row {
        hash: env.hash(),
        from: from.to_string(),
        to: env.field_to_to_string(),
        subject: env.subject().trim().to_string(),
        date: env.date() as i64,
        seen: flags.contains(Flag::SEEN),
        flagged: flags.contains(Flag::FLAGGED),
        replied: flags.contains(Flag::REPLIED),
        attachments: env.has_attachments(),
    }
}

/// Plain text of a message, with HTML-only mail converted to text. Runs off the executor.
pub fn render(env: &Envelope, bytes: &[u8]) -> MessageView {
    let body = env.body_bytes(bytes);
    let mut text = body.text(Text::Plain);
    let mut was_html = false;
    if text.trim().is_empty() {
        let html = body.text(Text::Html);
        if !html.trim().is_empty() {
            was_html = true;
            text = html2text::from_read(html.as_bytes(), 100).unwrap_or(html);
        }
    }
    let attachments = body
        .attachments()
        .iter()
        .enumerate()
        .filter_map(|(index, a)| {
            let name = a.filename()?.to_string();
            Some(AttachmentInfo { index, name, mime: a.mime_type(), size: a.raw().len() })
        })
        .collect();
    MessageView {
        hash: env.hash(),
        subject: env.subject().trim().to_string(),
        from: env.field_from_to_string(),
        to: env.field_to_to_string(),
        cc: env.field_cc_to_string(),
        date: env.date_as_str().to_string(),
        body: text.replace("\r\n", "\n"),
        was_html,
        attachments,
    }
}

fn quote(text: &str) -> String {
    text.lines().map(|l| if l.is_empty() { ">".to_string() } else { format!("> {l}") }).collect::<Vec<_>>().join("\n")
}

/// Reply / reply-all / forward starting point.
pub fn template(env: &Envelope, bytes: &[u8], mode: ReplyMode, own_address: &str) -> Compose {
    let view = render(env, bytes);
    match mode {
        ReplyMode::Forward => {
            let subject = view.subject.clone();
            let subject = if subject.to_ascii_lowercase().starts_with("fwd:") { subject } else { format!("Fwd: {subject}") };
            let body = format!(
                "\n\n-------- Forwarded message --------\nFrom: {}\nDate: {}\nSubject: {}\nTo: {}\n\n{}",
                view.from, view.date, view.subject, view.to, view.body
            );
            Compose { subject, body, forward_of: Some(env.hash()), ..Default::default() }
        }
        ReplyMode::Reply | ReplyMode::ReplyAll => {
            let own = own_address.trim().to_ascii_lowercase();
            let header = |name: &str| env.other_headers().get(name).map(str::to_string).filter(|s| !s.trim().is_empty());
            let parse = |s: &str| Address::list_try_from(s).unwrap_or_default();
            // Reply goes to Reply-To when the sender set one, otherwise to From.
            let to: Vec<Address> = match header("Reply-To") {
                Some(r) => parse(&r),
                None => env.from().to_vec(),
            };
            let mut seen: Vec<String> = vec![own.clone()];
            let mut keep = |list: Vec<Address>| -> Vec<String> {
                list.into_iter()
                    .filter(|a| {
                        let e = a.get_email().to_ascii_lowercase();
                        if e.is_empty() || seen.contains(&e) {
                            false
                        } else {
                            seen.push(e);
                            true
                        }
                    })
                    .map(|a| a.to_string())
                    .collect()
            };
            let mut to_list = keep(to);
            let cc_list = if mode == ReplyMode::ReplyAll {
                let mut others = env.to().to_vec();
                others.extend(env.cc().iter().cloned());
                keep(others)
            } else {
                Vec::new()
            };
            // Replying to our own sent message: reply to its recipients instead.
            if to_list.is_empty() {
                to_list = env.to().iter().map(|a| a.to_string()).collect();
            }
            let subject = view.subject.clone();
            let subject = if subject.to_ascii_lowercase().starts_with("re:") { subject } else { format!("Re: {subject}") };
            let msg_id = env.message_id().display_brackets().to_string();
            let mut refs: Vec<String> = env.references().iter().map(|r| r.display_brackets().to_string()).collect();
            if !refs.contains(&msg_id) {
                refs.push(msg_id.clone());
            }
            let body = format!("\n\nOn {}, {} wrote:\n{}", view.date, view.from, quote(view.body.trim_end()));
            Compose {
                to: to_list.join(", "),
                cc: cc_list.join(", "),
                subject,
                in_reply_to: msg_id,
                references: refs.join(" "),
                body,
                replying_to: None,
                ..Default::default()
            }
        }
    }
}

/// RFC 2047 encoded words for a non-ASCII header text; ASCII text is returned unchanged.
/// Each word holds at most 45 bytes of UTF-8 (cut on character boundaries) so it stays
/// under the 75-character limit; words are separated by folding white space.
pub fn encode_text(s: &str) -> String {
    use base64::Engine as _;
    if s.is_ascii() {
        return s.to_string();
    }
    let mut words = Vec::new();
    let mut chunk = String::new();
    for ch in s.chars() {
        if chunk.len() + ch.len_utf8() > 45 {
            words.push(std::mem::take(&mut chunk));
        }
        chunk.push(ch);
    }
    if !chunk.is_empty() {
        words.push(chunk);
    }
    words
        .iter()
        .map(|w| format!("=?UTF-8?B?{}?=", base64::engine::general_purpose::STANDARD.encode(w.as_bytes())))
        .collect::<Vec<_>>()
        .join("\r\n ")
}

/// `Name <addr>, …` with display names encoded or quoted as needed.
pub fn encode_addresses(list: &[Address]) -> String {
    list.iter()
        .map(|a| {
            let email = a.get_email();
            match a.get_display_name().map(|n| n.trim().to_string()).filter(|n| !n.is_empty()) {
                None => email.to_string(),
                Some(name) if !name.is_ascii() => format!("{} <{email}>", encode_text(&name)),
                Some(name) if name.chars().all(|c| c.is_ascii_alphanumeric() || " !#$%&'*+-/=?^_`{|}~".contains(c)) => {
                    format!("{name} <{email}>")
                }
                Some(name) => format!("\"{}\" <{email}>", name.replace('\\', "\\\\").replace('"', "\\\"")),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Builds the RFC 5322 text and the SMTP recipient list (To + Cc + Bcc; Bcc is not in the text).
pub fn build_message(
    account: &Account,
    c: &Compose,
    forwarded: Option<(&Envelope, &[u8])>,
) -> Result<(String, Vec<Address>), String> {
    let parse = |field: &str, s: &str| -> Result<Vec<Address>, String> {
        if s.trim().is_empty() {
            return Ok(Vec::new());
        }
        Address::list_try_from(s.trim()).map_err(|_| format!("{field}: cannot read the address list"))
    };
    let to = parse("To", &c.to)?;
    let cc = parse("Cc", &c.cc)?;
    let bcc = parse("Bcc", &c.bcc)?;
    if to.is_empty() && cc.is_empty() && bcc.is_empty() {
        return Err("Add at least one recipient.".into());
    }
    let from = parse("From", &account.from_address())?;
    let mut d = Draft::default();
    let h = d.headers_mut();
    // Every value is made pure ASCII here (RFC 2047), so melib's own encoder, which splits
    // encoded words in the middle of a word ("Ayd=?UTF-8?B?xLFu?="), never runs.
    h.insert(HeaderName::FROM, encode_addresses(&from));
    for (name, value) in [
        (HeaderName::TO, encode_addresses(&to)),
        (HeaderName::CC, encode_addresses(&cc)),
        (HeaderName::SUBJECT, encode_text(c.subject.trim())),
        (HeaderName::IN_REPLY_TO, c.in_reply_to.trim().to_string()),
        (HeaderName::REFERENCES, c.references.trim().to_string()),
    ] {
        if value.is_empty() {
            h.remove(name);
        } else {
            h.insert(name, value);
        }
    }
    h.remove(HeaderName::BCC);
    h.insert(HeaderName::try_from("User-Agent").map_err(err_text)?, "Nezufumi".into());
    let mut body = c.body.clone();
    if !account.signature.trim().is_empty() && !body.contains("\n-- \n") {
        body.push_str("\n\n-- \n");
        body.push_str(account.signature.trim_end());
    }
    d.set_body(body);
    for f in &c.files {
        d.attachments_mut().push(attachment_from_file(f).map_err(|e| format!("{}: {}", f.display(), err_text(e)))?);
    }
    if let Some((env, bytes)) = forwarded {
        for a in env.body_bytes(bytes).attachments() {
            if a.filename().is_some() {
                let mut b = melib::email::AttachmentBuilder::new(a.raw());
                b.set_body_to_raw();
                d.attachments_mut().push(b);
            }
        }
    }
    let text = d.finalise().map_err(err_text)?;
    let mut rcpt = to;
    rcpt.extend(bcc);
    // `cc` is read back from the message by melib's SMTP code.
    let _ = cc;
    Ok((text, rcpt))
}

impl Engine {
    fn emit(&self, ev: Event) {
        let _ = self.events.try_send(ev);
    }

    async fn run(self, rx: async_channel::Receiver<Command>) {
        while let Ok(cmd) = rx.recv().await {
            if let Err(e) = self.handle(cmd) {
                self.emit(Event::Status(e));
            }
        }
    }

    fn consumer(&self, id: &str) -> BackendEventConsumer {
        let tx = self.commands.clone();
        let id = id.to_string();
        BackendEventConsumer::new(Arc::new(move |_hash, ev| {
            let _ = tx.try_send(Command::Backend(id.clone(), ev));
        }))
    }

    fn spawn(&self, fut: impl Future<Output = ()> + 'static) {
        self.ex.spawn(fut).detach();
    }

    fn with<T>(&self, id: &str, f: impl FnOnce(&mut AccountState) -> Result<T, String>) -> Result<T, String> {
        let mut map = self.accounts.borrow_mut();
        let st = map.get_mut(id).ok_or_else(|| format!("unknown account {id}"))?;
        f(st)
    }

    fn handle(&self, cmd: Command) -> Result<(), String> {
        match cmd {
            Command::Connect(config) => self.connect(config),
            Command::Remove(id) => {
                self.accounts.borrow_mut().remove(&id);
                Ok(())
            }
            Command::Test(config) => {
                let events = self.events.clone();
                let mut backend = match new_backend(&config, BackendEventConsumer::new(Arc::new(|_, _| {}))) {
                    Ok(b) => b,
                    Err(e) => {
                        self.emit(Event::TestResult(Err(e)));
                        return Ok(());
                    }
                };
                let online = backend.is_online();
                let mboxes = backend.mailboxes();
                self.spawn(async move {
                    let r = async {
                        online.map_err(err_text)?.await.map_err(err_text)?;
                        Ok::<usize, String>(mboxes.map_err(err_text)?.await.map_err(err_text)?.len())
                    }
                    .await;
                    let _ = events.send(Event::TestResult(r)).await;
                });
                Ok(())
            }
            Command::Fetch { account, mailbox } => self.fetch(account, mailbox),
            Command::Refresh { account, mailbox } => {
                let fut = self.with(&account, |st| st.backend.refresh(mailbox).map_err(err_text))?;
                let events = self.events.clone();
                self.spawn(async move {
                    if let Err(e) = fut.await {
                        let _ = events.send(Event::Error { account, text: format!("Refresh failed: {}", err_text(e)) }).await;
                    }
                });
                Ok(())
            }
            Command::Open { account, hash } => self.open(account, hash),
            Command::SetFlags { account, mailbox, hashes, flag, value } => {
                let batch = EnvelopeHashBatch::try_from(hashes.as_slice()).map_err(|_| "nothing selected")?;
                let fut = self.with(&account, |st| {
                    for h in &hashes {
                        if let Some(env) = st.envelopes.get_mut(h) {
                            env.set_flag(flag, value);
                        }
                    }
                    let op = if value { FlagOp::Set(flag) } else { FlagOp::UnSet(flag) };
                    st.backend.set_flags(batch, mailbox, vec![op]).map_err(err_text)
                })?;
                let rows: Vec<Row> = {
                    let map = self.accounts.borrow();
                    let st = &map[&account];
                    hashes.iter().filter_map(|h| st.envelopes.get(h)).map(row_of).collect()
                };
                for row in rows {
                    self.emit(Event::Changed { account: account.clone(), mailbox, change: Change::Updated(row) });
                }
                let events = self.events.clone();
                self.spawn(async move {
                    if let Err(e) = fut.await {
                        let _ = events.send(Event::Error { account, text: format!("Could not change flags: {}", err_text(e)) }).await;
                    }
                });
                Ok(())
            }
            Command::Move { account, from, to, hashes } => self.move_messages(account, from, to, hashes, "Moved"),
            Command::Delete { account, mailbox, hashes } => {
                let trash = self.with(&account, |st| {
                    let in_trash = st.mailboxes.get(&mailbox).map(|m| m.usage) == Some(Usage::Trash);
                    Ok(if in_trash { None } else { st.mailboxes.values().find(|m| m.usage == Usage::Trash).map(|m| m.hash) })
                })?;
                match trash {
                    Some(t) => self.move_messages(account, mailbox, t, hashes, "Moved to Trash"),
                    None => {
                        let batch = EnvelopeHashBatch::try_from(hashes.as_slice()).map_err(|_| "nothing selected")?;
                        let fut = self.with(&account, |st| st.backend.delete_messages(batch, mailbox).map_err(err_text))?;
                        let events = self.events.clone();
                        self.spawn(async move {
                            match fut.await {
                                Ok(()) => {
                                    for h in hashes {
                                        let _ = events
                                            .send(Event::Changed { account: account.clone(), mailbox, change: Change::Removed(h) })
                                            .await;
                                    }
                                    let _ = events.send(Event::Status("Deleted".into())).await;
                                }
                                Err(e) => {
                                    let _ = events.send(Event::Error { account, text: format!("Could not delete: {}", err_text(e)) }).await;
                                }
                            }
                        });
                        Ok(())
                    }
                }
            }
            Command::Search { account, mailbox, text } => {
                let q = melib::search::Query::AllText(text);
                let fut = self.with(&account, |st| st.backend.search(q, Some(mailbox)).map_err(err_text))?;
                let events = self.events.clone();
                self.spawn(async move {
                    let ev = match fut.await {
                        Ok(hashes) => Event::SearchResult { account, mailbox, hashes },
                        Err(e) => Event::Error { account, text: format!("Search failed: {}", err_text(e)) },
                    };
                    let _ = events.send(ev).await;
                });
                Ok(())
            }
            Command::Template { account, hash, mode } => {
                let (env, bytes, own) = self.with(&account, |st| {
                    let env = st.envelopes.get(&hash).cloned().ok_or("message not loaded")?;
                    let bytes = st.open.as_ref().filter(|(h, _)| *h == hash).map(|(_, b)| b.clone());
                    Ok((env, bytes, st.config.email.clone()))
                })?;
                let fetch = match bytes {
                    Some(_) => None,
                    None => Some(self.with(&account, |st| st.backend.envelope_bytes_by_hash(hash).map_err(err_text))?),
                };
                let events = self.events.clone();
                self.spawn(async move {
                    let bytes = match (bytes, fetch) {
                        (Some(b), _) => b,
                        (None, Some(f)) => match f.await {
                            Ok(b) => Arc::new(b),
                            Err(e) => {
                                let _ = events.send(Event::Error { account, text: err_text(e) }).await;
                                return;
                            }
                        },
                        (None, None) => unreachable!(),
                    };
                    let compose = smol::unblock(move || template(&env, &bytes, mode, &own)).await;
                    let _ = events.send(Event::Template { account, compose }).await;
                });
                Ok(())
            }
            Command::Send { account, compose } => self.send_mail(account, *compose),
            Command::SaveAttachment { account, hash, index, path } => {
                let (env, bytes) = self.with(&account, |st| {
                    let env = st.envelopes.get(&hash).cloned().ok_or("message not loaded")?;
                    let bytes = st.open.as_ref().filter(|(h, _)| *h == hash).map(|(_, b)| b.clone()).ok_or("open the message first")?;
                    Ok((env, bytes))
                })?;
                let events = self.events.clone();
                self.spawn(async move {
                    let p = path.clone();
                    let r = smol::unblock(move || {
                        let atts = env.body_bytes(&bytes).attachments();
                        let a = atts.get(index).ok_or("attachment not found")?;
                        std::fs::write(&p, a.decode(Default::default())).map_err(|e| e.to_string())?;
                        Ok::<(), String>(())
                    })
                    .await;
                    let ev = match r {
                        Ok(()) => Event::Saved { path },
                        Err(e) => Event::Error { account, text: format!("Could not save: {e}") },
                    };
                    let _ = events.send(ev).await;
                });
                Ok(())
            }
            Command::Backend(id, ev) => {
                self.backend_event(id, ev);
                Ok(())
            }
        }
    }

    fn connect(&self, config: Account) -> Result<(), String> {
        let id = config.id.clone();
        let mut backend = new_backend(&config, self.consumer(&id)).map_err(|e| {
            self.emit(Event::Error { account: id.clone(), text: e.clone() });
            e
        })?;
        let smtp = config.smtp_settings().unwrap_or(None);
        let online = backend.is_online().map_err(err_text)?;
        let mboxes = backend.mailboxes().map_err(err_text)?;
        let imap_conn = backend.as_any().downcast_ref::<melib::imap::ImapType>().map(|t| t.connection.clone());
        self.accounts.borrow_mut().insert(
            id.clone(),
            AccountState {
                config,
                backend,
                smtp,
                envelopes: HashMap::new(),
                mailboxes: HashMap::new(),
                open: None,
                online: false,
                connected_at: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs() as i64),
            },
        );
        let events = self.events.clone();
        let accounts = self.accounts.clone();
        let this_ex = self.ex.clone();
        self.spawn(async move {
            let _ = events.send(Event::Status(format!("Connecting {id}…"))).await;
            if let Err(e) = online.await {
                let _ = events.send(Event::Error { account: id, text: format!("Cannot connect: {}", err_text(e)) }).await;
                return;
            }
            let list = match mboxes.await {
                Ok(m) => m,
                Err(e) => {
                    let _ = events.send(Event::Error { account: id, text: format!("Cannot list folders: {}", err_text(e)) }).await;
                    return;
                }
            };
            let mut infos: Vec<MailboxInfo> = list
                .values()
                .map(|m| {
                    let (unseen, _total) = m.count().unwrap_or((0, 0));
                    MailboxInfo {
                        hash: m.hash(),
                        name: decode_mutf7(m.name()),
                        path: decode_mutf7(m.path()),
                        parent: m.parent().filter(|p| *p != m.hash()),
                        usage: usage_of(m.special_usage(), &decode_mutf7(m.path())),
                        unseen,
                    }
                })
                .collect();
            if let Some(conn) = imap_conn {
                let extra = imap_extra_special_use(conn).await;
                for m in infos.iter_mut().filter(|m| m.usage == Usage::Normal) {
                    if let Some(u) = extra.get(&m.path) {
                        m.usage = *u;
                    }
                }
            }
            // melib sometimes reports a nested folder as its own parent; recover it from the path.
            let by_path: HashMap<String, MailboxHash> = infos.iter().map(|m| (m.path.clone(), m.hash)).collect();
            for m in infos.iter_mut().filter(|m| m.parent.is_none()) {
                if let Some((prefix, _)) = m.path.rsplit_once('/') {
                    m.parent = by_path.get(prefix).copied();
                }
            }
            // A Maildir's root folder (or a server without SPECIAL-USE) is the inbox.
            if !infos.iter().any(|m| m.usage == Usage::Inbox) {
                if let Some(root) = infos.iter_mut().filter(|m| m.parent.is_none()).min_by_key(|m| m.path.len()) {
                    root.usage = Usage::Inbox;
                }
            }
            infos.sort_by_key(|m| (sort_key(m.usage), m.path.to_lowercase()));
            let watch = {
                let mut map = accounts.borrow_mut();
                let Some(st) = map.get_mut(&id) else { return };
                st.online = true;
                st.mailboxes = infos.iter().map(|m| (m.hash, m.clone())).collect();
                st.backend.watch().ok()
            };
            let _ = events.send(Event::Mailboxes { account: id.clone(), list: infos }).await;
            // New mail and flag changes (IMAP IDLE or polling inside melib).
            if let Some(mut stream) = watch {
                let events = events.clone();
                let accounts = accounts.clone();
                let id = id.clone();
                this_ex
                    .spawn(async move {
                        while let Some(ev) = stream.next().await {
                            match ev {
                                Ok(ev) => apply_backend_event(&accounts, &events, &id, ev),
                                Err(e) => {
                                    let _ = events.send(Event::Error { account: id.clone(), text: format!("Watch: {}", err_text(e)) }).await;
                                    break;
                                }
                            }
                        }
                    })
                    .detach();
            }
        });
        Ok(())
    }

    fn fetch(&self, account: String, mailbox: MailboxHash) -> Result<(), String> {
        let stream = self.with(&account, |st| {
            if !st.online {
                return Err("still connecting".into());
            }
            st.backend.fetch(mailbox).map_err(err_text)
        })?;
        let events = self.events.clone();
        let accounts = self.accounts.clone();
        self.spawn(async move {
            let mut stream = stream;
            while let Some(batch) = stream.next().await {
                match batch {
                    Ok(envs) => {
                        let rows: Vec<Row> = envs.iter().map(row_of).collect();
                        if let Some(st) = accounts.borrow_mut().get_mut(&account) {
                            for e in envs {
                                st.envelopes.insert(e.hash(), e);
                            }
                        }
                        let _ = events.send(Event::Envelopes { account: account.clone(), mailbox, rows, done: false }).await;
                    }
                    Err(e) => {
                        let _ = events.send(Event::Error { account: account.clone(), text: format!("Cannot load folder: {}", err_text(e)) }).await;
                        break;
                    }
                }
            }
            let _ = events.send(Event::Envelopes { account, mailbox, rows: Vec::new(), done: true }).await;
        });
        Ok(())
    }

    fn open(&self, account: String, hash: EnvelopeHash) -> Result<(), String> {
        let (env, fut) = self.with(&account, |st| {
            let env = st.envelopes.get(&hash).cloned().ok_or("message not loaded")?;
            Ok((env, st.backend.envelope_bytes_by_hash(hash).map_err(err_text)?))
        })?;
        let events = self.events.clone();
        let accounts = self.accounts.clone();
        self.spawn(async move {
            let bytes = match fut.await {
                Ok(b) => Arc::new(b),
                Err(e) => {
                    let _ = events.send(Event::Error { account, text: format!("Cannot open message: {}", err_text(e)) }).await;
                    return;
                }
            };
            if let Some(st) = accounts.borrow_mut().get_mut(&account) {
                st.open = Some((hash, bytes.clone()));
            }
            let view = smol::unblock(move || render(&env, &bytes)).await;
            let _ = events.send(Event::Message { account, view }).await;
        });
        Ok(())
    }

    fn move_messages(&self, account: String, from: MailboxHash, to: MailboxHash, hashes: Vec<EnvelopeHash>, done: &str) -> Result<(), String> {
        let batch = EnvelopeHashBatch::try_from(hashes.as_slice()).map_err(|_| "nothing selected")?;
        let fut = self.with(&account, |st| st.backend.copy_messages(batch, from, to, true).map_err(err_text))?;
        // Optimistic: the rows leave the list now, and come back if the server refuses.
        for h in &hashes {
            self.emit(Event::Changed { account: account.clone(), mailbox: from, change: Change::Removed(*h) });
        }
        let events = self.events.clone();
        let done = done.to_string();
        self.spawn(async move {
            match fut.await {
                Ok(()) => {
                    let _ = events.send(Event::Status(done)).await;
                }
                Err(e) => {
                    let _ = events.send(Event::Error { account: account.clone(), text: format!("Could not move: {}", err_text(e)) }).await;
                    let _ = events.send(Event::Changed { account, mailbox: from, change: Change::Rescan }).await;
                }
            }
        });
        Ok(())
    }

    fn send_mail(&self, account: String, compose: Compose) -> Result<(), String> {
        let (config, smtp, forwarded, sent_box) = self.with(&account, |st| {
            let smtp = st.smtp.clone().ok_or("This account has no outgoing (SMTP) server.")?;
            let forwarded = match compose.forward_of {
                Some(h) => {
                    let env = st.envelopes.get(&h).cloned().ok_or("forwarded message not loaded")?;
                    let bytes = st.open.as_ref().filter(|(oh, _)| *oh == h).map(|(_, b)| b.clone()).ok_or("open the forwarded message first")?;
                    Some((env, bytes))
                }
                None => None,
            };
            // Gmail files sent mail in "Sent" by itself; saving a copy would duplicate it.
            let gmail = st.config.smtp_host.trim().eq_ignore_ascii_case("smtp.gmail.com");
            let sent_box = if gmail { None } else { st.mailboxes.values().find(|m| m.usage == Usage::Sent).map(|m| m.hash) };
            Ok((st.config.clone(), smtp, forwarded, sent_box))
        })?;
        let events = self.events.clone();
        let accounts = self.accounts.clone();
        self.spawn(async move {
            let c = compose.clone();
            let built = smol::unblock(move || build_message(&config, &c, forwarded.as_ref().map(|(e, b)| (e, b.as_slice())))).await;
            let (text, rcpt) = match built {
                Ok(v) => v,
                Err(error) => {
                    let _ = events.send(Event::SendFailed { id: compose.id, error }).await;
                    return;
                }
            };
            let _ = events.send(Event::Status("Sending…".into())).await;
            let r = async {
                let mut conn = SmtpConnection::new_connection(smtp).await.map_err(err_text)?;
                conn.mail_transaction(&text, Some(&rcpt)).await.map_err(err_text)
            }
            .await;
            if let Err(error) = r {
                let _ = events.send(Event::SendFailed { id: compose.id, error }).await;
                return;
            }
            // Copy to Sent, mark the original as answered.
            let futs = {
                let mut map = accounts.borrow_mut();
                map.get_mut(&account).map(|st| {
                    let save = sent_box.and_then(|mb| st.backend.save(text.into_bytes(), mb, Some((Flag::SEEN, vec![]))).ok());
                    let answered = compose.replying_to.and_then(|(mb, h)| {
                        if let Some(env) = st.envelopes.get_mut(&h) {
                            env.set_flag(Flag::REPLIED, true);
                        }
                        st.backend.set_flags(h.into(), mb, vec![FlagOp::Set(Flag::REPLIED)]).ok()
                    });
                    (save, answered)
                })
            };
            let _ = events.send(Event::Sent { id: compose.id }).await;
            if let Some((save, answered)) = futs {
                if let Some(f) = save {
                    if let Err(e) = f.await {
                        let _ = events.send(Event::Error { account: account.clone(), text: format!("Sent, but not saved to Sent: {}", err_text(e)) }).await;
                    }
                }
                if let Some(f) = answered {
                    let _ = f.await;
                }
            }
        });
        Ok(())
    }

    fn backend_event(&self, id: String, ev: BackendEvent) {
        apply_backend_event(&self.accounts, &self.events, &id, ev);
    }
}

fn sort_key(u: Usage) -> u8 {
    match u {
        Usage::Inbox => 0,
        Usage::Flagged => 1,
        Usage::Important => 1,
        Usage::Drafts => 2,
        Usage::Sent => 3,
        Usage::Archive => 4,
        Usage::Junk => 5,
        Usage::Trash => 6,
        Usage::Normal => 7,
    }
}

fn apply_backend_event(accounts: &Shared, events: &async_channel::Sender<Event>, id: &str, ev: BackendEvent) {
    let refreshes = match ev {
        BackendEvent::Refresh(r) => vec![r],
        BackendEvent::RefreshBatch(v) => v,
        BackendEvent::Notice { description, .. } => {
            let _ = events.try_send(Event::Status(description));
            return;
        }
        BackendEvent::AccountStateChange { message } => {
            let _ = events.try_send(Event::Status(message.into_owned()));
            return;
        }
    };
    let mut map = accounts.borrow_mut();
    let Some(st) = map.get_mut(id) else { return };
    for r in refreshes {
        let mailbox = r.mailbox_hash;
        let change = match r.kind {
            RefreshEventKind::Create(env) => {
                let row = row_of(&env);
                // The IDLE watcher reports every message of a folder it syncs for the first
                // time as "created"; only mail unknown so far and dated after the connection
                // (10 min slack for clock skew) is really new.
                let known = st.envelopes.insert(env.hash(), *env).is_some();
                if known {
                    Change::Updated(row)
                } else {
                    let fresh = row.date >= st.connected_at - 600;
                    Change::Added { row, fresh }
                }
            }
            RefreshEventKind::Update(old, env) => {
                st.envelopes.remove(&old);
                let row = row_of(&env);
                st.envelopes.insert(env.hash(), *env);
                if old != row.hash {
                    let _ = events.try_send(Event::Changed { account: id.into(), mailbox, change: Change::Removed(old) });
                    Change::Added { row, fresh: false }
                } else {
                    Change::Updated(row)
                }
            }
            RefreshEventKind::NewFlags(h, (flags, _)) => match st.envelopes.get_mut(&h) {
                Some(env) => {
                    env.set_flags(flags);
                    Change::Updated(row_of(env))
                }
                None => continue,
            },
            RefreshEventKind::Remove(h) => {
                st.envelopes.remove(&h);
                Change::Removed(h)
            }
            RefreshEventKind::Rename(old, new) => match st.envelopes.remove(&old) {
                Some(mut env) => {
                    env.set_hash(new);
                    let row = row_of(&env);
                    st.envelopes.insert(new, env);
                    let _ = events.try_send(Event::Changed { account: id.into(), mailbox, change: Change::Removed(old) });
                    Change::Added { row, fresh: false }
                }
                None => continue,
            },
            RefreshEventKind::Rescan => Change::Rescan,
            RefreshEventKind::Failure(e) => {
                let _ = events.try_send(Event::Error { account: id.into(), text: err_text(e) });
                continue;
            }
            _ => continue,
        };
        let _ = events.try_send(Event::Changed { account: id.into(), mailbox, change });
    }
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
