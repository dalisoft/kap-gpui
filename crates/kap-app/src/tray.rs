//! The icon in the menu bar, taskbar or panel. GPUI has no API for it.
use crate::{
    commands::{self, Command, Entry},
    cropper,
    recorder::{self, Phase, Recorder},
    services,
    state::AppState,
};
use async_channel::Sender;
use gpui::{App, Global, Task};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
    time::Duration,
};

enum Event {
    /// Left click, or whatever the desktop uses to activate the icon.
    Click,
    /// The menu is about to open, or the pointer reached the icon.
    Hover,
    /// A panel that shows the icon appeared or went away.
    #[cfg(target_os = "linux")]
    Available(bool),
    Run(Command),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Glyph {
    Idle,
    /// A step of the ring that closes when recording starts.
    Recording(usize),
    Paused,
}

/// Every step of the ring in the size for sharp displays.
const RING: [&[u8]; 64] = {
    macro_rules! steps {
        ($($step:literal)*) => {
            [$(include_bytes!(concat!(
                "../../../static/menubar-loading/loading_000", $step, "Template@2x.png"
            ))),*]
        };
    }
    steps!("00" "01" "02" "03" "04" "05" "06" "07" "08" "09" "10" "11" "12" "13" "14" "15" "16" "17" "18" "19" "20" "21" "22" "23" "24" "25" "26" "27" "28" "29" "30" "31" "32" "33" "34" "35" "36" "37" "38" "39" "40" "41" "42" "43" "44" "45" "46" "47" "48" "49" "50" "51" "52" "53" "54" "55" "56" "57" "58" "59" "60" "61" "62" "63")
};
const RING_STEP: Duration = Duration::from_millis(20);

impl Glyph {
    /// The ring moves where changing the icon is cheap.
    const FIRST: Self = Self::Recording(if cfg!(target_os = "linux") {
        RING.len() - 1
    } else {
        0
    });

    fn for_phase(phase: Phase) -> Self {
        match phase {
            Phase::Idle | Phase::Starting => Self::Idle,
            Phase::Recording | Phase::Stopping => Self::FIRST,
            Phase::Paused => Self::Paused,
        }
    }

    fn image(self) -> image::RgbaImage {
        let bytes: &[u8] = match self {
            Self::Idle => include_bytes!("../../../static/menubarDefaultTemplate@2x.png"),
            Self::Recording(step) => RING[step],
            Self::Paused => include_bytes!("../../../static/pauseTemplate@2x.png"),
        };
        image::load_from_memory(bytes)
            .expect("the bundled icon is a valid PNG")
            .into_rgba8()
    }
}

/// White on a dark tile, because only macOS recolors black icons for dark panels.
#[cfg(any(not(target_os = "macos"), test))]
fn on_tile(mut icon: image::RgbaImage) -> image::RgbaImage {
    const TILE: f32 = 38.;
    let (width, height) = (icon.width() as f32, icon.height() as f32);
    let radius = width.min(height) / 5.;
    for (x, y, pixel) in icon.enumerate_pixels_mut() {
        // Distance to the rounded corner's center, for one pixel of antialiasing.
        let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
        let dx = (radius - x).max(x - (width - radius)).max(0.);
        let dy = (radius - y).max(y - (height - radius)).max(0.);
        let tile = (radius - dx.hypot(dy) + 0.5).clamp(0., 1.);
        let glyph = pixel[3] as f32 / 255.;
        let value = (TILE + (255. - TILE) * glyph) as u8;
        *pixel = image::Rgba([value, value, value, (tile * 255.) as u8]);
    }
    icon
}

struct Tray {
    icon: platform::Icon,
    glyph: Glyph,
    /// Moves the ring. Dropped when the icon changes.
    ring: Option<Task<()>>,
    menu: Vec<Entry>,
}

/// Whether the desktop shows the icon. Assumed until it turns out to be wrong.
struct Available(bool);
impl Global for Available {}

/// False where Kap has to be reachable without its icon.
pub fn is_available(cx: &App) -> bool {
    cx.try_global::<Available>()
        .is_some_and(|available| available.0)
}

pub fn init(cx: &mut App) {
    let (sender, events) = async_channel::unbounded();
    let menu = commands::tray_menu(cx);
    let icon = match platform::Icon::new(Glyph::Idle, &menu, sender) {
        Ok(icon) => icon,
        // Shortcuts and a second launch still open the cropper.
        Err(error) => return log::error!("Could not create the tray icon: {error}"),
    };
    cx.set_global(Available(true));
    cx.spawn(async move |cx| {
        while let Ok(event) = events.recv().await {
            cx.update(|cx| handle(event, cx));
        }
    })
    .detach();

    let tray = Rc::new(RefCell::new(Tray {
        icon,
        glyph: Glyph::Idle,
        ring: None,
        menu,
    }));
    let refresh = move |cx: &mut App| {
        if tray.borrow_mut().refresh(cx) {
            let ring = animate(Rc::downgrade(&tray), cx);
            tray.borrow_mut().ring = Some(ring);
        }
    };
    let state = AppState::global(cx);
    let (settings, history) = (state.settings.clone(), state.history.clone());
    let (recorder, microphones) = (Recorder::global(cx), commands::microphones(cx));
    let services = services::known(cx);
    cx.observe(&settings, {
        let refresh = refresh.clone();
        move |_, cx| refresh(cx)
    })
    .detach();
    cx.observe(&history, {
        let refresh = refresh.clone();
        move |_, cx| refresh(cx)
    })
    .detach();
    cx.observe(&microphones, {
        let refresh = refresh.clone();
        move |_, cx| refresh(cx)
    })
    .detach();
    cx.observe(&services, {
        let refresh = refresh.clone();
        move |_, cx| refresh(cx)
    })
    .detach();
    crate::exports::observe(cx, refresh.clone());
    cx.observe(&recorder, move |_, cx| refresh(cx)).detach();
}

fn animate(tray: Weak<RefCell<Tray>>, cx: &App) -> Task<()> {
    cx.spawn(async move |cx| {
        for step in 1..RING.len() {
            cx.background_executor().timer(RING_STEP).await;
            let Some(tray) = tray.upgrade() else { return };
            tray.borrow().icon.set_glyph(Glyph::Recording(step));
        }
    })
}

fn handle(event: Event, cx: &mut App) {
    match event {
        Event::Run(command) => commands::run(command, cx),
        Event::Hover => commands::refresh(cx),
        #[cfg(target_os = "linux")]
        Event::Available(available) => {
            if available {
                log::info!("The desktop shows Kap's tray icon now");
            } else {
                log::warn!("This desktop has no tray for Kap. Start Kap again to get back to it.");
            }
            cx.set_global(Available(available));
        }
        Event::Click => match recorder::phase(cx) {
            Phase::Idle => cropper::toggle(cx),
            #[cfg(target_os = "macos")]
            Phase::Recording if crate::native::option_pressed() => recorder::pause(cx),
            Phase::Recording => recorder::stop(cx),
            // As in Kap 3: the paused icon continues.
            Phase::Paused => recorder::resume(cx),
            Phase::Starting | Phase::Stopping => {}
        },
    }
}

impl Tray {
    /// Returns whether the ring has to start moving.
    fn refresh(&mut self, cx: &App) -> bool {
        let glyph = Glyph::for_phase(recorder::phase(cx));
        let changed = glyph != self.glyph;
        if changed {
            self.glyph = glyph;
            self.ring = None;
            self.icon.set_glyph(glyph);
        }
        let starts = changed && glyph == Glyph::Recording(0);
        let menu = commands::tray_menu(cx);
        if menu == self.menu {
            return starts;
        }
        // Replacing the menu would not reach one that is open, so the time is updated in place.
        match changed_status(&self.menu, &menu) {
            Some(status) => self.icon.set_status(status),
            None => self.icon.set_menu(&menu),
        }
        self.menu = menu;
        starts
    }
}

/// The new status text when nothing else is different.
fn changed_status<'a>(old: &[Entry], new: &'a [Entry]) -> Option<&'a str> {
    match (old, new) {
        ([Entry::Status(_), old @ ..], [Entry::Status(status), new @ ..]) if old == new => {
            Some(status)
        }
        _ => None,
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
mod platform {
    use super::*;
    use anyhow::Result;
    use std::sync::{Arc, Mutex, PoisonError};
    use tray_icon::{
        MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
        menu::{
            CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem,
            Submenu,
            accelerator::{Accelerator, CMD_OR_CTRL, Code},
        },
    };

    pub struct Icon {
        tray: TrayIcon,
        status: Option<MenuItem>,
        /// Item ids are indexes into this list.
        commands: Arc<Mutex<Vec<Command>>>,
    }

    fn icon(glyph: Glyph) -> Result<tray_icon::Icon> {
        let image = glyph.image();
        #[cfg(target_os = "windows")]
        let image = on_tile(image);
        let (width, height) = image.dimensions();
        // The original's 16 points on macOS.
        let icon = tray_icon::Icon::from_rgba_with_scale(image.into_raw(), width, height, 2.)?;
        Ok(icon)
    }

    impl Icon {
        pub fn new(glyph: Glyph, entries: &[Entry], events: Sender<Event>) -> Result<Self> {
            let commands = Arc::new(Mutex::new(Vec::<Command>::new()));
            // Both handlers run inside the OS's event dispatch, where GPUI may be busy.
            MenuEvent::set_event_handler(Some(Arc::new({
                let (commands, events) = (commands.clone(), events.clone());
                move |event: MenuEvent| {
                    let commands = commands.lock().unwrap_or_else(PoisonError::into_inner);
                    let index = event.id.0.parse::<usize>().ok();
                    if let Some(command) = index.and_then(|index| commands.get(index)) {
                        let _ = events.try_send(Event::Run(command.clone()));
                    }
                }
            })));
            TrayIconEvent::set_event_handler(Some(move |event| {
                let _ = match event {
                    TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } => events.try_send(Event::Click),
                    TrayIconEvent::Enter { .. } => events.try_send(Event::Hover),
                    _ => Ok(()),
                };
            }));
            let builder = TrayIconBuilder::new()
                .with_tooltip("Kap")
                .with_menu_on_left_click(false);
            #[cfg(target_os = "macos")]
            let builder = builder.with_icon_templated(icon(glyph)?);
            #[cfg(target_os = "windows")]
            let builder = builder.with_icon(icon(glyph)?);
            let mut this = Self {
                tray: builder.build()?,
                status: None,
                commands,
            };
            this.set_menu(entries);
            Ok(this)
        }

        pub fn set_glyph(&self, glyph: Glyph) {
            let result = icon(glyph).and_then(|icon| {
                #[cfg(target_os = "macos")]
                self.tray.set_icon_templated(Some(icon))?;
                #[cfg(target_os = "windows")]
                self.tray.set_icon(Some(icon))?;
                Ok(())
            });
            if let Err(error) = result {
                log::error!("Could not change the tray icon: {error}");
            }
        }

        pub fn set_status(&self, status: &str) {
            if let Some(item) = &self.status {
                item.set_text(status);
            }
        }

        pub fn set_menu(&mut self, entries: &[Entry]) {
            let mut commands = Vec::new();
            let menu = Menu::new();
            self.status = None;
            for item in build(entries, &mut commands, &mut self.status) {
                if let Err(error) = menu.append(item.as_ref()) {
                    log::error!("Could not build the tray menu: {error}");
                }
            }
            *self.commands.lock().unwrap_or_else(PoisonError::into_inner) = commands;
            self.tray.set_menu(Some(Box::new(menu)));
        }
    }

    fn build(
        entries: &[Entry],
        commands: &mut Vec<Command>,
        status: &mut Option<MenuItem>,
    ) -> Vec<Box<dyn IsMenuItem>> {
        entries
            .iter()
            .map(|entry| -> Box<dyn IsMenuItem> {
                match entry {
                    Entry::Status(label) => {
                        let item = MenuItem::new(escape(label), false, None);
                        *status = Some(item.clone());
                        Box::new(item)
                    }
                    Entry::Item {
                        label,
                        command,
                        checked,
                        enabled,
                        key,
                        ..
                    } => {
                        let key = key.and_then(accelerator);
                        let id = MenuId::new(commands.len().to_string());
                        commands.push(command.clone());
                        let label = escape(label);
                        match checked {
                            Some(checked) => {
                                Box::new(CheckMenuItem::with_id(id, label, *enabled, *checked, key))
                            }
                            None => Box::new(MenuItem::with_id(id, label, *enabled, key)),
                        }
                    }
                    Entry::Submenu { label, entries } => {
                        let submenu = Submenu::new(escape(label), true);
                        for item in build(entries, commands, status) {
                            if let Err(error) = submenu.append(item.as_ref()) {
                                log::error!("Could not build the tray menu: {error}");
                            }
                        }
                        Box::new(submenu)
                    }
                    Entry::Separator => Box::new(PredefinedMenuItem::separator()),
                }
            })
            .collect()
    }

    fn accelerator(key: char) -> Option<Accelerator> {
        let code = match key {
            ',' => Code::Comma,
            'o' => Code::KeyO,
            'q' => Code::KeyQ,
            _ => return None,
        };
        Some(Accelerator::new(CMD_OR_CTRL, code))
    }

    /// `&` marks a mnemonic, which recording and device names don't mean.
    fn escape(label: &str) -> String {
        label.replace('&', "&&")
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use ksni::{
        MenuItem, OfflineReason,
        blocking::TrayMethods as _,
        menu::{CheckmarkItem, StandardItem, SubMenu},
    };

    pub struct Icon {
        updates: std::sync::mpsc::Sender<Update>,
    }

    enum Update {
        Glyph(Glyph),
        Menu(Vec<Entry>),
        Status(String),
    }

    impl Icon {
        /// Talks to D-Bus on its own thread, so a slow panel can't block the UI.
        pub fn new(
            glyph: Glyph,
            entries: &[Entry],
            events: Sender<Event>,
        ) -> std::io::Result<Self> {
            let item = Item {
                pixmap: pixmap(glyph),
                entries: entries.to_vec(),
                events: events.clone(),
            };
            let (updates, receiver) = std::sync::mpsc::channel();
            std::thread::Builder::new()
                .name("tray".into())
                .spawn(move || {
                    // At login Kap may be faster than the panel.
                    let handle = match item.assume_sni_available(true).spawn() {
                        Ok(handle) => handle,
                        Err(error) => {
                            log::error!("Could not add the tray icon: {error}");
                            let _ = events.try_send(Event::Available(false));
                            return;
                        }
                    };
                    for update in receiver {
                        handle.update(|item: &mut Item| match update {
                            Update::Glyph(glyph) => item.pixmap = pixmap(glyph),
                            Update::Menu(entries) => item.entries = entries,
                            Update::Status(status) => {
                                if let Some(Entry::Status(label)) = item.entries.first_mut() {
                                    *label = status;
                                }
                            }
                        });
                    }
                })?;
            Ok(Self { updates })
        }

        fn send(&self, update: Update) {
            // Fails only on a desktop without a tray, which was logged.
            let _ = self.updates.send(update);
        }

        pub fn set_glyph(&self, glyph: Glyph) {
            self.send(Update::Glyph(glyph));
        }

        pub fn set_status(&self, status: &str) {
            self.send(Update::Status(status.into()));
        }

        pub fn set_menu(&mut self, entries: &[Entry]) {
            self.send(Update::Menu(entries.to_vec()));
        }
    }

    fn pixmap(glyph: Glyph) -> ksni::Icon {
        let image = on_tile(glyph.image());
        let (width, height) = image.dimensions();
        ksni::Icon {
            width: width as i32,
            height: height as i32,
            // The protocol wants ARGB in network byte order.
            data: image
                .pixels()
                .flat_map(|pixel| [pixel[3], pixel[0], pixel[1], pixel[2]])
                .collect(),
        }
    }

    struct Item {
        pixmap: ksni::Icon,
        entries: Vec<Entry>,
        events: Sender<Event>,
    }

    impl ksni::Tray for Item {
        fn id(&self) -> String {
            "com.wulkano.kap.native".into()
        }
        fn title(&self) -> String {
            "Kap".into()
        }
        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            vec![self.pixmap.clone()]
        }
        fn activate(&mut self, _: i32, _: i32) {
            let _ = self.events.try_send(Event::Click);
        }
        fn menu(&self) -> Vec<MenuItem<Self>> {
            build(&self.entries)
        }
        fn menu_about_to_show(&mut self) {
            let _ = self.events.try_send(Event::Hover);
        }
        fn watcher_online(&self) {
            let _ = self.events.try_send(Event::Available(true));
        }
        fn watcher_offline(&self, _: OfflineReason) -> bool {
            let _ = self.events.try_send(Event::Available(false));
            // Keeps waiting for a panel.
            true
        }
    }

    fn build(entries: &[Entry]) -> Vec<MenuItem<Item>> {
        entries
            .iter()
            .map(|entry| match entry {
                Entry::Status(label) => StandardItem {
                    label: escape(label),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
                Entry::Item {
                    label,
                    command,
                    checked,
                    enabled,
                    ..
                } => {
                    let command = command.clone();
                    let activate = Box::new(move |item: &mut Item| {
                        let _ = item.events.try_send(Event::Run(command.clone()));
                    });
                    match checked {
                        Some(checked) => CheckmarkItem {
                            label: escape(label),
                            checked: *checked,
                            enabled: *enabled,
                            activate,
                            ..Default::default()
                        }
                        .into(),
                        None => StandardItem {
                            label: escape(label),
                            enabled: *enabled,
                            activate,
                            ..Default::default()
                        }
                        .into(),
                    }
                }
                Entry::Submenu { label, entries } => SubMenu {
                    label: escape(label),
                    submenu: build(entries),
                    ..Default::default()
                }
                .into(),
                Entry::Separator => MenuItem::Separator,
            })
            .collect()
    }

    /// `_` marks a mnemonic in D-Bus menus.
    fn escape(label: &str) -> String {
        label.replace('_', "__")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_time_updates_in_place() {
        let status = |text: &str| Entry::Status(text.into());
        let old = [status("00:01"), Entry::Separator];
        assert_eq!(
            changed_status(&old, &[status("00:02"), Entry::Separator]),
            Some("00:02")
        );
        assert_eq!(changed_status(&old, &[status("00:02")]), None);
        assert_eq!(changed_status(&[], &old), None);
    }

    #[test]
    fn every_step_of_the_ring_is_an_icon() {
        for step in 0..RING.len() {
            assert_eq!(Glyph::Recording(step).image().dimensions(), (32, 32));
        }
    }

    #[test]
    fn tiles_are_opaque_with_a_light_glyph() {
        for glyph in [Glyph::Idle, Glyph::Recording(RING.len() - 1), Glyph::Paused] {
            let icon = glyph.image();
            let tile = on_tile(icon.clone());
            assert_eq!(tile.get_pixel(0, 0)[3], 0, "rounded corner");
            assert!(tile.pixels().any(|pixel| pixel[0] > 200 && pixel[3] == 255));
            assert!(tile.pixels().any(|pixel| pixel[0] < 60 && pixel[3] == 255));
        }
    }
}
