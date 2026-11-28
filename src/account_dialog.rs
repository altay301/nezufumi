//! Add / edit an account. The password goes straight to the keyring; it is never written to
//! the config file.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;

use crate::config::{Account, Kind, PRESETS, Security};
use crate::util::{background, button, label, title_strip};

pub enum Outcome {
    /// Saved (the password, if typed, is already in the keyring).
    Saved(Account),
    Removed(String),
}

pub struct AccountDialog {
    pub window: gtk::Window,
    existing: Option<Account>,
    /// Id for a new account (chosen once so the keyring entry stays the same across tests).
    new_id: String,
    preset: gtk::DropDown,
    note: gtk::Label,
    name: gtk::Entry,
    display_name: gtk::Entry,
    email: gtk::Entry,
    username: gtk::Entry,
    password: gtk::PasswordEntry,
    imap_host: gtk::Entry,
    imap_port: gtk::SpinButton,
    imap_sec: gtk::DropDown,
    smtp_host: gtk::Entry,
    smtp_port: gtk::SpinButton,
    smtp_sec: gtk::DropDown,
    signature: gtk::TextView,
    status: gtk::Label,
    test: gtk::Button,
    save: gtk::Button,
    /// The password typed for this dialog is already in the keyring.
    stored: Cell<bool>,
}

fn entry(text: &str, placeholder: &str) -> gtk::Entry {
    gtk::Entry::builder().text(text).placeholder_text(placeholder).hexpand(true).css_classes(["retro"]).build()
}

fn port(v: u16) -> gtk::SpinButton {
    let s = gtk::SpinButton::with_range(1.0, 65535.0, 1.0);
    s.set_value(v as f64);
    s.add_css_class("retro");
    s
}

fn security_drop(v: Security) -> gtk::DropDown {
    let labels: Vec<&str> = Security::ALL.iter().map(|s| s.label()).collect();
    let d = gtk::DropDown::from_strings(&labels);
    d.set_selected(Security::ALL.iter().position(|s| *s == v).unwrap_or(0) as u32);
    d.add_css_class("retro");
    d
}

impl AccountDialog {
    pub fn open(
        parent: &impl IsA<gtk::Window>,
        existing: Option<Account>,
        taken_ids: Vec<String>,
        on_test: impl Fn(Account) + 'static,
        on_done: impl Fn(Outcome) + 'static,
    ) -> Rc<Self> {
        let a = existing.clone().unwrap_or_else(|| {
            let p = &PRESETS[0];
            Account {
                name: p.name.into(),
                imap_host: p.imap.0.into(),
                imap_port: p.imap.1,
                imap_security: p.imap.2,
                smtp_host: p.smtp.0.into(),
                smtp_port: p.smtp.1,
                smtp_security: p.smtp.2,
                ..Default::default()
            }
        });
        let window = gtk::Window::builder()
            .title(if existing.is_some() { "Account settings" } else { "Add account" })
            .transient_for(parent)
            .modal(true)
            .default_width(640)
            .css_classes(["retro-window"])
            .build();

        let names: Vec<&str> = PRESETS.iter().map(|p| p.name).collect();
        let preset = gtk::DropDown::from_strings(&names);
        preset.add_css_class("retro");
        let preset_idx = PRESETS
            .iter()
            .position(|p| existing.as_ref().is_some_and(|e| e.imap_host == p.imap.0) || (existing.is_none() && p.name == "Gmail"))
            .unwrap_or(PRESETS.len() - 1);
        preset.set_selected(preset_idx as u32);
        let note = gtk::Label::builder().label(PRESETS[preset_idx].note).xalign(0.0).wrap(true).css_classes(["retro-note"]).build();

        let name = entry(&a.name, "Gmail, Work…");
        let display_name = entry(&a.display_name, "Your Name");
        let email = entry(&a.email, "you@example.com");
        let username = entry(&a.username, "same as e-mail");
        let password = gtk::PasswordEntry::builder().show_peek_icon(true).hexpand(true).css_classes(["retro"]).build();
        password.set_placeholder_text(Some(if existing.is_some() { "unchanged" } else { "app password" }));
        let imap_host = entry(&a.imap_host, "imap.example.com");
        let imap_port = port(a.imap_port.max(1));
        let imap_sec = security_drop(a.imap_security);
        let smtp_host = entry(&a.smtp_host, "smtp.example.com");
        let smtp_port = port(a.smtp_port.max(1));
        let smtp_sec = security_drop(a.smtp_security);
        let signature = gtk::TextView::builder().wrap_mode(gtk::WrapMode::WordChar).css_classes(["retro-text"]).height_request(70).build();
        signature.buffer().set_text(&a.signature);

        let grid = gtk::Grid::builder().column_spacing(10).row_spacing(6).build();
        let mut r = 0;
        let mut row = |k: &str, w: &gtk::Widget| {
            grid.attach(&label(k, &["field-label"]), 0, r, 1, 1);
            grid.attach(w, 1, r, 1, 1);
            r += 1;
        };
        row("Provider", preset.upcast_ref());
        grid.attach(&note, 1, r, 1, 1);
        r += 1;
        let mut row = |k: &str, w: &gtk::Widget| {
            grid.attach(&label(k, &["field-label"]), 0, r, 1, 1);
            grid.attach(w, 1, r, 1, 1);
            r += 1;
        };
        row("Account name", name.upcast_ref());
        row("Your name", display_name.upcast_ref());
        row("E-mail", email.upcast_ref());
        row("Login", username.upcast_ref());
        row("Password", password.upcast_ref());
        let server = |host: &gtk::Entry, port: &gtk::SpinButton, sec: &gtk::DropDown| {
            let b = gtk::Box::builder().spacing(6).build();
            b.append(host);
            b.append(port);
            b.append(sec);
            b
        };
        row("Incoming (IMAP)", server(&imap_host, &imap_port, &imap_sec).upcast_ref());
        row("Outgoing (SMTP)", server(&smtp_host, &smtp_port, &smtp_sec).upcast_ref());
        let sig_frame = gtk::ScrolledWindow::builder().child(&signature).min_content_height(70).css_classes(["retro-well"]).build();
        row("Signature", sig_frame.upcast_ref());

        let status = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["retro-note"]).build();
        let test = button("Test connection", "Log in and list folders");
        let save = button("Save", "Save and connect");
        save.add_css_class("retro-default");
        let cancel = button("Cancel", "");
        let remove = existing.is_some().then(|| button("Remove account", "Forget this account and its password"));
        let actions = gtk::Box::builder().spacing(8).build();
        if let Some(r) = &remove {
            actions.append(r);
        }
        actions.append(&gtk::Box::builder().hexpand(true).build());
        actions.append(&test);
        actions.append(&cancel);
        actions.append(&save);
        let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["retro-body"]).build();
        body.append(&grid);
        body.append(&status);
        body.append(&actions);
        let outer = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        outer.append(&title_strip(if existing.is_some() { "Account settings" } else { "Add account" }));
        outer.append(&body);
        window.set_child(Some(&outer));

        let new_id = if a.id.is_empty() { crate::config::slug(&a.name, &taken_ids) } else { a.id.clone() };
        let me = Rc::new(Self {
            window,
            existing,
            new_id,
            preset,
            note,
            name,
            display_name,
            email,
            username,
            password,
            imap_host,
            imap_port,
            imap_sec,
            smtp_host,
            smtp_port,
            smtp_sec,
            signature,
            status,
            test,
            save,
            stored: Cell::new(false),
        });
        let on_done: Rc<dyn Fn(Outcome)> = Rc::new(on_done);

        if let Some(remove) = remove {
            let weak = Rc::downgrade(&me);
            let od = on_done.clone();
            remove.connect_clicked(move |_| {
                let Some(me) = weak.upgrade() else { return };
                let alert = gtk::AlertDialog::builder()
                    .message("Remove this account?")
                    .detail("Mail on the server is not touched. The saved password is deleted from the keyring.")
                    .buttons(["Cancel", "Remove"])
                    .cancel_button(0)
                    .default_button(0)
                    .build();
                let (weak, od) = (Rc::downgrade(&me), od.clone());
                alert.choose(Some(&me.window), None::<&gtk::gio::Cancellable>, move |r| {
                    let Some(me) = weak.upgrade() else { return };
                    if r == Ok(1) {
                        od(Outcome::Removed(me.new_id.clone()));
                        me.window.close();
                    }
                });
            });
        }
        {
            let weak = Rc::downgrade(&me);
            me.preset.connect_selected_notify(move |d| {
                let Some(me) = weak.upgrade() else { return };
                let p = &PRESETS[(d.selected() as usize).min(PRESETS.len() - 1)];
                me.note.set_label(p.note);
                me.imap_host.set_text(p.imap.0);
                me.imap_port.set_value(p.imap.1 as f64);
                me.imap_sec.set_selected(Security::ALL.iter().position(|s| *s == p.imap.2).unwrap_or(0) as u32);
                me.smtp_host.set_text(p.smtp.0);
                me.smtp_port.set_value(p.smtp.1 as f64);
                me.smtp_sec.set_selected(Security::ALL.iter().position(|s| *s == p.smtp.2).unwrap_or(0) as u32);
                let names: Vec<&str> = PRESETS.iter().map(|p| p.name).collect();
                if me.name.text().is_empty() || names.contains(&me.name.text().as_str()) {
                    me.name.set_text(if p.name == "Other" { "" } else { p.name });
                }
            });
        }
        // The password typed changed: it must be stored again before testing/saving.
        {
            let weak = Rc::downgrade(&me);
            me.password.connect_changed(move |_| {
                if let Some(me) = weak.upgrade() {
                    me.stored.set(false);
                }
            });
        }
        let on_test = Rc::new(on_test);
        {
            let weak = Rc::downgrade(&me);
            me.test.connect_clicked(move |_| {
                let Some(me) = weak.upgrade() else { return };
                let Some(acc) = me.collect() else { return };
                me.set_busy(true, "Connecting…");
                let ot = on_test.clone();
                me.store_password(&acc, move |_, acc| ot(acc));
            });
        }
        {
            let weak = Rc::downgrade(&me);
            me.save.connect_clicked(move |_| {
                let Some(me) = weak.upgrade() else { return };
                let Some(acc) = me.collect() else { return };
                me.set_busy(true, "Saving…");
                let od = on_done.clone();
                me.store_password(&acc, move |me, acc| {
                    od(Outcome::Saved(acc));
                    me.window.close();
                });
            });
        }
        {
            let weak = Rc::downgrade(&me);
            cancel.connect_clicked(move |_| {
                if let Some(me) = weak.upgrade() {
                    // A brand-new account that was only tested leaves no password behind.
                    if me.existing.is_none() && me.stored.get() {
                        let id = me.new_id.clone();
                        background(move || crate::secret::clear(&id), |_| {});
                    }
                    me.window.close();
                }
            });
        }
        me.window.present();
        me
    }

    fn set_busy(&self, busy: bool, text: &str) {
        self.test.set_sensitive(!busy);
        self.save.set_sensitive(!busy);
        self.status.remove_css_class("retro-error");
        self.status.set_label(text);
    }

    pub fn test_result(&self, r: Result<usize, String>) {
        self.set_busy(false, "");
        match r {
            Ok(n) => self.status.set_label(&format!("✔ Connected: {n} folders found. Sending is checked when you send the first message.")),
            Err(e) => {
                self.status.add_css_class("retro-error");
                self.status.set_label(&format!("✘ {e}"));
            }
        }
    }

    fn fail(&self, text: &str) {
        self.set_busy(false, "");
        self.status.add_css_class("retro-error");
        self.status.set_label(text);
    }

    fn collect(&self) -> Option<Account> {
        let email = self.email.text().trim().to_string();
        let name = self.name.text().trim().to_string();
        if !email.contains('@') {
            self.fail("Enter the e-mail address.");
            return None;
        }
        if self.imap_host.text().trim().is_empty() {
            self.fail("Enter the incoming (IMAP) server.");
            return None;
        }
        if self.existing.is_none() && self.password.text().is_empty() && !self.stored.get() {
            self.fail("Enter the password (for Gmail: an app password).");
            return None;
        }
        let buf = self.signature.buffer();
        Some(Account {
            id: self.new_id.clone(),
            name: if name.is_empty() { email.clone() } else { name },
            kind: Kind::Imap,
            display_name: self.display_name.text().trim().to_string(),
            email,
            username: self.username.text().trim().to_string(),
            imap_host: self.imap_host.text().trim().to_string(),
            imap_port: self.imap_port.value() as u16,
            imap_security: Security::ALL[self.imap_sec.selected() as usize % 3],
            smtp_host: self.smtp_host.text().trim().to_string(),
            smtp_port: self.smtp_port.value() as u16,
            smtp_security: Security::ALL[self.smtp_sec.selected() as usize % 3],
            maildir_path: String::new(),
            signature: buf.text(&buf.start_iter(), &buf.end_iter(), false).to_string(),
        })
    }

    /// Puts the typed password in the keyring (off the main thread), then calls `then`.
    fn store_password(self: &Rc<Self>, acc: &Account, then: impl FnOnce(Rc<Self>, Account) + 'static) {
        let mut pw = self.password.text().to_string();
        // Google shows app passwords as "abcd efgh ijkl mnop"; the spaces are not part of it.
        if acc.imap_host.eq_ignore_ascii_case("imap.gmail.com") {
            pw.retain(|c| !c.is_whitespace());
        }
        let acc = acc.clone();
        if pw.is_empty() || self.stored.get() {
            then(self.clone(), acc);
            return;
        }
        let (id, label) = (acc.id.clone(), format!("{} ({})", acc.name, acc.email));
        let weak = Rc::downgrade(self);
        background(
            move || crate::secret::store(&id, &label, &pw),
            move |r| {
                let Some(me) = weak.upgrade() else { return };
                match r {
                    Ok(()) => {
                        me.stored.set(true);
                        then(me, acc);
                    }
                    Err(e) => me.fail(&e),
                }
            },
        );
    }
}
