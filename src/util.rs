use gtk::glib;
use gtk::prelude::*;

/// Runs `work` on a low-priority thread and delivers the result on the main loop.
pub fn background<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(T) + 'static) {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        // SAFETY: plain libc call on the current thread.
        unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 5) };
        let _ = tx.send_blocking(work());
    });
    glib::spawn_future_local(async move {
        if let Ok(value) = rx.recv().await {
            done(value);
        }
    });
}

/// "14:05" today, "26 Nov" this year, "2025-11-26" before.
pub fn short_date(unix: i64) -> String {
    let (Ok(dt), Ok(now)) = (glib::DateTime::from_unix_local(unix), glib::DateTime::now_local()) else {
        return String::new();
    };
    let fmt = if dt.year() == now.year() && dt.day_of_year() == now.day_of_year() {
        "%H:%M"
    } else if dt.year() == now.year() {
        "%e %b"
    } else {
        "%Y-%m-%d"
    };
    dt.format(fmt).map(|s| s.trim().to_string()).unwrap_or_default()
}

pub fn human_size(bytes: usize) -> String {
    let b = bytes as f64;
    if b < 1024.0 {
        format!("{bytes} B")
    } else if b < 1024.0 * 1024.0 {
        format!("{:.0} KB", b / 1024.0)
    } else {
        format!("{:.1} MB", b / 1024.0 / 1024.0)
    }
}

pub fn label(text: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder().label(text).xalign(0.0).css_classes(classes.iter().map(|s| s.to_string()).collect::<Vec<_>>()).build()
}

pub fn button(text: &str, tooltip: &str) -> gtk::Button {
    gtk::Button::builder().label(text).tooltip_text(tooltip).css_classes(["retro"]).build()
}

/// A pinstriped title strip like Nezuyomi's panels.
pub fn title_strip(title: &str) -> gtk::Box {
    let strip = gtk::Box::builder().css_classes(["retro-titlebar"]).halign(gtk::Align::Fill).build();
    let t = gtk::Label::builder().label(title).css_classes(["retro-title"]).hexpand(true).halign(gtk::Align::Center).build();
    strip.append(&t);
    strip
}
