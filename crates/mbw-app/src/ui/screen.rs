//! For tests: a window that exists only in memory. The renderer is the real one; the clock and the clipboard are pretended.
//! Controls are found by their names. Slint keeps these only if `build.rs` asks for debug information, which it does in debug builds.
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use slint::platform::software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor, RepaintBufferType};
use slint::platform::{Clipboard, Key, Platform, PointerEventButton, WindowAdapter, WindowEvent, set_platform, update_timers_and_animations};
use slint::{ComponentHandle, LogicalPosition, PhysicalSize, SharedString};
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

#[derive(Default)]
struct World { window: RefCell<Option<Rc<MinimalSoftwareWindow>>>, now: Cell<Duration>, clipboard: RefCell<String> }
// Slint keeps its platform for each thread, and so for each test.
thread_local! { static WORLD: Rc<World> = Rc::default(); }
struct Pretend(Rc<World>);
impl Platform for Pretend {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        let w = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        *self.0.window.borrow_mut() = Some(w.clone());
        Ok(w)
    }
    fn duration_since_start(&self) -> Duration { self.0.now.get() }
    fn set_clipboard_text(&self, text: &str, _: Clipboard) { *self.0.clipboard.borrow_mut() = text.into() }
}

pub struct Screen<T> { pub ui: T, world: Rc<World>, window: Rc<MinimalSoftwareWindow>, size: PhysicalSize, pixels: RefCell<Vec<PremultipliedRgbaColor>> }
impl<T: ComponentHandle + 'static> Screen<T> {
    /// `size` is meant for 100 %; a `scale` of 1.25 is 125 %.
    pub fn new(make: fn() -> Result<T, slint::PlatformError>, size: (f32, f32), scale: f32) -> Screen<T> {
        let world = WORLD.with(Rc::clone);
        let _ = set_platform(Box::new(Pretend(world.clone()))); // an error if an earlier test ran on this thread, which is fine
        let ui = make().unwrap();
        ui.show().unwrap();
        let window = world.window.borrow().clone().unwrap();
        let size = PhysicalSize::new((size.0 * scale).round() as u32, (size.1 * scale).round() as u32);
        window.window().dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: scale });
        window.set_size(size);
        window.window().dispatch_event(WindowEvent::WindowActiveChanged(true));
        let s = Screen { ui, world, window, size, pixels: RefCell::new(vec![PremultipliedRgbaColor::default(); (size.width * size.height) as usize]) };
        s.wait(0);
        assert!(!s.all(AccessibleRole::Text).is_empty() || !s.all(AccessibleRole::List).is_empty(), "build.rs must call with_debug_info(true)");
        s
    }
    /// Time passes in small steps, and the window draws itself. Only then do parts of it appear and vanish.
    pub fn wait(&self, ms: u64) {
        for step in std::iter::repeat_n(100, ms as usize / 100).chain([ms % 100, 0]) {
            self.world.now.set(self.world.now.get() + Duration::from_millis(step));
            update_timers_and_animations();
        }
        self.window.request_redraw();
        self.window.draw_if_needed(|r| { r.render(&mut self.pixels.borrow_mut(), self.size.width as usize); });
    }
    pub fn is_open(&self) -> bool { self.window.window().is_visible() }
    pub fn copied(&self) -> String { self.world.clipboard.borrow().clone() }

    pub fn all(&self, role: AccessibleRole) -> Vec<ElementHandle> { ElementQuery::from_root(&self.ui).match_accessible_role(role).find_all() }
    pub fn find(&self, role: AccessibleRole, name: &str) -> Option<ElementHandle> { self.all(role).into_iter().find(|e| e.accessible_label().as_deref() == Some(name)) }
    /// The visible part of the window has a text with this in it.
    pub fn says(&self, part: &str) -> bool {
        let has = |t: Option<SharedString>| t.is_some_and(|t| t.contains(part));
        [AccessibleRole::Text, AccessibleRole::Groupbox, AccessibleRole::Switch].into_iter().flat_map(|r| self.all(r)).any(|e| has(e.accessible_label()) || has(e.accessible_description()))
    }

    pub fn middle(&self, role: AccessibleRole, name: &str) -> LogicalPosition {
        let e = self.find(role, name).unwrap_or_else(|| panic!("no {role:?} with the name {name}"));
        let (at, size) = (e.absolute_position(), e.size());
        LogicalPosition::new(at.x + size.width / 2., at.y + size.height / 2.)
    }
    pub fn point(&self, position: LogicalPosition) { self.window.window().dispatch_event(WindowEvent::PointerMoved { position }); self.wait(0) }
    /// The pointer goes there and the wheel turns. Down is negative.
    pub fn wheel(&self, position: LogicalPosition, by: f32) {
        self.point(position);
        self.window.window().dispatch_event(WindowEvent::PointerScrolled { position, delta_x: 0., delta_y: by });
        self.wait(400);
    }
    pub fn click(&self, role: AccessibleRole, name: &str) { self.click_at(self.middle(role, name)) }
    pub fn click_at(&self, position: LogicalPosition) {
        let button = PointerEventButton::Left;
        for event in [WindowEvent::PointerMoved { position }, WindowEvent::PointerPressed { position, button }, WindowEvent::PointerReleased { position, button }] { self.window.window().dispatch_event(event) }
        self.wait(0);
    }
    pub fn press(&self, key: Key) {
        let text = SharedString::from(key);
        self.window.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        self.window.window().dispatch_event(WindowEvent::KeyReleased { text });
        self.wait(0);
    }

    /// The key goes down and repeats.
    pub fn hold(&self, key: Key) {
        let text = SharedString::from(key);
        self.window.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        for _ in 0..3 { self.wait(100); self.window.window().dispatch_event(WindowEvent::KeyPressRepeated { text: text.clone() }) }
        self.window.window().dispatch_event(WindowEvent::KeyReleased { text });
        self.wait(0);
    }

    pub fn picture(&self, file: &Path) {
        let mut e = png::Encoder::new(std::fs::File::create(file).unwrap(), self.size.width, self.size.height);
        e.set_color(png::ColorType::Rgb);
        let rgb: Vec<u8> = self.pixels.borrow().iter().flat_map(|p| [p.red, p.green, p.blue]).collect();
        e.write_header().unwrap().write_image_data(&rgb).unwrap();
    }
}
/// The folder for the tests that draw pictures for a person to look at.
pub fn picture_folder() -> std::path::PathBuf {
    let dir = std::path::PathBuf::from(std::env::var("MBW_PICTURES").expect("MBW_PICTURES must name a folder"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
