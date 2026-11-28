//! The message list: a virtualized `GtkListView` over lightweight `Row`s. Only the visible
//! rows have widgets; flag changes update the bound widget in place, so the selection and
//! scroll position never jump.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};
use melib::email::EnvelopeHash;

use crate::engine::Row;
use crate::util::short_date;

type Item = glib::BoxedAnyObject;

pub struct MessageList {
    pub widget: gtk::Box,
    pub view: gtk::ListView,
    store: gio::ListStore,
    index: RefCell<HashMap<EnvelopeHash, Item>>,
    bound: Rc<RefCell<HashMap<EnvelopeHash, glib::WeakRef<gtk::Box>>>>,
    filter: gtk::CustomFilter,
    text: Rc<RefCell<String>>,
    hits: Rc<RefCell<Option<HashSet<EnvelopeHash>>>>,
    show_to: Rc<Cell<bool>>,
    who_header: gtk::Label,
    pub selection: gtk::MultiSelection,
    empty: gtk::Label,
    stack: gtk::Stack,
}

fn row_of(item: &glib::Object) -> std::cell::Ref<'_, Row> {
    item.downcast_ref::<Item>().expect("row item").borrow::<Row>()
}

fn fill(widget: &gtk::Box, row: &Row, show_to: bool) {
    let mut child = widget.first_child();
    let mut next = || {
        let c = child.clone().expect("row child");
        child = c.next_sibling();
        c.downcast::<gtk::Label>().expect("row label")
    };
    next().set_label(if row.flagged { "★" } else { "" });
    next().set_label(if !row.seen { "●" } else if row.replied { "↩" } else { "" });
    let who = next();
    who.set_label(if show_to { &row.to } else { &row.from });
    let subject = next();
    let clip = if row.attachments { "📎 " } else { "" };
    subject.set_label(&format!("{clip}{}", if row.subject.is_empty() { "(no subject)" } else { &row.subject }));
    next().set_label(&short_date(row.date));
    if row.seen {
        widget.remove_css_class("msg-unread");
    } else {
        widget.add_css_class("msg-unread");
    }
}

impl MessageList {
    pub fn new() -> Rc<Self> {
        let store = gio::ListStore::new::<Item>();
        let text: Rc<RefCell<String>> = Default::default();
        let hits: Rc<RefCell<Option<HashSet<EnvelopeHash>>>> = Default::default();
        let filter = {
            let (text, hits) = (text.clone(), hits.clone());
            gtk::CustomFilter::new(move |obj| {
                let row = row_of(obj);
                if let Some(h) = hits.borrow().as_ref() {
                    if !h.contains(&row.hash) {
                        return false;
                    }
                }
                let t = text.borrow();
                t.is_empty()
                    || row.subject.to_lowercase().contains(t.as_str())
                    || row.from.to_lowercase().contains(t.as_str())
                    || row.to.to_lowercase().contains(t.as_str())
            })
        };
        let sorter = gtk::CustomSorter::new(|a, b| row_of(b).date.cmp(&row_of(a).date).into());
        let filtered = gtk::FilterListModel::new(Some(store.clone()), Some(filter.clone()));
        let sorted = gtk::SortListModel::new(Some(filtered), Some(sorter));
        let selection = gtk::MultiSelection::new(Some(sorted));

        let show_to: Rc<Cell<bool>> = Default::default();
        let bound: Rc<RefCell<HashMap<EnvelopeHash, glib::WeakRef<gtk::Box>>>> = Default::default();
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().unwrap();
            let b = gtk::Box::builder().spacing(8).build();
            b.append(&gtk::Label::builder().css_classes(["msg-star"]).build());
            b.append(&gtk::Label::builder().css_classes(["msg-mark"]).build());
            b.append(
                &gtk::Label::builder()
                    .xalign(0.0)
                    .width_chars(18)
                    .max_width_chars(18)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .build(),
            );
            b.append(&gtk::Label::builder().xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).build());
            b.append(&gtk::Label::builder().xalign(1.0).width_chars(9).css_classes(["msg-date"]).build());
            item.set_child(Some(&b));
        });
        {
            let (bound, show_to) = (bound.clone(), show_to.clone());
            factory.connect_bind(move |_, item| {
                let item = item.downcast_ref::<gtk::ListItem>().unwrap();
                let (Some(obj), Some(w)) = (item.item(), item.child().and_downcast::<gtk::Box>()) else { return };
                let row = row_of(&obj);
                fill(&w, &row, show_to.get());
                bound.borrow_mut().insert(row.hash, w.downgrade());
            });
        }
        {
            let bound = bound.clone();
            factory.connect_unbind(move |_, item| {
                let item = item.downcast_ref::<gtk::ListItem>().unwrap();
                if let Some(obj) = item.item() {
                    bound.borrow_mut().remove(&row_of(&obj).hash);
                }
            });
        }
        let view = gtk::ListView::builder().model(&selection).factory(&factory).css_classes(["msg-list"]).build();
        let scroller = gtk::ScrolledWindow::builder()
            .child(&view)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();

        let header = gtk::Box::builder().spacing(8).css_classes(["list-header"]).build();
        header.append(&gtk::Label::builder().label("★").width_chars(2).build());
        header.append(&gtk::Label::builder().label("●").width_chars(1).build());
        let who_header = gtk::Label::builder().label("From").xalign(0.0).width_chars(18).build();
        header.append(&who_header);
        header.append(&gtk::Label::builder().label("Subject").xalign(0.0).hexpand(true).build());
        header.append(&gtk::Label::builder().label("Date").xalign(1.0).width_chars(9).build());

        let empty = gtk::Label::builder().label("Choose a folder.").css_classes(["empty-note"]).vexpand(true).build();
        let stack = gtk::Stack::new();
        stack.add_named(&scroller, Some("list"));
        stack.add_named(&empty, Some("empty"));
        stack.set_visible_child_name("empty");

        let widget = gtk::Box::builder().orientation(gtk::Orientation::Vertical).css_classes(["retro-well"]).build();
        widget.append(&header);
        widget.append(&stack);
        Rc::new(Self {
            widget,
            view,
            store,
            index: Default::default(),
            bound,
            filter,
            text,
            hits,
            show_to,
            who_header,
            selection,
            empty,
            stack,
        })
    }

    pub fn clear(&self, note: &str, show_to: bool) {
        self.store.remove_all();
        self.index.borrow_mut().clear();
        self.bound.borrow_mut().clear();
        *self.hits.borrow_mut() = None;
        self.show_to.set(show_to);
        self.who_header.set_label(if show_to { "To" } else { "From" });
        self.empty.set_label(note);
        self.stack.set_visible_child_name("empty");
    }

    pub fn add(&self, rows: Vec<Row>) {
        let mut index = self.index.borrow_mut();
        let mut items: Vec<Item> = Vec::with_capacity(rows.len());
        for r in rows {
            if let std::collections::hash_map::Entry::Vacant(slot) = index.entry(r.hash) {
                let item = Item::new(r);
                slot.insert(item.clone());
                items.push(item);
            }
        }
        if !items.is_empty() {
            self.store.extend_from_slice(&items);
            self.stack.set_visible_child_name("list");
        }
    }

    pub fn finish_loading(&self) {
        if self.store.n_items() == 0 {
            self.empty.set_label("This folder is empty.");
            self.stack.set_visible_child_name("empty");
        }
    }

    pub fn update(&self, row: Row) {
        let Some(item) = self.index.borrow().get(&row.hash).cloned() else { return };
        if let Some(w) = self.bound.borrow().get(&row.hash).and_then(|w| w.upgrade()) {
            fill(&w, &row, self.show_to.get());
        }
        *item.borrow_mut::<Row>() = row;
    }

    pub fn remove(&self, hash: EnvelopeHash) {
        let Some(item) = self.index.borrow_mut().remove(&hash) else { return };
        if let Some(pos) = self.store.find(&item) {
            self.store.remove(pos);
        }
    }

    pub fn selected(&self) -> Vec<Row> {
        let set = self.selection.selection();
        let mut out = Vec::new();
        let n = set.size();
        for i in 0..n {
            let pos = set.nth(i as u32);
            if let Some(obj) = self.selection.item(pos) {
                out.push(row_of(&obj).clone());
            }
        }
        out
    }

    /// Selects the row after the current selection (used after deleting).
    pub fn select_position(&self, pos: u32) {
        let n = self.selection.n_items();
        if n > 0 {
            let p = pos.min(n - 1);
            self.selection.select_item(p, true);
            self.view.scroll_to(p, gtk::ListScrollFlags::NONE, None);
        }
    }

    pub fn first_selected_position(&self) -> Option<u32> {
        let set = self.selection.selection();
        (set.size() > 0).then(|| set.nth(0))
    }

    pub fn set_text_filter(&self, text: &str) {
        *self.text.borrow_mut() = text.trim().to_lowercase();
        self.filter.changed(gtk::FilterChange::Different);
    }

    pub fn set_hits(&self, hits: Option<Vec<EnvelopeHash>>) {
        *self.hits.borrow_mut() = hits.map(|v| v.into_iter().collect());
        self.filter.changed(gtk::FilterChange::Different);
    }

    pub fn counts(&self) -> (usize, usize) {
        let index = self.index.borrow();
        let unseen = index.values().filter(|i| !i.borrow::<Row>().seen).count();
        (index.len(), unseen)
    }

    pub fn shown(&self) -> u32 {
        self.selection.n_items()
    }
}
