//! Native menu-bar presentation of the engine MenuSystem (muda).
//!
//! The engine keeps owning menu trees, radio state and activation events;
//! this module only mirrors the visible bars into the OS menu bar and turns a
//! native selection back into `UiSystem::activate_menu_item`. Menus never
//! draw over the game canvas.
//!
//! - macOS: the application menu bar (`init_for_nsapp`), with an app menu.
//! - Windows: the title-bar system menu holds host tools. Only guest menus
//!   attach a menu bar. The message hook translates their accelerators.
//! - Other platforms: muda's menu bar needs a GTK window, which a winit window
//!   is not; retain the visible engine menu instead of hiding its controls.
use anyhow::Result;
use crysirror_scene::ui::UiSystem;
use winit::window::Window;

/// What the desktop must do after draining native menu selections.
#[derive(Default)]
pub struct Selections {
    pub quit: bool,
    pub settings: bool,
    pub commands: Vec<HostCommand>,
}

/// Items of the player's own menu that act on the running game.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub enum HostCommand {
    OpenSaves,
    Restart,
    FullScreen,
    /// Window pixels for each game pixel, in percent.
    WindowSize(u32),
    Screenshot,
    Unpack,
    Debug,
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
pub(crate) const COMMANDS: [(&str, HostCommand); 9] = [
    ("crysirror:open-saves", HostCommand::OpenSaves),
    ("crysirror:restart", HostCommand::Restart),
    ("crysirror:full-screen", HostCommand::FullScreen),
    ("crysirror:size-100", HostCommand::WindowSize(100)),
    ("crysirror:size-150", HostCommand::WindowSize(150)),
    ("crysirror:size-200", HostCommand::WindowSize(200)),
    ("crysirror:screenshot", HostCommand::Screenshot),
    ("crysirror:unpack", HostCommand::Unpack),
    ("crysirror:debug", HostCommand::Debug),
];

#[cfg(any(target_os = "macos", target_os = "windows"))]
mod imp {
    use super::*;
    use crysirror_scene::ui::menu::{MenuItemSpec, MenuSpec};
    use muda::{
        CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu,
        accelerator::Accelerator,
    };

    const SETTINGS: &str = "crysirror:settings";
    const QUIT: &str = "crysirror:quit";
    #[cfg(target_os = "macos")]
    const ABOUT: &str = "crysirror:about";
    #[cfg(target_os = "macos")]
    const REPOSITORY: &str = "crysirror:repository";
    #[cfg(target_os = "macos")]
    const REPORT: &str = "crysirror:report";

    pub struct NativeMenu {
        menu: Menu,
        /// What the About panel and a problem report say is running.
        #[cfg(target_os = "macos")]
        game: String,
        #[cfg(target_os = "macos")]
        engine: String,
        /// Bars last mirrored; a native check toggle forces a rebuild.
        shown: Option<Vec<(u32, MenuSpec)>>,
        pending: Vec<String>,
        #[cfg(target_os = "windows")]
        hwnd: isize,
        #[cfg(target_os = "windows")]
        attached: bool,
    }

    fn id(owner: u32, bar: u32, item: u32) -> String {
        format!("{owner}:{bar}:{item}")
    }

    fn parse_id(id: &str) -> Option<(u32, u32, u32)> {
        let mut parts = id.split(':').map(str::parse::<u32>);
        let (Some(Ok(o)), Some(Ok(b)), Some(Ok(i)), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return None;
        };
        Some((o, b, i))
    }

    /// Both pointer selections and native accelerators enter through this
    /// engine-owned validation path. Stale/disabled items cannot call the VM.
    fn dispatch(ui: &mut UiSystem, name: &str) -> Result<Selections> {
        if name == QUIT {
            return Ok(Selections { quit: true, ..Default::default() });
        }
        if name == SETTINGS { return Ok(Selections { settings: true, ..Default::default() }); }
        #[cfg(any(target_os = "macos", target_os = "windows", test))]
        if let Some((_, command)) = COMMANDS.iter().find(|(id, _)| *id == name) {
            return Ok(Selections { commands: vec![*command], ..Default::default() });
        }
        let (owner, bar, item) =
            parse_id(name).ok_or_else(|| anyhow::anyhow!("unknown native menu identity {name}"))?;
        ui.activate_menu_item(owner, bar, item)?;
        log::info!("native menu activated: {name}");
        Ok(Selections::default())
    }

    /// KiriKiri-style `Ctrl+F12`; an accelerator muda cannot parse stays
    /// display-free rather than failing the whole bar.
    fn accelerator(text: &str) -> Option<Accelerator> {
        (!text.is_empty()).then(|| text.parse().ok()).flatten()
    }

    fn append_items(
        target: &dyn Fn(&dyn muda::IsMenuItem) -> muda::Result<()>,
        owner: u32,
        bar: u32,
        items: &[MenuItemSpec],
    ) -> Result<()> {
        for item in items.iter().filter(|i| i.visible) {
            if item.separator {
                target(&PredefinedMenuItem::separator())?;
            } else if !item.children.is_empty() {
                let sub = Submenu::with_id(id(owner, bar, item.id), &item.label, item.enabled);
                append_items(&|i| sub.append(i), owner, bar, &item.children)?;
                target(&sub)?;
            } else if item.checked || item.radio {
                target(&CheckMenuItem::with_id(
                    id(owner, bar, item.id),
                    &item.label,
                    item.enabled,
                    item.checked,
                    accelerator(&item.shortcut),
                ))?;
            } else {
                target(&MenuItem::with_id(
                    id(owner, bar, item.id),
                    &item.label,
                    item.enabled,
                    accelerator(&item.shortcut),
                ))?;
            }
        }
        Ok(())
    }

    #[cfg(target_os = "windows")]
    fn hwnd(window: &Window) -> Result<isize> {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match window.window_handle()?.as_raw() {
            RawWindowHandle::Win32(h) => Ok(h.hwnd.get()),
            other => anyhow::bail!("unexpected Windows window handle {other:?}"),
        }
    }

    /// The live Windows accelerator table, read by the message hook.
    #[cfg(target_os = "windows")]
    pub(crate) static HACCEL: std::sync::atomic::AtomicIsize =
        std::sync::atomic::AtomicIsize::new(0);

    #[cfg(target_os = "windows")]
    fn native_item(item: &muda::MenuItemKind) -> &dyn muda::IsMenuItem {
        use muda::MenuItemKind::*;
        match item { MenuItem(i) => i, Submenu(i) => i, Predefined(i) => i, Check(i) => i, Icon(i) => i }
    }

    #[cfg(target_os = "windows")]
    fn roots(bars: &[(u32, MenuSpec)]) -> Vec<(u32, u32, &MenuItemSpec)> {
        bars.iter().flat_map(|(owner, bar)| bar.items.iter()
            .filter(|item| item.visible && !item.separator && !item.label.is_empty())
            .map(move |item| (*owner, bar.id, item))).collect()
    }

    /// A menu state update must not detach the bar: on Windows that changes
    /// the client origin and resizes the rendering surface.
    #[cfg(target_os = "windows")]
    fn update_attached_bar(live: &Menu, prepared: &Menu, before: &[(u32, MenuSpec)], after: &[(u32, MenuSpec)]) -> Result<()> {
        let old_specs = roots(before);
        let next_specs = roots(after);
        let old = live.items();
        let next = prepared.items();
        for (i, item) in next.iter().enumerate() {
            let Some(previous) = old.get(i) else {
                live.append(native_item(item))?;
                continue;
            };
            if old_specs.get(i) == next_specs.get(i) { continue; }
            if let (Some(a), Some(b)) = (previous.as_submenu(), item.as_submenu()) {
                if a.id() == b.id() {
                    if a.text() != b.text() { a.set_text(b.text()); }
                    if a.is_enabled() != b.is_enabled() { a.set_enabled(b.is_enabled()); }
                    for child in a.items() { a.remove(native_item(&child))?; }
                    for child in b.items() {
                        // DestroyMenu also destroys attached submenus. Transfer
                        // each child out of the staging tree before it drops.
                        b.remove(native_item(&child))?;
                        a.append(native_item(&child))?;
                    }
                    continue;
                }
            }
            // Preserve at least one entry while replacing a command whose
            // kind or accelerator has changed.
            if old.len() == 1 {
                live.insert(native_item(item), i)?;
                live.remove(native_item(previous))?;
            } else {
                live.remove(native_item(previous))?;
                live.insert(native_item(item), i)?;
            }
        }
        for previous in old.iter().skip(next.len()) { live.remove(native_item(previous))?; }
        Ok(())
    }

    impl NativeMenu {
        pub fn new(game: &str, engine: &str, window: &Window) -> Result<Self> {
            let _ = (game, engine, window);
            #[cfg(target_os = "windows")]
            let hwnd = hwnd(window)?;
            #[cfg(target_os = "windows")]
            crate::windows_host::install(hwnd);
            Ok(Self {
                menu: Menu::new(),
                #[cfg(target_os = "macos")]
                game: game.to_owned(),
                #[cfg(target_os = "macos")]
                engine: engine.to_owned(),
                shown: None,
                pending: Vec::new(),
                #[cfg(target_os = "windows")]
                hwnd,
                #[cfg(target_os = "windows")]
                attached: false,
            })
        }

        /// Mirror the engine's visible bars when they changed.
        #[cfg_attr(target_os = "windows", allow(unsafe_code))]
        pub fn sync(&mut self, ui: &mut UiSystem) -> Result<()> {
            #[cfg(target_os = "macos")]
            if let Some((_, title)) = &ui.title
                && *title != self.game
            {
                self.game.clone_from(title);
            }
            ui.menus.set_native_bars(true);
            let engine_menu = std::env::var_os("CRYSIRROR_ENGINE_MENU").is_some_and(|v| v == "1");
            ui.menus.set_native_bars(!engine_menu);
            let mut bars: Vec<(u32, MenuSpec)> = ui
                .menus
                .bars()
                .map(|(owner, spec)| (owner, spec.clone()))
                .collect();
            if engine_menu { bars.clear(); }
            if self.shown.as_ref() == Some(&bars) {
                return Ok(());
            }
            let menu = Menu::new();
            // macOS shows the first submenu as the application menu.
            #[cfg(target_os = "macos")]
            {
                let app = Submenu::new("CrySirror", true);
                let command = |command: HostCommand, label: &str, keys: &str| {
                    let id = COMMANDS.iter().find(|(_, c)| *c == command).map_or("", |(id, _)| *id);
                    MenuItem::with_id(id, label, true, accelerator(keys))
                };
                let game = Submenu::with_items("Game", true, &[
                    &command(HostCommand::OpenSaves, "Open Save Folder", ""),
                    &PredefinedMenuItem::separator(),
                    &command(HostCommand::Restart, "Restart…", ""),
                ])?;
                let display = Submenu::with_items("Display", true, &[
                    &command(HostCommand::FullScreen, "Toggle Full Screen", "Ctrl+Cmd+F"),
                    &PredefinedMenuItem::separator(),
                    &command(HostCommand::WindowSize(100), "Window Size 1×", ""),
                    &command(HostCommand::WindowSize(150), "Window Size 1.5×", ""),
                    &command(HostCommand::WindowSize(200), "Window Size 2×", ""),
                    &PredefinedMenuItem::separator(),
                    &command(HostCommand::Screenshot, "Save Screenshot", ""),
                ])?;
                app.append_items(&[
                    &MenuItem::with_id(ABOUT, "About CrySirror", true, None),
                    &PredefinedMenuItem::separator(),
                    &MenuItem::with_id(REPOSITORY, "CrySirror on GitHub", true, None),
                    &MenuItem::with_id(REPORT, "Report a Problem…", true, None),
                    &PredefinedMenuItem::separator(),
                    &game,
                    &display,
                    &command(HostCommand::Unpack, "Unpack Game…", ""),
                    &command(HostCommand::Debug, "Debug…", ""),
                    &PredefinedMenuItem::separator(),
                    &MenuItem::with_id(SETTINGS, "Settings…", true, "CmdOrCtrl+Comma".parse().ok()),
                    &PredefinedMenuItem::separator(),
                    &PredefinedMenuItem::hide(Some("Hide CrySirror")),
                    &PredefinedMenuItem::hide_others(None),
                    &PredefinedMenuItem::separator(),
                    // Routed through the engine's close path, never NSApp terminate.
                    &MenuItem::with_id(QUIT, "Quit CrySirror", true, "CmdOrCtrl+Q".parse().ok()),
                ])?;
                menu.append(&app)?;
            }
            for (owner, spec) in &bars {
                // An empty bar title has nothing to show or click.
                for item in spec
                    .items
                    .iter()
                    .filter(|i| i.visible && !i.separator && !i.label.is_empty())
                {
                    if item.children.is_empty() && cfg!(target_os = "windows") {
                        // Windows menu bars take top-level command items.
                        append_items(
                            &|i| menu.append(i),
                            *owner,
                            spec.id,
                            std::slice::from_ref(item),
                        )?;
                        continue;
                    }
                    // A macOS menu-bar title must be a submenu: a top-level
                    // leaf becomes a submenu holding that one item.
                    let sub = Submenu::with_id(
                        format!("bar:{}", id(*owner, spec.id, item.id)),
                        &item.label,
                        item.enabled,
                    );
                    let children = if item.children.is_empty() {
                        std::slice::from_ref(item)
                    } else {
                        item.children.as_slice()
                    };
                    append_items(&|i| sub.append(i), *owner, spec.id, children)?;
                    menu.append(&sub)?;
                }
            }
            #[cfg(target_os = "macos")]
            {
                menu.init_for_nsapp();
                self.menu = menu;
            }
            #[cfg(target_os = "windows")]
            // SAFETY: `hwnd` is the live top-level window this host owns; the
            // bar stays attached until the actual menu becomes empty.
            unsafe {
                let visible = !menu.items().is_empty();
                if self.attached && visible {
                    update_attached_bar(&self.menu, &menu, self.shown.as_deref().unwrap_or(&[]), &bars)?;
                } else {
                    if self.attached { self.menu.remove_for_hwnd(self.hwnd)?; }
                    if visible { menu.init_for_hwnd(self.hwnd)?; }
                    self.menu = menu;
                }
                self.attached = visible;
                HACCEL.store(if visible { self.menu.haccel() } else { 0 }, std::sync::atomic::Ordering::Release);
            }
            let titles: Vec<String> = self.menu
                .items()
                .iter()
                .filter_map(|i| i.as_submenu().map(|s| s.text()))
                .collect();
            log::info!("native menu bar installed: {titles:?}");
            self.shown = Some(bars);
            Ok(())
        }

        /// Items of the player's own menu that need nothing from the game.
        #[cfg(target_os = "macos")]
        fn host_item(&self, name: &str) -> bool {
            match name {
                ABOUT => crate::about::show(&self.game, &self.engine),
                REPOSITORY => crate::about::open_repository(),
                REPORT => crate::about::report(&self.engine),
                _ => return false,
            }
            true
        }
        #[cfg(target_os = "windows")]
        fn host_item(&self, _: &str) -> bool {
            false
        }

        /// The player's own items stay responsive while a guest frame is
        /// pending; the game's items wait for `drain`.
        pub fn settings_requested(&mut self) -> bool {
            let mut requested=false;
            #[cfg(target_os = "windows")]
            while let Some(name) = crate::windows_host::poll(self.hwnd) {
                if name == SETTINGS { requested = true; }
                else if self.pending.len() < 256 { self.pending.push(name.to_owned()); }
            }
            while let Ok(event)=MenuEvent::receiver().try_recv(){
                if event.id().as_ref()==SETTINGS {requested=true;}
                else if self.host_item(event.id().as_ref()) {}
                else if self.pending.len()<256 {self.pending.push(event.id().as_ref().to_owned());}
            }
            requested
        }
        pub fn drain(&mut self, ui: &mut UiSystem) -> Result<Selections> {
            let mut out = Selections { settings: self.settings_requested(), ..Default::default() };
            for name in std::mem::take(&mut self.pending) {
                match dispatch(ui, &name) {
                    Ok(selection) => { out.quit |= selection.quit; out.settings |= selection.settings; out.commands.extend(selection.commands); },
                    Err(error) => log::warn!("native menu {name}: {error:#}"),
                }
                // Native check items toggle themselves; re-mirror even a
                // rejected selection from the engine's authoritative state.
                self.shown = None;
            }
            Ok(out)
        }
    }

    #[cfg(target_os = "windows")]
    impl Drop for NativeMenu {
        fn drop(&mut self) {
            // Never leave the event-loop hook pointing into a dropped menu's
            // accelerator storage. The window may already have been destroyed.
            HACCEL.store(0, std::sync::atomic::Ordering::Release);
            crate::windows_host::remove(self.hwnd);
        }
    }

    /// winit Windows message hook: menu accelerators (TranslateAccelerator).
    #[cfg(target_os = "windows")]
    #[allow(unsafe_code)]
    pub fn accelerator_hook(msg: *const std::ffi::c_void) -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MSG, TranslateAcceleratorW};
        if crate::windows_host::tool_message(msg) || crysirror_input_settings::native::message_hook(msg) { return true; }
        let haccel = HACCEL.load(std::sync::atomic::Ordering::Acquire);
        if haccel == 0 || msg.is_null() {
            return false;
        }
        // SAFETY: winit passes a valid MSG for the duration of the hook; the
        // accelerator table belongs to the menu currently attached.
        unsafe {
            let msg = &*(msg as *const MSG);
            TranslateAcceleratorW(msg.hwnd, haccel as _, msg) != 0
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn bar() -> MenuSpec {
            serde_json::from_value(serde_json::json!({
                "id": 7, "rect": [0,0,640,24], "font": "default",
                "items": [{"id":1,"label":"View","children":[
                    {"id":2,"label":"Small","radio":true,"group":1,"checked":true},
                    {"id":3,"label":"Large","radio":true,"group":1},
                    {"id":4,"label":"Unavailable","enabled":false}
                ]}]
            }))
            .unwrap()
        }

        #[test]
        #[cfg(target_os = "windows")]
        #[allow(unsafe_code)]
        fn state_updates_keep_the_window_menu_attached() {
            use windows_sys::Win32::Foundation::RECT;
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, GetClientRect, GetMenu, GetMenuItemCount,
                GetMenuItemID, GetSubMenu, GetSystemMenu, WS_OVERLAPPEDWINDOW,
            };
            // A hidden system window exercises the same non-client sizing as
            // the real host, without starting a GPU or displaying a test UI.
            unsafe {
                let class = "STATIC\0".encode_utf16().collect::<Vec<_>>();
                let hwnd = CreateWindowExW(0, class.as_ptr(), class.as_ptr(), WS_OVERLAPPEDWINDOW,
                    0, 0, 640, 480, std::ptr::null_mut(), std::ptr::null_mut(),
                    std::ptr::null_mut(), std::ptr::null());
                assert!(!hwnd.is_null());
                let mut menu = NativeMenu { menu: Menu::new(), shown: None, pending:Vec::new(),
                    hwnd: hwnd as isize, attached: false };
                let mut initial: RECT = std::mem::zeroed();
                assert_ne!(GetClientRect(hwnd, &mut initial), 0);
                let system = GetSystemMenu(hwnd, 0);
                let entries = GetMenuItemCount(system);
                crate::windows_host::install(menu.hwnd);
                crate::windows_host::install(menu.hwnd);
                let mut ui = UiSystem::default();
                menu.sync(&mut ui).unwrap();
                assert!(GetMenu(hwnd).is_null());
                assert_eq!(GetMenuItemCount(system), entries + 1);
                let popup = (0..=entries).map(|i| GetSubMenu(system, i))
                    .find(|h| !h.is_null() && GetMenuItemID(*h, 3) == 0x7260).unwrap();
                let mut size: RECT = std::mem::zeroed();
                assert_ne!(GetClientRect(hwnd, &mut size), 0);
                assert_eq!((initial.right, initial.bottom), (size.right, size.bottom));
                ui.menus.put(1, bar()).unwrap();
                menu.sync(&mut ui).unwrap();
                let original = GetMenu(hwnd);
                assert!(!original.is_null());
                let mut before: RECT = std::mem::zeroed();
                assert_ne!(GetClientRect(hwnd, &mut before), 0);
                let mut changed = bar();
                changed.items[0].children[2].enabled = true;
                ui.menus.put(1, changed).unwrap();
                menu.sync(&mut ui).unwrap();
                assert_eq!(GetMenu(hwnd), original);
                assert!(menu.menu.items()[0].as_submenu().unwrap().items()[2]
                    .as_menuitem().unwrap().is_enabled());
                let mut after: RECT = std::mem::zeroed();
                assert_ne!(GetClientRect(hwnd, &mut after), 0);
                assert_eq!((before.right, before.bottom), (after.right, after.bottom));
                ui.menus.remove(1, 7).unwrap();
                menu.sync(&mut ui).unwrap();
                assert!(GetMenu(hwnd).is_null());
                use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_SYSCOMMAND};
                SendMessageW(hwnd, WM_SYSCOMMAND, GetMenuItemID(popup, 3) as usize | 1, 0);
                assert_eq!(menu.drain(&mut ui).unwrap().commands, [HostCommand::Unpack]);
                SendMessageW(hwnd, WM_SYSCOMMAND, GetMenuItemID(popup, 4) as usize, 0);
                assert_eq!(menu.drain(&mut ui).unwrap().commands, [HostCommand::Debug]);
                SendMessageW(hwnd, WM_SYSCOMMAND, GetMenuItemID(popup, 5) as usize, 0);
                assert!(menu.settings_requested());
                drop(menu);
                assert_eq!(GetMenuItemCount(system), entries);
                DestroyWindow(hwnd);
            }
        }

        #[test]
        fn native_selection_preserves_owner_radio_state_and_event_identity() {
            let mut ui = UiSystem::default();
            ui.menus.put(1, bar()).unwrap();
            ui.menus.put(2, bar()).unwrap();
            assert!(!dispatch(&mut ui, "2:7:3").unwrap().quit);
            assert!(ui.drain_events(1, None).is_empty());
            let events = ui.drain_events(2, None);
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].menu_bar, Some(7));
            assert_eq!(events[0].widget.id, 3);
            assert_eq!(events[0].value, 1.);
            assert!(ui.menus.get(1, 7).unwrap().items[0].children[0].checked);
            assert!(!ui.menus.get(2, 7).unwrap().items[0].children[0].checked);
            assert!(ui.menus.get(2, 7).unwrap().items[0].children[1].checked);
        }

        #[test]
        fn stale_native_selection_cannot_activate_hidden_or_disabled_items() {
            let mut ui = UiSystem::default();
            ui.menus.put(1, bar()).unwrap();
            assert!(dispatch(&mut ui, "1:7:4").is_err());
            let mut hidden = bar();
            hidden.items[0].visible = false;
            ui.menus.put(1, hidden).unwrap();
            assert!(dispatch(&mut ui, "1:7:2").is_err());
            ui.menus.remove(1, 7).unwrap();
            assert!(dispatch(&mut ui, "1:7:3").is_err());
            assert!(ui.drain_events(1, None).is_empty());
        }

        #[test]
        fn settings_is_a_host_command_with_a_valid_accelerator() {
            let mut ui=UiSystem::default();
            ui.menus.put(1,bar()).unwrap();
            assert!(dispatch(&mut ui,SETTINGS).unwrap().settings);
            assert!(ui.drain_events(1,None).is_empty());
            assert!(accelerator("CmdOrCtrl+Comma").is_some());
        }

        #[test]
        fn quit_uses_host_close_path_and_unknown_id_is_rejected() {
            let mut ui = UiSystem::default();
            assert!(dispatch(&mut ui, QUIT).unwrap().quit);
            for (id, command) in COMMANDS {
                assert_eq!(dispatch(&mut ui, id).unwrap().commands, [command]);
            }
            assert!(accelerator("Ctrl+Cmd+F").is_some());
            for bad in ["1:2:3:4", "1:2", "bar:1:2:3", "1:2:x"] {
                assert!(dispatch(&mut ui, bad).is_err());
            }
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod imp {
    use super::*;
    /// muda's menu bar needs a GTK window; winit windows here are X11/Wayland
    /// surfaces. Keep the engine-drawn fallback visible; do not claim this is
    /// an OS-native presentation.
    pub struct NativeMenu;
    impl NativeMenu {
        pub fn new(_: &str, _: &str, _: &Window) -> Result<Self> {
            #[cfg(not(target_os = "linux"))]
            log::warn!(
                "native menu bar unavailable on this platform (needs a GTK window); using engine-drawn menu bar"
            );
            Ok(Self)
        }
        pub fn sync(&mut self, ui: &mut UiSystem) -> Result<()> {
            ui.menus.set_native_bars(false);
            Ok(())
        }
        pub fn settings_requested(&mut self)->bool {false}
        pub fn drain(&mut self, _: &mut UiSystem) -> Result<Selections> {
            Ok(Selections::default())
        }
    }
}

pub use imp::NativeMenu;
#[cfg(target_os = "windows")]
pub use imp::accelerator_hook;
