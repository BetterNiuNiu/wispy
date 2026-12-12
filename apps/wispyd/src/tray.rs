use crate::InternalCommand;
use anyhow::Result;
use tray_icon::{
    menu::{CheckMenuItem, Menu, MenuEvent, MenuItem},
    Icon, TrayIcon, TrayIconBuilder,
};
use wispy_ipc::Command;
pub struct Tray {
    _icon: TrayIcon,
    current: MenuItem,
    pause: MenuItem,
    library: MenuItem,
    autostart: CheckMenuItem,
    quit: MenuItem,
}
impl Tray {
    pub fn new(enabled: bool) -> Result<Self> {
        let menu = Menu::new();
        let current = MenuItem::new("Wispy", false, None);
        let pause = MenuItem::new("\u{6682}\u{505c}", true, None);
        let library = MenuItem::new("\u{58c1}\u{7eb8}\u{5e93}\u{2026}", true, None);
        let autostart = CheckMenuItem::new("\u{5f00}\u{673a}\u{81ea}\u{542f}", true, enabled, None);
        let quit = MenuItem::new("\u{9000}\u{51fa}", true, None);
        menu.append_items(&[&current, &pause, &library, &autostart, &quit])?;
        let icon = TrayIconBuilder::new()
            .with_tooltip("Wispy")
            .with_icon(Icon::from_resource(1, Some((32, 32)))?)
            .with_menu(Box::new(menu))
            .build()?;
        Ok(Self {
            _icon: icon,
            current,
            pause,
            library,
            autostart,
            quit,
        })
    }
    pub fn update(&self, name: &str, paused: bool, enabled: bool) {
        self.current.set_text(name);
        self.pause.set_text(if paused {
            "\u{7ee7}\u{7eed}"
        } else {
            "\u{6682}\u{505c}"
        });
        self.autostart.set_checked(enabled);
    }
    pub fn command(&self, paused: bool) -> Option<InternalCommand> {
        while let Ok(e) = MenuEvent::receiver().try_recv() {
            if e.id == *self.pause.id() {
                return Some(InternalCommand::Engine(if paused {
                    Command::Resume
                } else {
                    Command::Pause
                }));
            }
            if e.id == *self.autostart.id() {
                return Some(InternalCommand::Engine(Command::Autostart {
                    enabled: Some(self.autostart.is_checked()),
                }));
            }
            if e.id == *self.quit.id() {
                return Some(InternalCommand::Engine(Command::Quit));
            }
            if e.id == *self.library.id() {
                return Some(InternalCommand::OpenLibrary);
            }
        }
        None
    }
}
