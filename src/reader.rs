//! The reading pane: header block, selectable body text, attachment buttons.

use std::rc::Rc;

use gtk::prelude::*;

use crate::engine::{AttachmentInfo, MessageView};
use crate::util::{human_size, label};

pub struct Reader {
    pub widget: gtk::Stack,
    subject: gtk::Label,
    from: gtk::Label,
    to: gtk::Label,
    cc: gtk::Label,
    cc_key: gtk::Label,
    date: gtk::Label,
    banner: gtk::Box,
    body: gtk::TextView,
    attach_bar: gtk::Box,
    attach_box: gtk::FlowBox,
    note: gtk::Label,
}

fn value() -> gtk::Label {
    gtk::Label::builder()
        .xalign(0.0)
        .selectable(true)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .width_chars(24)
        .hexpand(true)
        .css_classes(["reader-value"])
        .build()
}

impl Reader {
    pub fn new() -> Rc<Self> {
        let subject = gtk::Label::builder()
            .xalign(0.0)
            .selectable(true)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .width_chars(20)
            .css_classes(["reader-subject"])
            .build();
        let grid = gtk::Grid::builder().column_spacing(10).row_spacing(2).build();
        let (from, to, cc, date) = (value(), value(), value(), value());
        let cc_key = label("Cc", &["reader-key"]);
        for (i, (k, v)) in [(label("From", &["reader-key"]), &from), (label("To", &["reader-key"]), &to), (cc_key.clone(), &cc), (label("Date", &["reader-key"]), &date)]
            .into_iter()
            .enumerate()
        {
            grid.attach(&k, 0, i as i32, 1, 1);
            grid.attach(v, 1, i as i32, 1, 1);
        }
        let head = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["reader-head"]).build();
        head.append(&subject);
        head.append(&grid);

        let banner = gtk::Box::builder().css_classes(["retro-banner-box"]).visible(false).build();
        banner.append(&label("HTML message shown as text. Remote images are never loaded.", &["retro-note"]));

        let body = gtk::TextView::builder()
            .editable(false)
            .cursor_visible(false)
            .wrap_mode(gtk::WrapMode::WordChar)
            .css_classes(["retro-text"])
            .vexpand(true)
            .build();
        let scroller = gtk::ScrolledWindow::builder().child(&body).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();

        let attach_box = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).column_spacing(6).row_spacing(6).max_children_per_line(4).build();
        let attach_bar = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).css_classes(["attach-bar"]).visible(false).build();
        attach_bar.append(&label("Attachments", &["reader-key"]));
        attach_bar.append(&attach_box);

        let page = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        page.append(&head);
        page.append(&banner);
        page.append(&scroller);
        page.append(&attach_bar);

        let note = gtk::Label::builder().label("No message selected.").css_classes(["empty-note"]).vexpand(true).build();
        let widget = gtk::Stack::builder().css_classes(["retro-well"]).hexpand(true).build();
        widget.add_named(&page, Some("message"));
        widget.add_named(&note, Some("note"));
        widget.set_visible_child_name("note");
        Rc::new(Self { widget, subject, from, to, cc, cc_key, date, banner, body, attach_bar, attach_box, note })
    }

    pub fn show_note(&self, text: &str) {
        self.note.set_label(text);
        self.widget.set_visible_child_name("note");
    }

    pub fn show(&self, v: &MessageView, on_save: impl Fn(AttachmentInfo) + Clone + 'static) {
        self.subject.set_label(if v.subject.is_empty() { "(no subject)" } else { &v.subject });
        self.from.set_label(&v.from);
        self.to.set_label(&v.to);
        self.cc.set_label(&v.cc);
        self.cc.set_visible(!v.cc.trim().is_empty());
        self.cc_key.set_visible(!v.cc.trim().is_empty());
        self.date.set_label(&v.date);
        self.banner.set_visible(v.was_html);
        self.body.buffer().set_text(v.body.trim_end());
        let mut start = self.body.buffer().start_iter();
        self.body.buffer().place_cursor(&start);
        self.body.scroll_to_iter(&mut start, 0.0, false, 0.0, 0.0);
        while let Some(c) = self.attach_box.first_child() {
            self.attach_box.remove(&c);
        }
        for a in &v.attachments {
            let b = gtk::Button::builder()
                .label(format!("📎 {}  ({})", a.name, human_size(a.size)))
                .tooltip_text(format!("Save {} ({})", a.name, a.mime))
                .css_classes(["retro", "retro-small"])
                .build();
            let a = a.clone();
            let cb = on_save.clone();
            b.connect_clicked(move |_| cb(a.clone()));
            self.attach_box.insert(&b, -1);
        }
        self.attach_bar.set_visible(!v.attachments.is_empty());
        self.widget.set_visible_child_name("message");
    }
}
