//! System tray icon (StatusNotifierItem over D-Bus, shown by KDE Plasma). Runs on ksni's
//! own thread; clicks reach the GTK main loop as `TrayEvent`s through a channel.

use ksni::blocking::TrayMethods;

pub enum TrayEvent {
    /// Show the window; carries the XDG activation token so Wayland lets it take focus.
    Show(Option<String>),
    Compose(Option<String>),
    CheckMail,
    Quit,
}

pub struct MailTray {
    tx: async_channel::Sender<TrayEvent>,
    pub unread: usize,
}

/// The token arrives with the click, sometimes a moment after it.
fn token() -> Option<String> {
    ksni::current_xdg_activation_token().or_else(|| {
        std::thread::sleep(std::time::Duration::from_millis(2));
        ksni::current_xdg_activation_token()
    })
}

impl MailTray {
    fn send(&self, ev: TrayEvent) {
        let _ = self.tx.send_blocking(ev);
    }
}

impl ksni::Tray for MailTray {
    fn id(&self) -> String {
        "nezufumi".into()
    }
    fn title(&self) -> String {
        "Nezufumi".into()
    }
    fn icon_name(&self) -> String {
        crate::app::APP_ID.into()
    }
    // Also works from a checkout that was never installed.
    fn icon_theme_path(&self) -> String {
        concat!(env!("CARGO_MANIFEST_DIR"), "/data/icons").into()
    }
    fn status(&self) -> ksni::Status {
        if self.unread > 0 { ksni::Status::NeedsAttention } else { ksni::Status::Active }
    }
    fn attention_icon_name(&self) -> String {
        crate::app::APP_ID.into()
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "Nezufumi".into(),
            description: match self.unread {
                0 => "No unread mail".into(),
                1 => "1 unread message".into(),
                n => format!("{n} unread messages"),
            },
            ..Default::default()
        }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(TrayEvent::Show(token()));
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        let item = |label: &str, icon: &str, f: fn(&mut Self)| {
            StandardItem { label: label.into(), icon_name: icon.into(), activate: Box::new(f), ..Default::default() }.into()
        };
        vec![
            item("Open Nezufumi", "mail-unread", |t| t.send(TrayEvent::Show(token()))),
            item("New message", "mail-message-new", |t| t.send(TrayEvent::Compose(token()))),
            item("Check for new mail", "mail-receive", |t| t.send(TrayEvent::CheckMail)),
            ksni::MenuItem::Separator,
            item("Quit", "application-exit", |t| t.send(TrayEvent::Quit)),
        ]
    }
}

/// Starts the tray icon. `None` when no tray host is running (then closing the window quits).
pub fn start(tx: async_channel::Sender<TrayEvent>) -> Option<ksni::blocking::Handle<MailTray>> {
    match (MailTray { tx, unread: 0 }).spawn() {
        Ok(h) => Some(h),
        Err(e) => {
            eprintln!("[tray] not available: {e}");
            None
        }
    }
}
