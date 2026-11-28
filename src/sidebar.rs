//! Accounts and their folders, as "Places"-style toggle buttons (Nezuyomi's sidebar look).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gtk::prelude::*;
use melib::MailboxHash;

use crate::engine::{MailboxInfo, Usage};

pub type Key = (String, MailboxHash);

struct FolderButton {
    button: gtk::ToggleButton,
    count: gtk::Label,
}

pub struct Sidebar {
    pub widget: gtk::Box,
    list: gtk::Box,
    /// Never shown; keeps the group alive so that every folder button is exclusive.
    group: gtk::ToggleButton,
    buttons: RefCell<HashMap<Key, FolderButton>>,
    sections: RefCell<HashMap<String, gtk::Box>>,
    pub add_account: gtk::Button,
}

fn icon(u: Usage) -> &'static str {
    match u {
        Usage::Inbox => "📥",
        Usage::Sent => "📤",
        Usage::Drafts => "📝",
        Usage::Trash => "🗑",
        Usage::Junk => "⚠",
        Usage::Archive => "🗄",
        Usage::Flagged => "★",
        Usage::Important => "❗",
        Usage::Normal => "📁",
    }
}

/// Gmail's "[Gmail]" parent can't be opened; it is only a heading for its children.
pub fn selectable(m: &MailboxInfo) -> bool {
    !matches!(m.path.as_str(), "[Gmail]" | "[Google Mail]")
}

fn depth(m: &MailboxInfo, all: &[MailboxInfo]) -> usize {
    let mut d = 0;
    let mut seen = vec![m.hash];
    let mut p = m.parent;
    while let Some(h) = p {
        // melib can report a folder as its own parent; a loop means "no deeper".
        if seen.contains(&h) {
            break;
        }
        seen.push(h);
        let Some(x) = all.iter().find(|x| x.hash == h) else { break };
        // The inbox that is also the root (Maildir, some servers) is not an indent level.
        if selectable(x) && !(x.usage == Usage::Inbox && x.parent.is_none()) {
            d += 1;
        }
        p = x.parent;
    }
    d.min(6)
}

impl Sidebar {
    pub fn new() -> Rc<Self> {
        let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).build();
        let scroller = gtk::ScrolledWindow::builder().child(&list).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
        let add_account = gtk::Button::builder().label("+ Add account").css_classes(["retro", "retro-small"]).build();
        let widget = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["retro-sidebar"]).build();
        widget.append(&scroller);
        widget.append(&add_account);
        Rc::new(Self {
            widget,
            list,
            group: gtk::ToggleButton::new(),
            buttons: Default::default(),
            sections: Default::default(),
            add_account,
        })
    }

    /// Adds (or keeps) the heading for an account; `on_edit` opens its settings.
    pub fn ensure_account(&self, id: &str, name: &str, on_edit: impl Fn() + 'static) {
        let mut sections = self.sections.borrow_mut();
        if let Some(section) = sections.get(id) {
            if let Some(head) = section.first_child().and_downcast::<gtk::Box>() {
                if let Some(l) = head.first_child().and_downcast::<gtk::Label>() {
                    l.set_label(name);
                }
            }
            return;
        }
        let section = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).build();
        let head = gtk::Box::builder().spacing(4).build();
        head.append(&gtk::Label::builder().label(name).xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["retro-heading"]).build());
        let edit = gtk::Button::builder().label("⚙").tooltip_text("Account settings").css_classes(["retro", "retro-small"]).build();
        edit.connect_clicked(move |_| on_edit());
        head.append(&edit);
        section.append(&head);
        section.append(&gtk::Label::builder().label("Connecting…").xalign(0.0).css_classes(["retro-note"]).build());
        self.list.append(&section);
        sections.insert(id.to_string(), section);
    }

    pub fn set_account_note(&self, id: &str, note: &str) {
        if let Some(section) = self.sections.borrow().get(id) {
            if let Some(l) = section.first_child().and_then(|h| h.next_sibling()).and_downcast::<gtk::Label>() {
                l.set_label(note);
                l.set_visible(!note.is_empty());
            }
        }
    }

    pub fn remove_account(&self, id: &str) {
        if let Some(section) = self.sections.borrow_mut().remove(id) {
            self.list.remove(&section);
        }
        self.buttons.borrow_mut().retain(|(a, _), _| a != id);
    }

    pub fn set_folders(&self, id: &str, folders: &[MailboxInfo], on_pick: impl Fn(Key) + Clone + 'static) {
        let sections = self.sections.borrow();
        let Some(section) = sections.get(id) else { return };
        // Keep the heading and the note, rebuild the rest.
        while let Some(c) = section.first_child().and_then(|h| h.next_sibling()).and_then(|n| n.next_sibling()) {
            section.remove(&c);
        }
        let mut buttons = self.buttons.borrow_mut();
        buttons.retain(|(a, _), _| a != id);
        for m in folders.iter().filter(|m| selectable(m)) {
            let row = gtk::Box::builder().spacing(6).hexpand(true).halign(gtk::Align::Fill).margin_start((depth(m, folders) * 14) as i32).build();
            row.append(&gtk::Label::builder().label(icon(m.usage)).build());
            let name = display_name(m);
            row.append(&gtk::Label::builder().label(&name).xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).build());
            let count = gtk::Label::builder().css_classes(["folder-count"]).build();
            row.append(&count);
            let button = gtk::ToggleButton::builder().child(&row).css_classes(["retro-place"]).group(&self.group).build();
            let key: Key = (id.to_string(), m.hash);
            let cb = on_pick.clone();
            let k = key.clone();
            button.connect_toggled(move |b| {
                if b.is_active() {
                    cb(k.clone());
                }
            });
            section.append(&button);
            let fb = FolderButton { button, count };
            set_count_label(&fb.count, m.unseen);
            buttons.insert(key, fb);
        }
        drop(buttons);
        self.set_account_note(id, "");
    }

    pub fn set_unseen(&self, key: &Key, unseen: usize) {
        if let Some(b) = self.buttons.borrow().get(key) {
            set_count_label(&b.count, unseen);
        }
    }

    pub fn select(&self, key: &Key) {
        if let Some(b) = self.buttons.borrow().get(key) {
            b.button.set_active(true);
        }
    }
}

fn set_count_label(l: &gtk::Label, n: usize) {
    l.set_label(&if n > 0 { n.to_string() } else { String::new() });
}

/// Folder name as shown. Special folders get the same English name on every server and in
/// every account language (Gmail names them in the account's language); others keep theirs.
pub fn display_name(m: &MailboxInfo) -> String {
    let gmail = m.path.starts_with("[Gmail]/") || m.path.starts_with("[Google Mail]/");
    match m.usage {
        Usage::Inbox => "Inbox",
        Usage::Sent => "Sent",
        Usage::Drafts => "Drafts",
        Usage::Trash => "Trash",
        Usage::Junk => "Spam",
        Usage::Archive if gmail => "All Mail",
        Usage::Archive => "Archive",
        Usage::Flagged if gmail => "Starred",
        Usage::Flagged => "Flagged",
        Usage::Important => "Important",
        Usage::Normal => return m.name.clone(),
    }
    .to_string()
}
