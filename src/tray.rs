//! The tray (menu bar) icon and its menu. Lives on the UI thread.

use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Clone, Copy, Debug)]
pub enum Action {
    Show,
    Mute,
    Deafen,
    Leave,
    Quit,
}

pub struct Tray {
    _icon: TrayIcon,
    mute: CheckMenuItem,
    deafen: CheckMenuItem,
    leave: MenuItem,
}

fn decode(bytes: &[u8]) -> Option<Icon> {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());
    if info.color_type != png::ColorType::Rgba {
        return None;
    }
    Icon::from_rgba(buf, info.width, info.height).ok()
}

impl Tray {
    pub fn new(on_action: impl Fn(Action) + Send + Sync + 'static) -> Option<Self> {
        // Linux trays need GTK running; until then there is no tray there,
        // and closing the window quits the app
        #[cfg(target_os = "linux")]
        {
            let _ = on_action;
            return None;
        }
        #[cfg_attr(target_os = "linux", allow(unreachable_code))]
        let show = MenuItem::new("Open Zrzur Voice", true, None);
        let mute = CheckMenuItem::new("Mute", true, false, None);
        let deafen = CheckMenuItem::new("Deafen", true, false, None);
        let leave = MenuItem::new("Leave call", false, None);
        let quit = MenuItem::new("Quit Zrzur Voice", true, None);
        let menu = Menu::new();
        menu.append(&show).ok()?;
        menu.append(&PredefinedMenuItem::separator()).ok()?;
        menu.append(&mute).ok()?;
        menu.append(&deafen).ok()?;
        menu.append(&leave).ok()?;
        menu.append(&PredefinedMenuItem::separator()).ok()?;
        menu.append(&quit).ok()?;

        let ids = [
            (show.id().clone(), Action::Show),
            (mute.id().clone(), Action::Mute),
            (deafen.id().clone(), Action::Deafen),
            (leave.id().clone(), Action::Leave),
            (quit.id().clone(), Action::Quit),
        ];
        let on_action = std::sync::Arc::new(on_action);
        let menu_action = on_action.clone();
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
            if let Some((_, action)) = ids.iter().find(|(id, _)| *id == event.id) {
                menu_action(*action);
            }
        })));
        // Windows: a left click opens the window (the menu is on the right)
        #[cfg(windows)]
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: tray_icon::MouseButton::Left,
                button_state: tray_icon::MouseButtonState::Up,
                ..
            } = event
            {
                on_action(Action::Show);
            }
        }));
        #[cfg(not(windows))]
        {
            let _ = on_action;
            TrayIconEvent::set_event_handler(None::<fn(TrayIconEvent)>);
        }

        #[cfg(target_os = "macos")]
        let icon = decode(include_bytes!("../assets/tray-mac.png"));
        #[cfg(not(target_os = "macos"))]
        let icon = decode(include_bytes!("../assets/tray.png"));

        let builder = TrayIconBuilder::new().with_menu(Box::new(menu)).with_tooltip("Zrzur Voice");
        // macOS: a template icon follows the menu bar's light or dark look
        #[cfg(target_os = "macos")]
        let builder = builder.with_icon_templated(icon?);
        #[cfg(not(target_os = "macos"))]
        let builder = builder.with_icon(icon?);
        let icon = builder.build().map_err(|e| log::warn!("tray: {e}")).ok()?;
        Some(Self { _icon: icon, mute, deafen, leave })
    }

    pub fn update(&self, in_call: bool, muted: bool, deafened: bool) {
        self.mute.set_checked(muted);
        self.deafen.set_checked(deafened);
        self.leave.set_enabled(in_call);
    }
}
