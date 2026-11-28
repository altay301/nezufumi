//! Main window: toolbar, sidebar | message list | reader, status bar. Owns the engine
//! handle and routes engine events to the widgets.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use melib::MailboxHash;
use melib::email::{EnvelopeHash, Flag};

use crate::account_dialog::{AccountDialog, Outcome};
use crate::compose::Composer;
use crate::config::{self, Account};
use crate::engine::{self, Change, Command, Compose, Event, MailboxInfo, ReplyMode, Usage};
use crate::msglist::MessageList;
use crate::reader::Reader;
use crate::sidebar::{Key, Sidebar};
use crate::tray::{MailTray, TrayEvent};
use crate::util::{background, button};

pub const APP_ID: &str = "io.github.altay301.Nezufumi";

pub fn run() -> glib::ExitCode {
    let flags = if std::env::var_os("NEZUFUMI_NON_UNIQUE").is_some() { gio::ApplicationFlags::NON_UNIQUE } else { gio::ApplicationFlags::empty() };
    let app = gtk::Application::builder().application_id(APP_ID).flags(flags).build();
    app.connect_activate(build);
    app.run_with_args(&["nezufumi"])
}

fn load_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(include_str!("theme.css"));
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&display, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
}

fn build(gtk_app: &gtk::Application) {
    if let Some(w) = gtk_app.active_window() {
        w.present();
        return;
    }
    load_css();
    if let Some(display) = gdk::Display::default() {
        gtk::IconTheme::for_display(&display).add_search_path(concat!(env!("CARGO_MANIFEST_DIR"), "/data/icons"));
    }
    gtk::Window::set_default_icon_name(APP_ID);
    let window = gtk::ApplicationWindow::builder()
        .application(gtk_app)
        .title("Nezufumi")
        .default_width(1400)
        .default_height(860)
        .css_classes(["retro-window"])
        .build();
    let (engine, events) = engine::start();
    let app = App::new(gtk_app.clone(), window, engine);
    app.window.present();
    // Test hooks: NEZUFUMI_SCREENSHOT="out.png@3,other.png@5" renders the window to PNG.
    if let Ok(spec) = std::env::var("NEZUFUMI_SCREENSHOT") {
        schedule_screenshots(&app.window, &spec);
    }

    let a = app.clone();
    glib::spawn_future_local(async move {
        while let Ok(ev) = events.recv().await {
            a.on_event(ev);
        }
    });
    app.start_tray();

    let a = app.clone();
    background(config::load, move |r| match r {
        Ok(accounts) if accounts.is_empty() => {
            a.status.set_label("No accounts yet.");
            a.reader.show_note("Welcome! Add an e-mail account to start.");
            a.open_account_dialog(None);
        }
        Ok(accounts) => {
            for acc in accounts {
                a.add_account(acc);
            }
        }
        Err(e) => a.status.set_label(&format!("Cannot read accounts: {e}")),
    });
}

pub struct App {
    gtk_app: gtk::Application,
    window: gtk::ApplicationWindow,
    engine: engine::Handle,
    accounts: RefCell<Vec<Account>>,
    mailboxes: RefCell<HashMap<String, Vec<MailboxInfo>>>,
    current: RefCell<Option<Key>>,
    /// The message shown in the reader.
    open: RefCell<Option<(Key, EnvelopeHash)>>,
    loading: Cell<bool>,
    sidebar: Rc<Sidebar>,
    list: Rc<MessageList>,
    reader: Rc<Reader>,
    search: gtk::SearchEntry,
    status: gtk::Label,
    move_button: gtk::MenuButton,
    composers: RefCell<Vec<Rc<Composer>>>,
    next_id: Cell<u64>,
    dialog: RefCell<Option<Rc<AccountDialog>>>,
    /// Debounce for opening the selected message while arrowing through the list.
    open_timer: RefCell<Option<glib::SourceId>>,
    /// New mail waiting to be shown; a burst becomes one "N new messages" notification.
    new_mail: RefCell<Vec<(String, String)>>,
    tray: RefCell<Option<ksni::blocking::Handle<MailTray>>>,
    /// Keeps the app running while the window is hidden in the tray.
    hold: RefCell<Option<gio::ApplicationHoldGuard>>,
    told_about_tray: Cell<bool>,
    tray_unread: Cell<usize>,
}

impl App {
    fn new(gtk_app: gtk::Application, window: gtk::ApplicationWindow, engine: engine::Handle) -> Rc<Self> {
        let sidebar = Sidebar::new();
        let list = MessageList::new();
        let reader = Reader::new();
        let status = gtk::Label::builder().xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["retro-status"]).build();
        let search = gtk::SearchEntry::builder().placeholder_text("Filter · Enter searches the server").width_chars(28).css_classes(["retro", "retro-search"]).build();
        let move_button = gtk::MenuButton::builder().label("Move ▾").tooltip_text("Move to folder").css_classes(["retro"]).build();

        // Toolbar.
        let toolbar = gtk::Box::builder().spacing(6).margin_bottom(6).build();
        let tool = |label: &str, tip: &str, action: &str| {
            let b = button(label, tip);
            b.set_action_name(Some(action));
            toolbar.append(&b);
        };
        tool("✉ New", "New message (Ctrl+N)", "win.new");
        tool("↩ Reply", "Reply (Ctrl+R)", "win.reply");
        tool("↩↩ All", "Reply to all (Ctrl+Shift+R)", "win.reply-all");
        tool("➜ Forward", "Forward (Ctrl+L)", "win.forward");
        tool("🗑 Delete", "Delete (Del)", "win.delete");
        tool("● Read", "Toggle read / unread (Ctrl+U)", "win.toggle-read");
        tool("★ Star", "Toggle star (Ctrl+S)", "win.star");
        toolbar.append(&move_button);
        tool("⟳", "Check for new mail (F5)", "win.refresh");
        toolbar.append(&gtk::Box::builder().hexpand(true).build());
        toolbar.append(&search);

        let right = gtk::Paned::builder().orientation(gtk::Orientation::Horizontal).start_child(&list.widget).end_child(&reader.widget).position(620).shrink_start_child(false).shrink_end_child(false).build();
        let main = gtk::Paned::builder().orientation(gtk::Orientation::Horizontal).start_child(&sidebar.widget).end_child(&right).position(240).shrink_start_child(false).build();
        main.set_vexpand(true);

        let home = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).css_classes(["retro-home"]).build();
        home.append(&toolbar);
        home.append(&main);
        home.append(&status);
        window.set_child(Some(&home));

        let app = Rc::new(Self {
            gtk_app,
            window,
            engine,
            accounts: Default::default(),
            mailboxes: Default::default(),
            current: Default::default(),
            open: Default::default(),
            loading: Cell::new(false),
            sidebar,
            list,
            reader,
            search,
            status,
            move_button,
            composers: Default::default(),
            next_id: Cell::new(1),
            dialog: Default::default(),
            open_timer: Default::default(),
            new_mail: Default::default(),
            tray: Default::default(),
            hold: Default::default(),
            told_about_tray: Cell::new(false),
            tray_unread: Cell::new(0),
        });
        app.install_actions();
        app.wire();
        app.list.view.grab_focus();
        app
    }

    fn install_actions(self: &Rc<Self>) {
        let add = |name: &str, accels: &[&str], f: fn(&Rc<App>)| {
            let action = gio::SimpleAction::new(name, None);
            let weak = Rc::downgrade(self);
            action.connect_activate(move |_, _| {
                if let Some(app) = weak.upgrade() {
                    f(&app);
                }
            });
            self.window.add_action(&action);
            if !accels.is_empty() {
                self.gtk_app.set_accels_for_action(&format!("win.{name}"), accels);
            }
        };
        add("new", &["<Control>n"], |a| a.compose(Compose::default(), None));
        add("reply", &["<Control>r"], |a| a.reply(ReplyMode::Reply));
        add("reply-all", &["<Control><Shift>r"], |a| a.reply(ReplyMode::ReplyAll));
        add("forward", &["<Control>l"], |a| a.reply(ReplyMode::Forward));
        add("delete", &["Delete"], |a| a.delete_selected());
        add("toggle-read", &["<Control>u"], |a| a.toggle(Flag::SEEN));
        add("star", &["<Control>s"], |a| a.toggle(Flag::FLAGGED));
        add("refresh", &["F5"], |a| a.refresh());
        add("quit", &["<Control>q"], |a| a.quit());
        add("add-account", &[], |a| a.open_account_dialog(None));
        add("search", &["<Control>f"], |a| {
            a.search.grab_focus();
        });
    }

    fn wire(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.sidebar.add_account.connect_clicked(move |_| {
            if let Some(a) = weak.upgrade() {
                a.open_account_dialog(None);
            }
        });

        let weak = Rc::downgrade(self);
        self.list.selection.connect_selection_changed(move |_, _, _| {
            let Some(a) = weak.upgrade() else { return };
            a.update_actions();
            // Wait a moment so that arrowing quickly through the list does not fetch every message.
            if let Some(id) = a.open_timer.borrow_mut().take() {
                id.remove();
            }
            let w = Rc::downgrade(&a);
            let id = glib::timeout_add_local_once(std::time::Duration::from_millis(120), move || {
                if let Some(a) = w.upgrade() {
                    a.open_timer.borrow_mut().take();
                    a.open_selected();
                }
            });
            *a.open_timer.borrow_mut() = Some(id);
        });

        let weak = Rc::downgrade(self);
        self.search.connect_search_changed(move |e| {
            if let Some(a) = weak.upgrade() {
                a.list.set_text_filter(&e.text());
                if e.text().is_empty() {
                    a.list.set_hits(None);
                }
                a.show_counts();
            }
        });
        let weak = Rc::downgrade(self);
        self.search.connect_activate(move |e| {
            let Some(a) = weak.upgrade() else { return };
            let text = e.text().trim().to_string();
            let Some((account, mailbox)) = a.current.borrow().clone() else { return };
            if text.is_empty() {
                return;
            }
            a.status.set_label(&format!("Searching the server for “{text}”…"));
            a.engine.send(Command::Search { account, mailbox, text });
        });

        let weak = Rc::downgrade(self);
        self.move_button.set_create_popup_func(move |mb| {
            let Some(a) = weak.upgrade() else { return };
            mb.set_popover(Some(&a.move_popover()));
        });
        self.update_actions();
    }

    // ---- tray -----------------------------------------------------------------------------

    fn start_tray(self: &Rc<Self>) {
        if std::env::var_os("NEZUFUMI_NO_TRAY").is_some() {
            return;
        }
        let (tx, rx) = async_channel::unbounded();
        let Some(handle) = crate::tray::start(tx) else { return };
        *self.tray.borrow_mut() = Some(handle);
        *self.hold.borrow_mut() = Some(self.gtk_app.hold());

        // The close button hides the window; the tray menu's Quit (or Ctrl+Q) really quits.
        let weak = Rc::downgrade(self);
        self.window.connect_close_request(move |w| {
            let Some(a) = weak.upgrade() else { return glib::Propagation::Proceed };
            if a.tray.borrow().is_none() {
                return glib::Propagation::Proceed;
            }
            w.set_visible(false);
            if !a.told_about_tray.replace(true) {
                let n = gio::Notification::new("Nezufumi is still running");
                n.set_body(Some("It keeps checking for new mail in the system tray. Use Quit in the tray menu to close it."));
                a.gtk_app.send_notification(Some("tray-hint"), &n);
            }
            glib::Propagation::Stop
        });

        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Ok(ev) = rx.recv().await {
                let Some(a) = weak.upgrade() else { break };
                match ev {
                    TrayEvent::Show(token) => a.show_window(token),
                    TrayEvent::Compose(token) => {
                        a.show_window(token);
                        a.compose(Compose::default(), None);
                    }
                    TrayEvent::CheckMail => a.refresh(),
                    TrayEvent::Quit => a.quit(),
                }
            }
        });
    }

    fn show_window(&self, token: Option<String>) {
        if let Some(t) = token {
            self.window.set_startup_id(&t);
        }
        self.window.present();
    }

    fn quit(&self) {
        if let Some(t) = self.tray.borrow_mut().take() {
            let _ = t.shutdown();
        }
        self.hold.borrow_mut().take();
        self.gtk_app.quit();
    }

    /// Unread mail in the inboxes, for the tray tooltip and attention state.
    fn update_tray(&self) {
        let Some(tray) = self.tray.borrow().as_ref().map(|t| t.clone()) else { return };
        let current = self.current.borrow().clone();
        let current_unseen = self.list.counts().1;
        let unread: usize = self
            .mailboxes
            .borrow()
            .iter()
            .flat_map(|(acc, list)| list.iter().map(move |m| (acc, m)))
            .filter(|(_, m)| m.usage == Usage::Inbox)
            .map(|(acc, m)| if current.as_ref() == Some(&(acc.clone(), m.hash)) { current_unseen } else { m.unseen })
            .sum();
        // Only when it changed: every update is a D-Bus signal and a tray redraw.
        if self.tray_unread.replace(unread) != unread {
            tray.update(|t| t.unread = unread);
        }
    }

    fn move_popover(self: &Rc<Self>) -> gtk::Popover {
        let pop = gtk::Popover::new();
        let col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).build();
        let current = self.current.borrow().clone();
        if let Some((account, from)) = current {
            for m in self.mailboxes.borrow().get(&account).into_iter().flatten() {
                if m.hash == from || !crate::sidebar::selectable(m) {
                    continue;
                }
                let b = gtk::Button::builder().label(crate::sidebar::display_name(m)).css_classes(["retro-place"]).build();
                let (weak, pop2, to, account) = (Rc::downgrade(self), pop.clone(), m.hash, account.clone());
                b.connect_clicked(move |_| {
                    pop2.popdown();
                    if let Some(a) = weak.upgrade() {
                        a.move_selected(&account, from, to);
                    }
                });
                col.append(&b);
            }
        }
        let scroller = gtk::ScrolledWindow::builder().child(&col).propagate_natural_height(true).max_content_height(500).hscrollbar_policy(gtk::PolicyType::Never).build();
        pop.set_child(Some(&scroller));
        pop
    }

    fn update_actions(&self) {
        let sel = self.list.selected();
        let one = sel.len() == 1;
        let any = !sel.is_empty();
        let has_account = !self.accounts.borrow().is_empty();
        for (name, on) in [
            ("new", has_account),
            ("reply", one),
            ("reply-all", one),
            ("forward", one),
            ("delete", any),
            ("toggle-read", any),
            ("star", any),
            ("refresh", self.current.borrow().is_some()),
        ] {
            if let Some(a) = self.window.lookup_action(name).and_downcast::<gio::SimpleAction>() {
                a.set_enabled(on);
            }
        }
        self.move_button.set_sensitive(any);
    }

    // ---- accounts -----------------------------------------------------------------------

    fn add_account(self: &Rc<Self>, acc: Account) {
        let weak = Rc::downgrade(self);
        let id = acc.id.clone();
        self.sidebar.ensure_account(&acc.id, &acc.name, move || {
            if let Some(a) = weak.upgrade() {
                let acc = a.accounts.borrow().iter().find(|x| x.id == id).cloned();
                a.open_account_dialog(acc);
            }
        });
        self.sidebar.set_account_note(&acc.id, "Connecting…");
        {
            let mut accounts = self.accounts.borrow_mut();
            accounts.retain(|x| x.id != acc.id);
            accounts.push(acc.clone());
        }
        self.engine.send(Command::Connect(acc));
        self.update_actions();
    }

    fn open_account_dialog(self: &Rc<Self>, existing: Option<Account>) {
        let taken: Vec<String> = self.accounts.borrow().iter().map(|a| a.id.clone()).collect();
        let (w1, w2) = (Rc::downgrade(self), Rc::downgrade(self));
        let dialog = AccountDialog::open(
            &self.window,
            existing,
            taken,
            move |acc| {
                if let Some(a) = w1.upgrade() {
                    a.engine.send(Command::Test(acc));
                }
            },
            move |outcome| {
                let Some(a) = w2.upgrade() else { return };
                match outcome {
                    Outcome::Saved(acc) => {
                        if a.current.borrow().as_ref().is_some_and(|(id, _)| *id == acc.id) {
                            a.leave_folder();
                        }
                        a.add_account(acc);
                    }
                    Outcome::Removed(id) => {
                        a.accounts.borrow_mut().retain(|x| x.id != id);
                        a.mailboxes.borrow_mut().remove(&id);
                        a.sidebar.remove_account(&id);
                        if a.current.borrow().as_ref().is_some_and(|(c, _)| *c == id) {
                            a.leave_folder();
                        }
                        a.engine.send(Command::Remove(id.clone()));
                        background(move || crate::secret::clear(&id), |_| {});
                    }
                }
                a.save_accounts();
                a.update_actions();
            },
        );
        *self.dialog.borrow_mut() = Some(dialog);
    }

    fn save_accounts(&self) {
        let accounts = self.accounts.borrow().clone();
        let status = self.status.clone();
        background(move || config::save(&accounts), move |r| {
            if let Err(e) = r {
                status.set_label(&format!("Cannot save accounts: {e}"));
            }
        });
    }

    fn account(&self, id: &str) -> Option<Account> {
        self.accounts.borrow().iter().find(|a| a.id == id).cloned()
    }

    // ---- folders and messages -------------------------------------------------------------

    fn mailbox(&self, key: &Key) -> Option<MailboxInfo> {
        self.mailboxes.borrow().get(&key.0)?.iter().find(|m| m.hash == key.1).cloned()
    }

    fn pick_folder(self: &Rc<Self>, key: Key) {
        if self.current.borrow().as_ref() == Some(&key) {
            return;
        }
        let usage = self.mailbox(&key).map(|m| m.usage).unwrap_or(Usage::Normal);
        let show_to = matches!(usage, Usage::Sent | Usage::Drafts);
        self.search.set_text("");
        self.list.clear("Loading…", show_to);
        self.reader.show_note("No message selected.");
        *self.open.borrow_mut() = None;
        *self.current.borrow_mut() = Some(key.clone());
        self.loading.set(true);
        self.engine.send(Command::Fetch { account: key.0.clone(), mailbox: key.1 });
        self.show_counts();
        self.update_actions();
    }

    fn leave_folder(&self) {
        *self.current.borrow_mut() = None;
        *self.open.borrow_mut() = None;
        self.list.clear("Choose a folder.", false);
        self.reader.show_note("No message selected.");
    }

    fn show_counts(&self) {
        let Some(key) = self.current.borrow().clone() else { return };
        let (total, unseen) = self.list.counts();
        self.sidebar.set_unseen(&key, unseen);
        let account = self.account(&key.0).map(|a| a.name).unwrap_or_default();
        let folder = self.mailbox(&key).map(|m| crate::sidebar::display_name(&m)).unwrap_or_default();
        let shown = self.list.shown() as usize;
        let filter = if shown != total { format!(" · {shown} shown") } else { String::new() };
        let loading = if self.loading.get() { " · loading…" } else { "" };
        self.status.set_label(&format!("{account} · {folder} · {total} messages, {unseen} unread{filter}{loading}"));
        self.update_tray();
    }

    fn open_selected(self: &Rc<Self>) {
        let sel = self.list.selected();
        let Some(key) = self.current.borrow().clone() else { return };
        if sel.len() != 1 {
            if sel.len() > 1 {
                self.reader.show_note(&format!("{} messages selected.", sel.len()));
            }
            return;
        }
        let row = &sel[0];
        if self.open.borrow().as_ref() == Some(&(key.clone(), row.hash)) {
            return;
        }
        *self.open.borrow_mut() = Some((key.clone(), row.hash));
        self.engine.send(Command::Open { account: key.0.clone(), hash: row.hash });
        if !row.seen {
            self.engine.send(Command::SetFlags { account: key.0, mailbox: key.1, hashes: vec![row.hash], flag: Flag::SEEN, value: true });
        }
    }

    fn toggle(&self, flag: Flag) {
        let Some((account, mailbox)) = self.current.borrow().clone() else { return };
        let sel = self.list.selected();
        if sel.is_empty() {
            return;
        }
        // All on → turn off; otherwise turn on.
        let all_on = sel.iter().all(|r| if flag == Flag::SEEN { r.seen } else { r.flagged });
        let hashes = sel.iter().map(|r| r.hash).collect();
        self.engine.send(Command::SetFlags { account, mailbox, hashes, flag, value: !all_on });
    }

    fn delete_selected(self: &Rc<Self>) {
        let Some((account, mailbox)) = self.current.borrow().clone() else { return };
        let sel = self.list.selected();
        if sel.is_empty() {
            return;
        }
        let pos = self.list.first_selected_position().unwrap_or(0);
        let hashes: Vec<EnvelopeHash> = sel.iter().map(|r| r.hash).collect();
        let in_trash = self.mailbox(&(account.clone(), mailbox)).is_some_and(|m| m.usage == Usage::Trash);
        let has_trash = self.mailboxes.borrow().get(&account).is_some_and(|l| l.iter().any(|m| m.usage == Usage::Trash));
        let go = {
            let weak = Rc::downgrade(self);
            move || {
                if let Some(a) = weak.upgrade() {
                    a.engine.send(Command::Delete { account: account.clone(), mailbox, hashes: hashes.clone() });
                    a.list.select_position(pos);
                }
            }
        };
        if in_trash || !has_trash {
            let alert = gtk::AlertDialog::builder()
                .message(format!("Delete {} message(s) for good?", sel.len()))
                .detail("This cannot be undone.")
                .buttons(["Cancel", "Delete"])
                .cancel_button(0)
                .default_button(0)
                .build();
            alert.choose(Some(&self.window), None::<&gio::Cancellable>, move |r| {
                if r == Ok(1) {
                    go();
                }
            });
        } else {
            go();
        }
    }

    fn move_selected(self: &Rc<Self>, account: &str, from: MailboxHash, to: MailboxHash) {
        let hashes: Vec<EnvelopeHash> = self.list.selected().iter().map(|r| r.hash).collect();
        if hashes.is_empty() {
            return;
        }
        let pos = self.list.first_selected_position().unwrap_or(0);
        self.engine.send(Command::Move { account: account.to_string(), from, to, hashes });
        self.list.select_position(pos);
    }

    fn refresh(&self) {
        if let Some((account, mailbox)) = self.current.borrow().clone() {
            self.status.set_label("Checking for new mail…");
            self.engine.send(Command::Refresh { account, mailbox });
        }
    }

    // ---- compose ----------------------------------------------------------------------------

    fn reply(&self, mode: ReplyMode) {
        let Some((account, _)) = self.current.borrow().clone() else { return };
        let sel = self.list.selected();
        let [row] = sel.as_slice() else { return };
        self.engine.send(Command::Template { account, hash: row.hash, mode });
    }

    /// Opens a compose window for the current account (or the first one).
    fn compose(self: &Rc<Self>, mut base: Compose, account: Option<String>) {
        let id = account.or_else(|| self.current.borrow().as_ref().map(|k| k.0.clone())).or_else(|| self.accounts.borrow().first().map(|a| a.id.clone()));
        let Some(acc) = id.and_then(|id| self.account(&id)) else { return };
        base.id = self.next_id.get();
        self.next_id.set(base.id + 1);
        let weak = Rc::downgrade(self);
        let account_id = acc.id.clone();
        let composer = Composer::open(&self.window, base.id, &acc, base, move |_c, compose| {
            if let Some(a) = weak.upgrade() {
                a.engine.send(Command::Send { account: account_id.clone(), compose: Box::new(compose) });
            }
        });
        let weak = Rc::downgrade(self);
        let cid = composer.id;
        composer.window.connect_close_request(move |_| {
            if let Some(a) = weak.upgrade() {
                a.composers.borrow_mut().retain(|c| c.id != cid);
            }
            glib::Propagation::Proceed
        });
        self.composers.borrow_mut().push(composer);
    }

    fn save_attachment(self: &Rc<Self>, info: engine::AttachmentInfo) {
        let Some((key, hash)) = self.open.borrow().clone() else { return };
        let dialog = gtk::FileDialog::builder().title("Save attachment").initial_name(&info.name).modal(true).build();
        let engine = self.engine.clone();
        dialog.save(Some(&self.window), None::<&gio::Cancellable>, move |r| {
            if let Ok(path) = r.map(|f| f.path()) {
                if let Some(path) = path {
                    engine.send(Command::SaveAttachment { account: key.0, hash, index: info.index, path });
                }
            }
        });
    }

    // ---- engine events ----------------------------------------------------------------------

    fn is_current(&self, account: &str, mailbox: MailboxHash) -> bool {
        self.current.borrow().as_ref().is_some_and(|(a, m)| a == account && *m == mailbox)
    }

    fn on_event(self: &Rc<Self>, ev: Event) {
        match ev {
            Event::Mailboxes { account, list } => {
                let first_inbox = self.current.borrow().is_none().then(|| list.iter().find(|m| m.usage == Usage::Inbox).map(|m| m.hash)).flatten();
                let weak = Rc::downgrade(self);
                self.sidebar.set_folders(&account, &list, move |key| {
                    if let Some(a) = weak.upgrade() {
                        a.pick_folder(key);
                    }
                });
                self.mailboxes.borrow_mut().insert(account.clone(), list);
                if let Some(inbox) = first_inbox {
                    let key = (account, inbox);
                    self.sidebar.select(&key);
                }
                self.update_actions();
            }
            Event::Envelopes { account, mailbox, rows, done } => {
                if !self.is_current(&account, mailbox) {
                    return;
                }
                self.list.add(rows);
                if done {
                    self.loading.set(false);
                    self.list.finish_loading();
                    if std::env::var_os("NEZUFUMI_SELECT_FIRST").is_some() && self.list.first_selected_position().is_none() {
                        self.list.select_position(0);
                        // NEZUFUMI_ACTION=reply|forward|add-account… runs that action a moment later.
                        if let Ok(action) = std::env::var("NEZUFUMI_ACTION") {
                            let w = self.window.clone();
                            glib::timeout_add_local_once(std::time::Duration::from_millis(600), move || {
                                let name = if action.contains('.') { action.clone() } else { format!("win.{action}") };
                                WidgetExt::activate_action(&w, &name, None).ok();
                            });
                        }
                    }
                }
                self.show_counts();
            }
            Event::Message { account, view } => {
                let still = self.open.borrow().as_ref().is_some_and(|((a, _), h)| *a == account && *h == view.hash);
                if still {
                    let weak = Rc::downgrade(self);
                    self.reader.show(&view, move |info| {
                        if let Some(a) = weak.upgrade() {
                            a.save_attachment(info);
                        }
                    });
                }
            }
            Event::Changed { account, mailbox, change } => {
                if !self.is_current(&account, mailbox) {
                    if let Change::Added { row, fresh: true } = &change {
                        self.notify_new(&account, mailbox, row);
                    }
                    return;
                }
                match change {
                    Change::Added { row, fresh } => {
                        if fresh {
                            self.notify_new(&account, mailbox, &row);
                        }
                        self.list.add(vec![row]);
                    }
                    Change::Updated(row) => self.list.update(row),
                    Change::Removed(h) => {
                        self.list.remove(h);
                        if self.open.borrow().as_ref().is_some_and(|(_, oh)| *oh == h) {
                            *self.open.borrow_mut() = None;
                            self.reader.show_note("No message selected.");
                        }
                    }
                    Change::Rescan => {
                        let key = (account, mailbox);
                        *self.current.borrow_mut() = None;
                        self.pick_folder(key);
                    }
                }
                self.show_counts();
                self.update_actions();
            }
            Event::SearchResult { account, mailbox, hashes } => {
                if self.is_current(&account, mailbox) && !self.search.text().is_empty() {
                    // The server matched on full text; drop the local subject filter.
                    self.list.set_text_filter("");
                    let n = hashes.len();
                    self.list.set_hits(Some(hashes));
                    self.show_counts();
                    self.status.set_label(&format!("{n} messages match on the server. Clear the search box to see all."));
                }
            }
            Event::Template { account, mut compose } => {
                if let Some((key, hash)) = self.open.borrow().clone() {
                    if key.0 == account && compose.forward_of.is_none() {
                        compose.replying_to = Some((key.1, hash));
                    }
                }
                self.compose(compose, Some(account));
            }
            Event::Sent { id } => {
                let c = self.composers.borrow().iter().find(|c| c.id == id).cloned();
                if let Some(c) = c {
                    c.window.close();
                }
                self.status.set_label("Message sent.");
            }
            Event::SendFailed { id, error } => {
                let c = self.composers.borrow().iter().find(|c| c.id == id).cloned();
                match c {
                    Some(c) => c.failed(&error),
                    None => self.status.set_label(&format!("Not sent: {error}")),
                }
            }
            Event::Saved { path } => self.status.set_label(&format!("Saved {}", path.display())),
            Event::TestResult(r) => {
                if let Some(d) = self.dialog.borrow().as_ref() {
                    d.test_result(r);
                }
            }
            Event::Error { account, text } => {
                eprintln!("[{account}] {text}");
                let name = self.account(&account).map(|a| a.name).unwrap_or(account.clone());
                if !self.mailboxes.borrow().contains_key(&account) {
                    self.sidebar.set_account_note(&account, "Not connected (⚙ to fix)");
                }
                if self.loading.get() && self.current.borrow().as_ref().is_some_and(|(a, _)| *a == account) {
                    self.loading.set(false);
                    self.list.finish_loading();
                }
                self.status.set_label(&format!("{name}: {text}"));
            }
            Event::Status(text) => self.status.set_label(&text),
        }
    }

    fn notify_new(self: &Rc<Self>, account: &str, mailbox: MailboxHash, row: &engine::Row) {
        let inbox = self.mailbox(&(account.to_string(), mailbox)).is_some_and(|m| m.usage == Usage::Inbox);
        if !inbox || row.seen {
            return;
        }
        if !self.is_current(account, mailbox) {
            // Rough count for folders not on screen.
            let key = (account.to_string(), mailbox);
            let mut mb = self.mailboxes.borrow_mut();
            if let Some(m) = mb.get_mut(account).and_then(|l| l.iter_mut().find(|m| m.hash == mailbox)) {
                m.unseen += 1;
                self.sidebar.set_unseen(&key, m.unseen);
            }
            drop(mb);
            self.update_tray();
        }
        if self.window.is_active() {
            return;
        }
        let mut queue = self.new_mail.borrow_mut();
        queue.push((row.from.clone(), row.subject.clone()));
        if queue.len() > 1 {
            return; // the timer below is already running
        }
        drop(queue);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_secs(2), move || {
            if let Some(a) = weak.upgrade() {
                a.flush_new_mail();
            }
        });
    }

    fn flush_new_mail(&self) {
        let queue = std::mem::take(&mut *self.new_mail.borrow_mut());
        let n = match queue.as_slice() {
            [] => return,
            [(from, subject)] => {
                let n = gio::Notification::new(&format!("New mail from {from}"));
                n.set_body(Some(subject));
                n
            }
            many => {
                let n = gio::Notification::new(&format!("{} new messages", many.len()));
                let body: Vec<String> = many.iter().take(3).map(|(f, s)| format!("{f}: {s}")).collect();
                n.set_body(Some(&body.join("\n")));
                n
            }
        };
        self.gtk_app.send_notification(Some("new-mail"), &n);
    }
}

fn schedule_screenshots(window: &gtk::ApplicationWindow, spec: &str) {
    for item in spec.split(',') {
        let Some((path, secs)) = item.rsplit_once('@') else { continue };
        let (Ok(secs), path) = (secs.parse::<f64>(), path.to_string()) else { continue };
        let main = window.clone();
        glib::timeout_add_local_once(std::time::Duration::from_secs_f64(secs), move || {
            // The main window as `path`, other open windows as `path` with -1, -2… before ".png".
            let mut windows: Vec<gtk::Window> = vec![main.clone().upcast()];
            for w in gtk::Window::list_toplevels() {
                if let Ok(w) = w.downcast::<gtk::Window>() {
                    if w != *main.upcast_ref::<gtk::Window>() && w.is_visible() {
                        windows.push(w);
                    }
                }
            }
            for (i, w) in windows.iter().enumerate() {
                let out = if i == 0 { path.clone() } else { path.replace(".png", &format!("-{i}.png")) };
                let paintable = gtk::WidgetPaintable::new(Some(w));
                let snapshot = gtk::Snapshot::new();
                paintable.snapshot(&snapshot, w.width() as f64, w.height() as f64);
                match (snapshot.to_node(), NativeExt::renderer(w)) {
                    (Some(node), Some(r)) => match r.render_texture(&node, None).save_to_png(&out) {
                        Ok(()) => eprintln!("[screenshot] {out}"),
                        Err(e) => eprintln!("[screenshot] {out}: {e}"),
                    },
                    _ => eprintln!("[screenshot] nothing to render"),
                }
            }
        });
    }
}
