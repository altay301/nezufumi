//! The compose window: To / Cc / Bcc / Subject, body, attachments, Send.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::config::Account;
use crate::engine::Compose;
use crate::util::{button, label, title_strip};

pub struct Composer {
    pub id: u64,
    pub window: gtk::Window,
    to: gtk::Entry,
    cc: gtk::Entry,
    bcc: gtk::Entry,
    subject: gtk::Entry,
    body: gtk::TextView,
    files: RefCell<Vec<PathBuf>>,
    files_box: gtk::FlowBox,
    send: gtk::Button,
    error: gtk::Label,
    base: Compose,
}

fn entry(text: &str) -> gtk::Entry {
    gtk::Entry::builder().text(text).hexpand(true).css_classes(["retro"]).build()
}

impl Composer {
    pub fn open(
        parent: &impl IsA<gtk::Window>,
        id: u64,
        account: &Account,
        base: Compose,
        on_send: impl Fn(Rc<Composer>, Compose) + 'static,
    ) -> Rc<Self> {
        let title = if base.subject.is_empty() { "New message".to_string() } else { base.subject.clone() };
        let window = gtk::Window::builder()
            .title(&title)
            .transient_for(parent)
            .default_width(820)
            .default_height(680)
            .css_classes(["retro-window"])
            .build();

        let grid = gtk::Grid::builder().column_spacing(10).row_spacing(6).build();
        let from = label(&account.from_address(), &[]);
        let (to, cc, bcc, subject) = (entry(&base.to), entry(&base.cc), entry(&base.bcc), entry(&base.subject));
        to.set_placeholder_text(Some("name@example.com, other@example.com"));
        for (i, (k, w)) in [
            ("From", from.upcast_ref::<gtk::Widget>()),
            ("To", to.upcast_ref()),
            ("Cc", cc.upcast_ref()),
            ("Bcc", bcc.upcast_ref()),
            ("Subject", subject.upcast_ref()),
        ]
        .into_iter()
        .enumerate()
        {
            grid.attach(&label(k, &["field-label"]), 0, i as i32, 1, 1);
            grid.attach(w, 1, i as i32, 1, 1);
        }

        let body = gtk::TextView::builder().wrap_mode(gtk::WrapMode::WordChar).css_classes(["retro-text"]).vexpand(true).build();
        body.buffer().set_text(&base.body);
        let scroller = gtk::ScrolledWindow::builder().child(&body).vexpand(true).css_classes(["retro-well"]).build();

        let files_box = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).column_spacing(6).row_spacing(6).max_children_per_line(4).build();
        let error = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["retro-error"]).visible(false).build();

        let attach = button("📎 Attach…", "Add files");
        let discard = button("Discard", "Close without sending");
        let send = button("Send", "Send now (Ctrl+Enter)");
        send.add_css_class("retro-default");
        let actions = gtk::Box::builder().spacing(8).build();
        actions.append(&attach);
        actions.append(&gtk::Box::builder().hexpand(true).build());
        actions.append(&discard);
        actions.append(&send);

        let body_box = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).css_classes(["retro-body"]).vexpand(true).build();
        body_box.append(&grid);
        body_box.append(&scroller);
        body_box.append(&files_box);
        body_box.append(&error);
        body_box.append(&actions);
        let outer = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        outer.append(&title_strip("Compose"));
        outer.append(&body_box);
        window.set_child(Some(&outer));

        let me = Rc::new(Self {
            id,
            window,
            to,
            cc,
            bcc,
            subject,
            body,
            files: RefCell::new(base.files.clone()),
            files_box,
            send,
            error,
            base,
        });
        me.refresh_files();

        let weak = Rc::downgrade(&me);
        attach.connect_clicked(move |_| {
            let Some(me) = weak.upgrade() else { return };
            let dialog = gtk::FileDialog::builder().title("Attach files").modal(true).build();
            let weak = Rc::downgrade(&me);
            dialog.open_multiple(Some(&me.window), None::<&gio::Cancellable>, move |res| {
                let (Some(me), Ok(list)) = (weak.upgrade(), res) else { return };
                for i in 0..list.n_items() {
                    if let Some(path) = list.item(i).and_downcast::<gio::File>().and_then(|f| f.path()) {
                        me.files.borrow_mut().push(path);
                    }
                }
                me.refresh_files();
            });
        });
        let w = me.window.clone();
        discard.connect_clicked(move |_| w.close());
        let on_send = Rc::new(on_send);
        let weak = Rc::downgrade(&me);
        let do_send = move || {
            let Some(me) = weak.upgrade() else { return };
            if !me.send.is_sensitive() {
                return;
            }
            me.error.set_visible(false);
            me.send.set_sensitive(false);
            me.send.set_label("Sending…");
            let c = me.collect();
            on_send(me.clone(), c);
        };
        let ds = do_send.clone();
        me.send.connect_clicked(move |_| ds());
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(move |_, key, _, mods| {
            if mods.contains(gtk::gdk::ModifierType::CONTROL_MASK) && matches!(key, gtk::gdk::Key::Return | gtk::gdk::Key::KP_Enter) {
                do_send();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        me.window.add_controller(keys);
        me.window.present();
        if me.to.text().is_empty() {
            me.to.grab_focus();
        } else {
            me.body.grab_focus();
            let start = me.body.buffer().start_iter();
            me.body.buffer().place_cursor(&start);
        }
        me
    }

    fn refresh_files(self: &Rc<Self>) {
        while let Some(c) = self.files_box.first_child() {
            self.files_box.remove(&c);
        }
        for (i, f) in self.files.borrow().iter().enumerate() {
            let name = f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let b = gtk::Button::builder().label(format!("📎 {name}  ✕")).tooltip_text("Remove").css_classes(["retro", "retro-small"]).build();
            let weak = Rc::downgrade(self);
            b.connect_clicked(move |_| {
                if let Some(me) = weak.upgrade() {
                    me.files.borrow_mut().remove(i);
                    me.refresh_files();
                }
            });
            self.files_box.insert(&b, -1);
        }
        if let Some(fwd) = self.base.forward_of.is_some().then_some("Original attachments are forwarded too.") {
            self.files_box.insert(&label(fwd, &["retro-note"]), -1);
        }
    }

    fn collect(&self) -> Compose {
        let buf = self.body.buffer();
        Compose {
            id: self.id,
            to: self.to.text().to_string(),
            cc: self.cc.text().to_string(),
            bcc: self.bcc.text().to_string(),
            subject: self.subject.text().to_string(),
            body: buf.text(&buf.start_iter(), &buf.end_iter(), false).to_string(),
            files: self.files.borrow().clone(),
            ..self.base.clone()
        }
    }

    pub fn failed(&self, error: &str) {
        self.error.set_label(&format!("Not sent: {error}"));
        self.error.set_visible(true);
        self.send.set_sensitive(true);
        self.send.set_label("Send");
    }
}
