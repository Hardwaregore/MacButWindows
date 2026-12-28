//! Quick Look.
pub mod info;
pub mod media;
pub mod pages;
pub mod select;
pub mod text;
pub mod view;
use super::{AgentMsg, ToEngineLink};
use crate::decode::{self, DecodeError, Decoded, Format, Reader};
use info::Facts;
use mbw_core::cmd::QuickLookOp;
use mbw_core::proto::ToEngine;
use mbw_win::gdi::Image;
use mbw_win::pump::{self, Mailbox};
use mbw_win::{Win, log};
use media::Player;
use pages::{Pages, Room, Wanted};
use select::{Front, Item, Selector};
use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::*};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};
use view::{View, ViewEvent};
use windows::Win32::UI::WindowsAndMessaging::WM_TIMER;

/// Answers from workers carry the number of the request, so late ones are ignored.
pub enum QlMsg { Selection(Option<Item>), Found { request: u32, found: Found }, /** `look`: the number of the file, not of the request. */ Facts { look: u32, facts: Facts } }
pub enum Found { Content(Content), /** A page of the PDF that is in the window already. None: it cannot be drawn. */ Page(u32, Option<Image>) }
pub enum Content {
    /// `full` (0, 0): a thumbnail, whose original is still being read. `drawing`: an SVG.
    Picture { image: Image, full: (u32, u32), drawing: bool },
    Pdf(Pages),
    Text(text::Document),
    /// Sound or a film that Windows may be able to play. A `Card` follows, which is shown with sound or if it does not work.
    Media,
    /// The window stays as it is and says that it takes long.
    Loading,
    /// Icon or thumbnail with name, kind, size and date. Also used when everything else failed.
    Card { icon: Option<Image>, lines: Vec<String> },
}
impl Content {
    /// It is shown in a big window with a margin, a name on the left and an info icon.
    fn is_framed(&self) -> bool { !matches!(self, Content::Card { .. }) }
}

// Timers of the preview window.
const POLL: usize = 11;
const SOON: usize = 12;
const LATER: usize = 13;
const REPORT: usize = 14;
const SLOW: usize = 15;
/// So long the old content stays. Most files need less than 100 ms, big ones a few times that, and a window that changes twice looks restless.
const SLOW_MS: u32 = 400;

pub struct QuickLook {
    out: Outside,
    /// None only if Windows gave us no window.
    view: Option<View>,
    /// From the key press to the closing. For the first moment there is no window yet, because the selection is still unknown.
    open: bool,
    /// What the preview is about.
    item: Option<Item>,
    /// The Explorer window it belongs to. None means the desktop.
    near: Win,
    /// The number of the newest request. Workers with an older one give up.
    newest: Arc<AtomicU32>,
    /// The window does not show anything of this item yet.
    waiting: bool,
    /// Started, but Windows has not said yet whether it can play the file.
    loading: Option<Player>,
    /// Is shown only if something better takes long: the card of a film, the thumbnail of a picture.
    held: Option<Content>,
    /// The number of the file that is looked at.
    look: u32,
    /// Facts of a file that the window does not show yet.
    next_facts: Facts,
    /// The room of the newest request.
    asked: Room,
}
/// What Quick Look needs from its surroundings.
struct Outside { is_open: Box<dyn Fn(bool)>, answer: Arc<dyn Fn(QlMsg) + Send + Sync>, ask: Box<dyn Fn()>, front: Box<dyn Fn() -> Front> }

impl QuickLook {
    pub fn new(link: ToEngineLink, mail: Mailbox<AgentMsg>) -> QuickLook {
        let to_us = mail.clone();
        let selector = Selector::start(move |item| { to_us.post(AgentMsg::Ql(QlMsg::Selection(item))); });
        QuickLook::with(Outside {
            is_open: Box::new(move |open| link.send(ToEngine::QuickLookOpen(open))),
            answer: Arc::new(move |m| { mail.post(AgentMsg::Ql(m)); }),
            ask: Box::new(move || selector.ask()),
            front: Box::new(select::front),
        })
    }
    fn with(out: Outside) -> QuickLook {
        let view = View::new().map_err(|e| log::note("no window for Quick Look", e.code().0 as i64)).ok();
        QuickLook { out, view, open: false, item: None, near: Win::default(), newest: Arc::default(), waiting: false, loading: None, held: None, look: 0, next_facts: Facts::default(), asked: Room::default() }
    }

    pub fn op(&mut self, op: QuickLookOp) {
        match op {
            QuickLookOp::Toggle if self.open => self.close(),
            QuickLookOp::Toggle => if self.view.is_some() && matches!((self.out.front)(), Front::Folder(_) | Front::Desktop(_)) {
                self.open = true;
                (self.out.ask)();
            },
            QuickLookOp::Close => self.close(),
            // Explorer needs a moment to react to the key or click.
            QuickLookOp::SelectionMayHaveMoved => if self.open { self.start(SOON, 30); self.start(LATER, 120) },
        }
    }
    pub fn on_msg(&mut self, m: QlMsg) {
        if !self.open { return }
        match m {
            QlMsg::Selection(Some(item)) => {
                if self.item.is_none() {
                    (self.out.is_open)(true);
                    self.start(REPORT, 1000);
                    self.start(POLL, 150);
                }
                if self.item.as_ref() != Some(&item) { self.look_at(item) }
            }
            // With nothing selected there is nothing to open. A window that is open already keeps its content.
            QlMsg::Selection(None) => if self.item.is_none() { self.close() },
            QlMsg::Found { request, found } if request == self.newest.load(Relaxed) => match found {
                Found::Content(content) => self.on_content(content),
                Found::Page(page, image) => if let Some(v) = &mut self.view { v.page_drawn(page, image) },
            },
            QlMsg::Facts { look, facts } if look == self.look => if self.waiting { self.next_facts = facts } else if let Some(v) = &mut self.view { v.facts = facts; v.refresh_info() },
            QlMsg::Found { .. } | QlMsg::Facts { .. } => {}
        }
    }
    pub fn on_window(&mut self, w: Win, msg: u32, wp: usize, lp: isize) -> Option<isize> {
        let view = self.view.as_mut().filter(|v| v.w == w)?;
        match (msg, wp) {
            (WM_TIMER, POLL) => self.poll(),
            (WM_TIMER, SOON | LATER) => { pump::stop_timer(w, wp); (self.out.ask)() }
            (WM_TIMER, REPORT) => (self.out.is_open)(true),
            (WM_TIMER, SLOW) => { pump::stop_timer(w, wp); if self.waiting { self.show_something() } }
            (media::NEWS, player) => self.on_news(player, lp),
            _ => {
                let (answer, event) = view.on_window(w, msg, wp, lp);
                match event {
                    Some(ViewEvent::Closed) => self.close(),
                    Some(ViewEvent::Again) => self.again(),
                    None => {}
                }
                return answer;
            }
        }
        Some(0)
    }

    fn start(&self, timer: usize, ms: u32) { if let Some(v) = &self.view { pump::start_timer(v.w, timer, ms) } }
    fn close(&mut self) {
        self.newest.fetch_add(1, Relaxed);
        self.look += 1;
        if let Some(v) = &mut self.view {
            for t in [POLL, SOON, LATER, REPORT, SLOW] { pump::stop_timer(v.w, t) }
            v.hide();
        }
        if self.item.is_some() { (self.out.is_open)(false) }
        (self.open, self.waiting, self.item, self.loading, self.held) = (false, false, None, None, None);
    }
    fn poll(&mut self) {
        match (self.out.front)() {
            Front::Folder(_) | Front::Desktop(_) => (self.out.ask)(),
            Front::Nobody => {}
            Front::Other => self.close(),
        }
    }

    fn look_at(&mut self, item: Item) {
        match (self.out.front)() { Front::Folder(w) => self.near = w, Front::Desktop(_) => self.near = Win::default(), _ => {} }
        self.look += 1;
        self.next_facts = Facts { name: full_name(&item), ..Default::default() };
        if let Some(path) = only_file(&item).map(Path::to_owned) {
            let (look, answer) = (self.look, self.out.answer.clone());
            std::thread::spawn(move || find_facts(&path, &|facts| answer(QlMsg::Facts { look, facts })));
        }
        self.item = Some(item);
        let is_stale = std::mem::replace(&mut self.waiting, true);
        // The old content stays until there is something new, but without sound.
        if let Some(p) = self.view.as_ref().and_then(|v| v.player()) { p.pause() }
        self.request(Wish::All);
        // It counts from the first file that the window does not show. Otherwise somebody who goes on quickly would see the old one all the time.
        if !is_stale { self.start(SLOW, SLOW_MS) }
    }
    /// Has a worker read the file. Answers to earlier requests no longer count.
    fn request(&mut self, wish: Wish) {
        let (Some(view), Some(item)) = (&self.view, &self.item) else { return };
        let request = self.newest.fetch_add(1, Relaxed) + 1;
        (self.loading, self.held, self.asked) = (None, None, view.room(self.near));
        let (newest, answer) = (self.newest.clone(), self.out.answer.clone());
        let job = Job { item: item.clone(), wish, room: self.asked };
        std::thread::spawn(move || job.run(&|| newest.load(Relaxed) != request, &|found| answer(QlMsg::Found { request, found })));
    }
    /// The picture is shown in another size than the one it was made for. Not a second time for the same room: if the answer did not fit then, it never will.
    fn again(&mut self) { if !self.waiting && self.view.as_ref().is_some_and(|v| v.room(self.near) != self.asked) { self.request(Wish::Again) } }
    fn on_content(&mut self, content: Content) {
        match content {
            Content::Media => if let (Some(view), Some(path)) = (&self.view, self.item.as_ref().and_then(|i| i.path.as_deref())) {
                match Player::open(view.w, path) { Ok(p) => self.loading = Some(p), Err(_) => self.request(Wish::Card) }
            },
            Content::Card { .. } if self.waiting && self.loading.is_some() => self.held = Some(content),
            // Nobody knows how big its original is. The window would open too small and then grow.
            Content::Picture { full: (0, 0), .. } if self.waiting => self.held = Some(content),
            content => self.put(content),
        }
    }
    /// From now on the window is about the new file: its facts, name and content come together.
    fn arrive(&mut self) {
        if !std::mem::take(&mut self.waiting) { return }
        if let Some(v) = &mut self.view { v.begin(std::mem::take(&mut self.next_facts)) }
    }
    fn put(&mut self, content: Content) {
        // A player that belongs to this file goes on.
        let player = if self.waiting { None } else { self.view.as_mut().and_then(View::stop) };
        self.arrive();
        self.held = None;
        let (Some(view), Some(item)) = (&mut self.view, &self.item) else { return };
        // The card of a film may come later than the film.
        let event = if player.as_ref().is_some_and(|p| p.video().is_some()) { None } else { view.show(self.near, &item.name, content) };
        if let Some(p) = player { view.play(self.near, &item.name, p) }
        if event == Some(ViewEvent::Again) { self.again() }
    }
    /// It takes long. The old content must not look as if it belonged to the new file.
    fn show_something(&mut self) {
        let shows_contents = self.view.as_ref().is_some_and(|v| v.content.is_framed());
        let content = self.held.take().unwrap_or_else(|| if shows_contents { Content::Loading } else { self.loading_card() });
        self.put(content);
    }
    fn loading_card(&self) -> Content { Content::Card { icon: None, lines: self.item.iter().map(|i| i.name.clone()).chain(["Loading\u{2026}".into()]).collect() } }
    fn on_news(&mut self, player: usize, news: isize) {
        let is_loading = self.loading.as_ref().is_some_and(|p| p.id == player);
        let is_playing = !self.waiting && self.view.as_ref().and_then(|v| v.player()).is_some_and(|p| p.id == player);
        match news {
            media::READY if is_loading => if let Some(p) = self.loading.take() {
                // Sound needs something above its bar.
                if p.video().is_none() && self.waiting { let card = self.held.take().unwrap_or_else(|| self.loading_card()); self.put(card) }
                self.arrive();
                self.held = None;
                if let (Some(view), Some(item)) = (&mut self.view, &self.item) { view.play(self.near, &item.name, p) }
            },
            media::FAILED if is_loading || is_playing => {
                if let (true, Some(v)) = (is_playing, &mut self.view) { v.stop(); }
                self.request(Wish::Card);
            }
            media::CHANGED if is_playing => if let Some(v) = &mut self.view { v.refresh() },
            _ => {}
        }
    }
}

// ---- Reading a file, on a worker ----

/// `Again`: the same picture for a window of another size. `Card`: Windows could not play it.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Wish { All, Again, Card }
struct Job { item: Item, wish: Wish, room: Room }

const TEXT_BYTES: u64 = 2 << 20;
/// For everything that Windows does for us. On a network drive that is gone it would take a minute or more.
const PATIENCE: Duration = Duration::from_secs(3);

impl Job {
    /// Sends one or more contents, each better than the one before, and then the pages of a PDF until nobody wants more.
    fn run(&self, cancelled: &dyn Fn() -> bool, send: &dyn Fn(Found)) {
        let send = |f| if !cancelled() { send(f) };
        let note = match (&self.item.path, only_file(&self.item)) {
            // If the file is gone by now, the good picture that is shown stays.
            (Some(p), _) if self.wish == Wish::Again => { let _ = self.picture(p, cancelled, &send); return }
            _ if self.wish == Wish::Card => Some("Windows cannot play this file."),
            (_, Some(p)) => match self.content(p, cancelled, &send) { Ok(()) => return, Err(note) => note },
            _ => None,
        };
        if !cancelled() { self.card(note, &|c| send(Found::Content(c))) }
    }
    /// Err: it has to be a card, perhaps with a remark.
    fn content(&self, path: &Path, cancelled: &dyn Fn() -> bool, send: &dyn Fn(Found)) -> Result<(), Option<&'static str>> {
        let head = self.read(path, 4096)?.0;
        if is_media(path, &head) {
            let _ = media::prepare(); // if this fails, so will the player
            send(Found::Content(Content::Media));
            return Err(None);
        }
        match with_file(path, decode::format).flatten() {
            Some(Format::Pdf) => return self.pdf(path, cancelled, send).map_err(remark),
            Some(Format::Picture) => {
                if let Some(image) = cached_thumbnail(path, &[1024, 256]) { send(Found::Content(Content::Picture { image, full: (0, 0), drawing: false })) }
                // What is no picture in spite of its name can be a text.
                match self.picture(path, cancelled, send) { Err(DecodeError::Unsupported) => {} result => return result.map_err(remark) }
            }
            None => {}
        }
        // The beginning shows whether reading more makes sense. RTF is text, but nobody wants to read its source.
        if head.starts_with(b"{\\rtf") || text::read(&head, true, select::from_ansi).is_none() { return Err(None) }
        let (bytes, more) = self.read(path, TEXT_BYTES)?;
        let mut text = text::read(&bytes, more, select::from_ansi).filter(|d| !d.lines.is_empty()).ok_or(None)?;
        if text.cut { text.lines.extend(["", "Only the first 2 MB are shown."].map(String::from)) }
        send(Found::Content(Content::Text(text)));
        Ok(())
    }
    fn picture(&self, path: &Path, cancelled: &dyn Fn() -> bool, send: &dyn Fn(Found)) -> Result<(), DecodeError> {
        let Decoded { image, full, drawing } = decode::decode(path, self.room, cancelled)?;
        send(Found::Content(Content::Picture { image, full, drawing }));
        Ok(())
    }
    /// Sends the document together with its first page, so that the window never opens white. Then it draws what the window asks for, until that shows something else.
    fn pdf(&self, path: &Path, cancelled: &dyn Fn() -> bool, send: &dyn Fn(Found)) -> Result<(), DecodeError> {
        let mut reader = Reader::open(path, cancelled)?;
        let (ask, asked) = mpsc::channel();
        let mut pages = Pages::new(reader.sizes().to_vec(), ask);
        pages.layout(pages.paper(self.room), view::px(view::GAP, self.room.dpi));
        if let Some(&Wanted { page, w, h }) = pages.wanted(0, self.room.h).first() {
            let image = reader.page(page, w, h, cancelled).ok(); // others can still be good
            pages.put(page, image, 0, self.room.h);
        }
        send(Found::Content(Content::Pdf(pages)));
        let mut list: Vec<Wanted> = vec![];
        while !cancelled() {
            if list.is_empty() {
                match asked.recv_timeout(Duration::from_millis(500)) { Ok(l) => list = l, Err(RecvTimeoutError::Timeout) => continue, Err(RecvTimeoutError::Disconnected) => break }
            }
            // Only the newest list counts.
            if let Some(l) = asked.try_iter().last() { list = l }
            let now = list.remove(0);
            let image = reader.page(now.page, now.w, now.h, cancelled).ok();
            // One that came meanwhile still names this page.
            if let Some(l) = asked.try_iter().last() { list = l; list.retain(|w| *w != now) }
            send(Found::Page(now.page, image));
        }
        Ok(())
    }
    /// The first bytes, and whether there are more.
    fn read(&self, path: &Path, most: u64) -> Result<(Vec<u8>, bool), Option<&'static str>> {
        let start = move |p: &Path| -> std::io::Result<(Vec<u8>, bool)> {
            let mut file = File::open(p)?;
            let mut bytes = vec![];
            file.by_ref().take(most).read_to_end(&mut bytes)?;
            let more = bytes.len() as u64 == most && file.read(&mut [0])? > 0;
            Ok((bytes, more))
        };
        with_file(path, start).ok_or(Some(TOO_SLOW))?.map_err(|e| Some(if e.kind() == ErrorKind::NotFound { "This file is gone." } else { LOCKED }))
    }

    fn card(&self, note: Option<&'static str>, send: &dyn Fn(Content)) {
        let item = &self.item;
        let local = item.path.as_deref().filter(|_| !item.online_only);
        let (name, folder) = (full_name(item), item.folder);
        let (by_kind, kind) = within(&FACTS, PATIENCE, move || select::kind(&name, folder)).unwrap_or_default();
        let facts = item.path.as_deref().and_then(metadata);
        let lines = |content: Option<String>| -> Vec<String> {
            let size = facts.as_ref().filter(|_| !folder).map(|f| size(f.len()));
            // "This PC" and the like are no folders in the usual sense.
            let kind = Some(kind.clone()).filter(|k| item.path.is_some() && !k.is_empty());
            let several = (item.count > 1).then(|| format!("1 of {}", item.count));
            let cloud = item.online_only.then(|| "Not downloaded".to_owned());
            let date = facts.as_ref().map(|f| select::date(f.last_write_time()));
            [Some(item.name.clone()), kind, size, content, date, several, cloud, note.map(String::from)].into_iter().flatten().collect()
        };
        let small = local.filter(|_| !folder).and_then(|p| cached_thumbnail(p, &[256]));
        let has_thumbnail = small.is_some();
        let icon = small.or_else(|| with_file(local?, |p| select::icon(p, 256)).flatten()).or(by_kind);
        send(Content::Card { icon: icon.clone(), lines: lines(None) });
        // Now what can take longer.
        let Some(path) = local else { return };
        if folder {
            if let Some(content) = with_file(path, contents).flatten() { send(Content::Card { icon, lines: lines(Some(content)) }) }
        } else if !has_thumbnail && let Some(t) = with_file(path, |p| select::thumbnail(p, 256, false)).flatten() {
            send(Content::Card { icon: Some(t), lines: lines(None) });
        }
    }
}
/// None: a card without a remark, because this is only something that we cannot show.
fn remark(e: DecodeError) -> Option<&'static str> {
    match e {
        DecodeError::Unsupported => None,
        DecodeError::NotStarted => Some("Windows did not let MacButWindows open this file."),
        DecodeError::Damaged => Some("This file seems to be damaged."),
        DecodeError::Locked => Some(LOCKED),
        DecodeError::TimedOut => Some(TOO_SLOW),
    }
}
const LOCKED: &str = "This file is protected, or another program is using it.";
const TOO_SLOW: &str = "Reading this file takes too long.";

/// The name on the screen may lack the ending.
fn full_name(item: &Item) -> String { item.path.as_ref().and_then(|p| p.file_name()).map_or(item.name.clone(), |n| n.to_string_lossy().into_owned()) }
/// None: there is more than one, or it is a folder, or reading it would start a download.
fn only_file(item: &Item) -> Option<&Path> { item.path.as_deref().filter(|_| !item.folder && !item.online_only && item.count == 1) }
fn metadata(path: &Path) -> Option<fs::Metadata> {
    let path = path.to_owned();
    within(&FACTS, PATIENCE, move || fs::symlink_metadata(path).ok()).flatten()
}
/// For the info panel. First without the kind, because Windows can take seconds for that.
fn find_facts(path: &Path, send: &dyn Fn(Facts)) {
    let (name, about) = (path.file_name().unwrap_or_default().to_string_lossy().into_owned(), metadata(path));
    let mut facts = Facts { name: name.clone(), kind: None, size: about.as_ref().map(|a| size(a.len())), modified: about.map(|a| select::date(a.last_write_time())) };
    send(facts.clone());
    facts.kind = within(&FACTS, PATIENCE, move || select::kind(&name, false).1);
    send(facts);
}

/// Threads that wait for Windows. Every file needs both, so each has places of its own: files on a drive that is gone hold theirs for a long time.
static READING: AtomicU32 = AtomicU32::new(0);
static FACTS: AtomicU32 = AtomicU32::new(0);
/// Waits for `f` on a thread of its own, but not for ever. None: too slow, or too many like it (`busy`) are still running.
fn within<T: Send + 'static>(busy: &'static AtomicU32, limit: Duration, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    if busy.fetch_add(1, Relaxed) >= 16 { busy.fetch_sub(1, Relaxed); return None }
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
        busy.fetch_sub(1, Relaxed);
    });
    rx.recv_timeout(limit).ok()
}
fn with_file<T: Send + 'static>(path: &Path, f: impl FnOnce(&Path) -> T + Send + 'static) -> Option<T> {
    let path = path.to_owned();
    within(&READING, PATIENCE, move || f(&path))
}
fn cached_thumbnail(path: &Path, sizes: &'static [i32]) -> Option<Image> { with_file(path, |p| sizes.iter().find_map(|px| select::thumbnail(p, *px, true))).flatten() }

/// "ts" is a film or a TypeScript program. Films of this kind have the same byte at the start of every packet.
fn is_media(path: &Path, head: &[u8]) -> bool {
    const PACKETS: &str = "m2t m2ts mts ts";
    const OTHERS: &str = "3g2 3gp 3gpp aac ac3 adts amr asf avi ec3 flac m4a m4b m4v mka mkv mov mp2 mp3 mp4 mpe mpeg mpg oga ogg ogv opus vob wav webm wma wmv";
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    let is_in = |list: &str| list.split(' ').any(|e| e == extension);
    let packets = |size: usize, at: usize| [at, at + size].iter().all(|i| head.get(*i) == Some(&0x47));
    is_in(OTHERS) || is_in(PACKETS) && (packets(188, 0) || packets(192, 4))
}

/// Counts for at most a second. Does not follow links and does not look into folders that are only in the cloud.
fn contents(folder: &Path) -> Option<String> {
    const CLOUD: u32 = 0x1000 | 0x4_0000 | 0x40_0000; // offline, recall on open, recall on data access
    let end = Instant::now() + Duration::from_secs(1);
    let (mut items, mut bytes, mut all) = (0u64, 0u64, true);
    let mut below: Vec<PathBuf> = vec![];
    let mut now = fs::read_dir(folder).ok()?;
    let mut is_top = true;
    loop {
        for entry in now.by_ref().flatten() {
            if is_top { items += 1 }
            // From the list itself, no file is opened.
            let Ok(facts) = entry.metadata() else { continue };
            if facts.is_file() { bytes += facts.len() } else if facts.is_dir() && facts.file_attributes() & CLOUD == 0 { below.push(entry.path()) }
            if Instant::now() > end { all = false; break }
        }
        is_top = false;
        now = loop {
            let Some(next) = below.pop().filter(|_| all) else {
                let start = if all { "" } else { "At least " };
                return Some(format!("{start}{items} {}, {}", if items == 1 { "item" } else { "items" }, size(bytes)));
            };
            if let Ok(d) = fs::read_dir(next) { break d }
        };
    }
}

fn size(bytes: u64) -> String {
    if bytes == 1 { return "1 byte".into() }
    if bytes < 1024 { return format!("{bytes} bytes") }
    let (mut n, mut unit) = (bytes as f64, "");
    for u in ["KB", "MB", "GB", "TB"] { if n >= 1000.0 { (n, unit) = (n / 1024.0, u) } }
    if n < 9.95 { format!("{n:.1} {unit}") } else { format!("{n:.0} {unit}") }
}

#[cfg(test)]
#[allow(unsafe_code)]
mod tests {
    use super::*;
    use crate::decode::samples::{self, Folder};
    use mbw_core::geom::{Point, Rect};
    use mbw_win::monitors;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Imaging::{GUID_ContainerFormatJpeg, GUID_ContainerFormatPng};
    use windows::Win32::System::StationsAndDesktops::{CreateDesktopW, DESKTOP_CONTROL_FLAGS, SetThreadDesktop};
    use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext};
    use windows::Win32::UI::Controls::WM_MOUSELEAVE;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::PCWSTR;

    // ---- The worker ----

    fn item(path: &Path) -> Item { Item { path: Some(path.to_owned()), name: path.file_stem().unwrap().to_string_lossy().into(), folder: path.is_dir(), online_only: false, count: 1 } }
    const ROOM: Room = Room { w: 800, h: 600, dpi: 96, fixed: false };
    /// What the worker sends. When a PDF has come, the window is closed.
    fn answers(item: Item, wish: Wish) -> Vec<Content> {
        let all = RefCell::new(vec![]); let t = Instant::now();
        let send = |f: Found| { let Found::Content(c) = f else { panic!("a page that nobody asked for") }; println!("  {:?} {}", t.elapsed(), describe(&c)); all.borrow_mut().push(c) };
        Job { item, wish, room: ROOM }.run(&|| matches!(all.borrow().last(), Some(Content::Pdf(_))), &send); all.into_inner()
    }
    fn describe(c: &Content) -> String {
        match c {
            Content::Picture { image, full, .. } => format!("picture {} x {} of {full:?}", image.w, image.h), Content::Pdf(p) => format!("pdf of {} pages", p.count()),
            Content::Text(d) => format!("text {} lines cut {}", d.lines.len(), d.cut), Content::Media => "media".into(), Content::Loading => "loading".into(), Content::Card { icon, lines } => format!("card {:?} {}", icon.as_ref().map(|i| (i.w, i.h)), lines.join(" | ")),
        }
    }
    fn png(w: u32, h: u32) -> Vec<u8> { samples::picture(&GUID_ContainerFormatPng, w, h, None).unwrap() }
    fn card(c: &Content) -> &[String] { let Content::Card { icon: Some(_), lines } = c else { panic!("{}", describe(c)) }; lines }

    #[test] fn pictures_and_pdf() {
        let d = Folder::new("ql pictures");
        let p = d.file("a.png", png(1600, 800)); let a = answers(item(&p), Wish::All); assert!(matches!(a[..], [Content::Picture { full: (1600, 800), drawing: false, .. }]));
        select::thumbnail(&p, 1024, false).unwrap(); let a = answers(item(&p), Wish::All); assert!(matches!(a[..], [Content::Picture { full: (0, 0), .. }, Content::Picture { image: Image { w: 800, h: 400, .. }, full: (1600, 800), .. }]), "the thumbnail comes first");
        assert!(matches!(answers(item(&p), Wish::Again)[..], [Content::Picture { full: (1600, 800), .. }]), "for another size no thumbnail"); fs::remove_file(&p).unwrap(); assert!(answers(item(&p), Wish::Again).is_empty(), "the good one stays");
        let a = answers(item(&d.file("c.svg", "<svg xmlns='http://www.w3.org/2000/svg' width='40' height='20'/>")), Wish::All); assert!(matches!(a[..], [Content::Picture { full: (40, 20), drawing: true, image: Image { w: 800, h: 400, .. } }]));
        let a = answers(item(&d.file("locked.pdf", samples::pdf(1, true))), Wish::All); assert_eq!(card(&a[0]).last().unwrap(), LOCKED);
        let a = answers(item(&d.file("broken.pdf", &samples::pdf(1, false)[..60])), Wish::All); assert!(card(&a[0]).last().unwrap().contains("damaged"));
        // Its source is never shown as text, even if nothing else can be.
        let a = answers(item(&d.file("no.pdf", "This is only text.")), Wish::All); assert!(card(&a[0]).last().unwrap().contains("damaged"));
        // Letter in 800 x 600: a whole page would be too small, so it goes a little beyond the window.
        let a = answers(item(&d.file("b.pdf", samples::pdf(30, false))), Wish::All); let [Content::Pdf(p)] = &a[..] else { panic!("{}", describe(&a[0])) }; let first = p.image(0).unwrap().unwrap();
        assert_eq!((p.count(), p.spot(0), (first.w, first.h)), (30, (0, 580, 751), (580, 751))); assert!(p.image(1).is_none(), "only the first one is waited for");
    }
    /// The window's side is played here.
    #[test] fn pages_are_drawn_as_they_are_asked_for() {
        let d = Folder::new("ql pages"); let p = d.file("a.pdf", samples::pdf(40, false)); let over = Arc::new(AtomicU32::new(0)); let (tx, rx) = mpsc::channel(); let (stop, job) = (over.clone(), Job { item: item(&p), wish: Wish::All, room: ROOM });
        let worker = std::thread::spawn(move || job.run(&|| stop.load(Relaxed) != 0, &|f| { let _ = tx.send(f); })); let next = |ms| rx.recv_timeout(Duration::from_millis(ms)).ok();
        let Some(Found::Content(Content::Pdf(mut pages))) = next(30_000) else { panic!() }; assert!(next(100).is_none(), "nobody has asked yet");
        // Three questions at once: after the page that it works on, only the last one matters, and no page comes twice.
        let h = 600; for page in [5, 12, 30] { pages.request(pages.spot(page).0, h) }
        let mut came = vec![]; while let Some(f) = next(if came.is_empty() { 30_000 } else { 1500 }) { let Found::Page(n, image) = f else { panic!() }; let i = image.unwrap(); assert_eq!((i.w, i.h), (580, 751)); let red = samples::CORNERS[n as usize % 3]; let at = ((400 * i.w + 100) * 4) as usize; assert_eq!([i.bgra[at + 2], i.bgra[at + 1], i.bgra[at]], red, "page {n}"); came.push(n); pages.put(n, Some(i), pages.spot(30).0, h) }
        println!("{came:?}"); assert!(came.ends_with(&[30, 31, 29]) && came.len() <= 4, "{came:?}"); pages.request(pages.spot(30).0, h); assert!(next(200).is_none());
        // The window shows something else: the thread ends, and with it the decoder.
        drop(pages); worker.join().unwrap(); assert_eq!(over.load(Relaxed), 0);
    }
    #[test] fn facts_come_at_once_and_the_kind_later() {
        let d = Folder::new("ql facts"); let p = d.file("a.png", png(30, 20)); let all = RefCell::new(vec![]); find_facts(&p, &|f| all.borrow_mut().push(f)); let all = all.into_inner(); println!("{all:?}");
        assert_eq!(all.len(), 2); assert!(all[0].kind.is_none() && !all[1].kind.as_ref().unwrap().is_empty()); assert_eq!(Facts { kind: None, ..all[1].clone() }, all[0]); assert_eq!((all[0].name.as_str(), all[0].size.clone().unwrap()), ("a.png", size(fs::metadata(&p).unwrap().len()))); assert!(all[0].modified.is_some());
        let all = RefCell::new(vec![]); find_facts(&d.0.join("gone.txt"), &|f| all.borrow_mut().push(f)); assert!(all.borrow().iter().all(|f| f.name == "gone.txt" && f.size.is_none() && f.modified.is_none()));
    }
    #[test] fn texts_and_others() {
        let d = Folder::new("ql others");
        assert!(matches!(&answers(item(&d.file("a.rs", "fn a() {}\n")), Wish::All)[..], [Content::Text(t)] if t.lines == ["fn a() {}"] && !t.cut));
        assert!(matches!(&answers(item(&d.file("b.ts", "let a = 1;")), Wish::All)[..], [Content::Text(_)]), "TypeScript"); assert!(matches!(&answers(item(&d.file("c.jpg", "no picture")), Wish::All)[..], [Content::Text(_)]));
        assert!(matches!(&answers(item(&d.file("big.log", vec![b'a'; TEXT_BYTES as usize + 1])), Wish::All)[..], [Content::Text(t)] if t.cut && t.lines[0].len() as u64 == TEXT_BYTES && t.lines[1..] == ["", "Only the first 2 MB are shown."])); assert!(matches!(&answers(item(&d.file("just.log", vec![b'a'; TEXT_BYTES as usize])), Wish::All)[..], [Content::Text(t)] if !t.cut && t.lines.len() == 1));
        for (name, data, lines) in [("empty.txt", &b""[..], "0 bytes"), ("x.zip", b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0", "22 bytes"), ("zero after the start.txt", &[vec![b'a'; 5000], vec![0; 1000]].concat(), "5.9 KB"), ("letter.rtf", br"{\rtf1\ansi Dear Sir}", "21 bytes")] {
            let a = answers(item(&d.file(name, data)), Wish::All); let l = card(&a[0]); assert_eq!((l[0].as_str(), l[2].as_str(), l.len()), (name.rsplit_once('.').unwrap().0, lines, 4), "{l:?}");
        }
        // Not a file at all, several, not here, gone.
        let pc = Item { path: None, name: "This PC".into(), folder: true, online_only: false, count: 1 }; assert_eq!(card(&answers(pc, Wish::All)[0]), ["This PC"]);
        let p = d.file("d.txt", "text"); let a = answers(Item { count: 3, ..item(&p) }, Wish::All); assert_eq!(card(&a[0]).last().unwrap(), "1 of 3");
        let a = answers(Item { online_only: true, ..item(&p) }, Wish::All); assert!(a.len() == 1 && card(&a[0]).last().unwrap() == "Not downloaded");
        let a = answers(item(&d.0.join("gone.txt")), Wish::All); assert_eq!((card(&a[0])[0].as_str(), card(&a[0]).last().unwrap().as_str()), ("gone", "This file is gone."));
        use std::os::windows::fs::OpenOptionsExt; let alone = File::options().read(true).share_mode(0).open(&p).unwrap(); assert_eq!(card(&answers(item(&p), Wish::All)[0]).last().unwrap(), LOCKED); drop(alone);
        // Nothing is sent for a request that is no longer wanted.
        Job { item: item(&p), wish: Wish::All, room: ROOM }.run(&|| true, &|_| panic!("sent"));
    }
    #[test] fn folders_are_counted() {
        let d = Folder::new("ql folder"); d.file("a", vec![1; 1000]); fs::create_dir_all(d.0.join("in/deep")).unwrap(); d.file("in/b", vec![1; 500]); d.file("in/deep/c", vec![1; 548]);
        assert_eq!(contents(&d.0).unwrap(), "2 items, 2.0 KB"); assert_eq!(contents(&d.0.join("in/deep")).unwrap(), "1 item, 548 bytes"); assert_eq!(contents(&d.0.join("no")), None);
        let a = answers(item(&d.0), Wish::All); assert_eq!(a.len(), 2); assert_eq!(card(&a[1])[2], "2 items, 2.0 KB"); assert_eq!((card(&a[0]).len(), card(&a[1]).len()), (3, 4));
    }
    #[test] fn sizes_and_media() {
        for (n, want) in [(0, "0 bytes"), (1, "1 byte"), (1023, "1023 bytes"), (1024, "1.0 KB"), (10_200, "10 KB"), (1_020_000, "996 KB"), (1_024_000, "1.0 MB"), (5 << 30, "5.0 GB"), (u64::MAX, "16777216 TB")] { assert_eq!(size(n), want) }
        let film = |at: usize, size: usize| { let mut b = vec![0u8; 500]; b[at] = 0x47; b[at + size] = 0x47; b };
        for (name, head, want) in [("a.MP4", vec![], true), ("a.mp3", vec![], true), ("a.ts", b"let".to_vec(), false), ("a.ts", film(0, 188), true), ("a.mts", film(4, 192), true), ("a.mts", film(4, 188), false), ("a.txt", film(0, 188), false), ("mp3", vec![], false), ("a.", vec![], false)] { assert_eq!(is_media(Path::new(name), &head), want, "{name}") }
    }
    /// Eight files on a drive that is gone were enough to block all others, because their facts took a place each as well.
    #[test] fn facts_take_no_place_away_from_reading() { samples::in_own_process("agent::ql::tests::files_can_be_read_while_no_facts_come", &Folder::new("ql places").file("a.txt", "text")) }
    #[test] #[ignore = "started by the test before it"] fn files_can_be_read_while_no_facts_come() {
        let Some(file) = std::env::var_os("MBW_TEST_FILE") else { return }; let file = Path::new(&file); let facts = || { let all = RefCell::new(vec![]); find_facts(file, &|f| all.borrow_mut().push(f)); all.into_inner().pop().unwrap() };
        assert!(facts().size.is_some() && facts().kind.is_some()); for _ in 0..16 { assert_eq!(within(&FACTS, Duration::ZERO, || std::thread::sleep(Duration::from_secs(60))), None) }
        let none = facts(); assert!(none.name == "a.txt" && none.size.is_none() && none.kind.is_none(), "all places are taken: {none:?}"); assert_eq!(with_file(file, |p| fs::read(p).unwrap()), Some(b"text".to_vec()));
    }
    #[test] fn slow_things_are_left_alone() {
        let t = Instant::now(); assert_eq!(within(&READING, Duration::from_millis(50), || std::thread::sleep(Duration::from_secs(5))), None); assert!(t.elapsed() < Duration::from_secs(4)); assert_eq!(within(&READING, PATIENCE, || 5), Some(5));
    }

    // ---- The whole thing, in a window that nobody sees ----

    /// On a desktop of its own, where windows can be shown without disturbing anybody.
    pub(super) fn on_own_desktop(name: &str, f: impl FnOnce() + Send + 'static) {
        mbw_win::launch::harden_process(false); // as in the agent: thumbnails and films must work with it
        let name = mbw_win::wide(name);
        std::thread::spawn(move || {
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); SetThreadDesktop(CreateDesktopW(PCWSTR(name.as_ptr()), PCWSTR::null(), None, DESKTOP_CONTROL_FLAGS(0), 0x1000_0000, None).unwrap()).unwrap(); }
            f()
        }).join().unwrap()
    }
    struct Stage { q: QuickLook, reports: Rc<RefCell<Vec<bool>>>, front: Rc<Cell<Front>>, selected: Rc<RefCell<Option<Item>>>, asked: Rc<Cell<u32>>, mail: mpsc::Receiver<QlMsg>, /** What the workers find is kept here, as if they were slow. */ kept: Option<Vec<QlMsg>>, explorer: Win }
    thread_local! { static POINTER: Cell<Option<Point>> = const { Cell::new(None) }; }
    impl Stage {
        fn new() -> Stage {
            let explorer = pump::window(WS_EX_NOACTIVATE, WS_POPUP, "front").unwrap();
            let (tx, mail) = mpsc::channel(); let (reports, front, selected, asked): (Rc<RefCell<Vec<bool>>>, _, _, _) = (Rc::default(), Rc::new(Cell::new(Front::Folder(explorer))), Rc::default(), Rc::new(Cell::new(0)));
            let (r, f, a) = (Rc::clone(&reports), front.clone(), asked.clone());
            let mut q = QuickLook::with(Outside { is_open: Box::new(move |o| r.borrow_mut().push(o)), answer: Arc::new(move |m| { let _ = tx.send(m); }), ask: Box::new(move || a.set(a.get() + 1)), front: Box::new(move || f.get()) });
            q.view.as_mut().unwrap().pointer = || POINTER.get();
            Stage { q, reports, front, selected, asked, mail, kept: None, explorer }
        }
        fn select(&self, path: &Path) { *self.selected.borrow_mut() = Some(item(path)) }
        /// Does what the agent does, until `done` or for this long.
        fn run(&mut self, limit_ms: u64, done: impl Fn(&Stage) -> bool) -> bool {
            let end = Instant::now() + Duration::from_millis(limit_ms);
            while Instant::now() < end {
                if self.asked.replace(0) > 0 { let s = self.selected.borrow().clone(); self.q.on_msg(QlMsg::Selection(s)) }
                while let Ok(m) = self.mail.try_recv() { match &mut self.kept { Some(k) if !matches!(m, QlMsg::Selection(_)) => k.push(m), _ => self.q.on_msg(m) } }
                let mut m = MSG::default();
                while unsafe { PeekMessageW(&mut m, None, 0, 0, PM_REMOVE) }.as_bool() {
                    let answer = if m.message >= WM_USER || m.message == WM_TIMER { self.q.on_window(m.hwnd.into(), m.message, m.wParam.0, m.lParam.0) } else { None };
                    if answer.is_none() { unsafe { DispatchMessageW(&m); } }
                }
                if done(self) { return true }
                std::thread::sleep(Duration::from_millis(5));
            }
            false
        }
        /// For what must happen. How fast it is depends on the PC, so only something that never comes fails here.
        fn wait(&mut self, done: impl Fn(&Stage) -> bool) -> bool { self.run(30_000, done) }
        fn view(&self) -> &View { self.q.view.as_ref().unwrap() }
        fn window(&self) -> Option<Rect> { let w = self.view().w.h(); let mut r = RECT::default(); unsafe { GetWindowRect(w, &mut r).unwrap(); IsWindowVisible(w).as_bool().then_some(Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom }) } }
        fn send(&mut self, m: u32, wp: usize, x: i32, y: i32) { let w = self.view().w; self.q.on_window(w, m, wp, (y << 16 | x & 0xFFFF) as isize); }
        /// The workers are fast again. What they have found so far arrives now, if `wanted`.
        fn go_on(&mut self, wanted: impl Fn(&QlMsg) -> bool) { for m in self.kept.take().unwrap() { if wanted(&m) { self.q.on_msg(m) } } }
        fn open(&mut self, path: &Path, shows: &str) { self.select(path); if !self.q.open { self.q.op(QuickLookOp::Toggle) } assert!(self.wait(|s| s.shows().starts_with(shows)), "{} instead of {shows}", self.shows()) }
        fn wheel(&mut self, delta: i32) { self.send(WM_MOUSEWHEEL, (delta as u32 as usize) << 16, 0, 0) }
        /// Presses the left button at the first place and moves to the others. With `up` it is let go at the last one.
        fn pull(&mut self, way: &[(i32, i32)], up: bool) {
            // Places are counted from the window as it is at that moment, as Windows does it.
            let r = self.window().unwrap(); self.send(WM_LBUTTONDOWN, 0, way[0].0, way[0].1); let mut last = way[0];
            for p in way { let now = self.window().unwrap(); last = (p.0 + r.left - now.left, p.1 + r.top - now.top); self.send(WM_MOUSEMOVE, 0, last.0, last.1); } if up { self.send(WM_LBUTTONUP, 0, last.0, last.1) }
        }
        fn point_nowhere(&self) { POINTER.set(None) }
        fn dpi(&self) -> i32 { monitors::of_window(self.view().w).dpi as i32 }
        fn px(&self, n: i32) -> i32 { view::px(n, self.dpi() as u32) }
        /// Puts the pointer on the info icon of the window as it is now, or into its middle.
        fn point(&mut self, at_icon: bool) { let r = self.window().unwrap(); let (x, y) = if at_icon { (r.width() - self.px(22), self.px(18)) } else { (r.width() / 2, r.height() / 2) }; POINTER.set(Some(Point { x: r.left + x, y: r.top + y })); self.send(WM_MOUSEMOVE, 0, x, y) }
        /// The info panel, if it can be seen.
        fn panel(&self) -> Option<Rect> { let i = &self.view().info; let mut r = RECT::default(); unsafe { GetWindowRect(i.w.h(), &mut r).unwrap(); assert_eq!(IsWindowVisible(i.w.h()).as_bool(), i.visible); } i.visible.then_some(Rect { left: r.left, top: r.top, right: r.right, bottom: r.bottom }) }
        /// Pages of the PDF that are drawn.
        fn pages(&self) -> Vec<u32> { let Content::Pdf(p) = &self.view().content else { return vec![] }; (0..p.count()).filter(|n| p.image(*n).flatten().is_some()).collect() }
        fn click(&mut self, x: i32, y: i32) { self.send(WM_LBUTTONDOWN, 0, x, y); self.send(WM_LBUTTONUP, 0, x, y) }
        fn shows(&self) -> String { describe(&self.view().content) }
    }

    #[test] fn follows_the_selection_and_closes() {
        on_own_desktop("MacButWindows.ql.follow", || {
            let d = Folder::new("ql follow"); let (a, b, t) = (d.file("a.png", png(300, 200)), d.file("b.pdf", samples::pdf(3, false)), d.file("c.txt", "some text\n".repeat(500)));
            let mut s = Stage::new();
            // Nothing selected, or another program in front: nothing happens.
            s.q.op(QuickLookOp::Toggle); assert!(!s.run(200, |s| s.q.open || s.window().is_some()) || !s.run(100, |s| s.q.open)); s.front.set(Front::Other); s.q.op(QuickLookOp::Toggle); assert!(!s.q.open); s.front.set(Front::Folder(s.explorer)); assert!(s.reports.borrow().is_empty());
            s.select(&a); let t0 = Instant::now(); s.q.op(QuickLookOp::Toggle); assert!(s.wait(|s| s.window().is_some())); println!("open after {:?}", t0.elapsed());
            assert!(s.wait(|s| s.shows() == format!("picture {} x {} of (300, 200)", s.px(300), s.px(200))), "{}", s.shows());
            // Once at the start, then once a second.
            { let (n, r) = (t0.elapsed().as_millis() as usize / 990 + 1, s.reports.borrow()); assert!((1..=n).contains(&r.len()) && r.iter().all(|r| *r), "{r:?}, {n} at most"); }
            let (r, m) = (s.window().unwrap(), monitors::of_window(s.explorer)); println!("{r:?} on {:?}", m.work);
            assert!(r.left >= m.work.left && r.right <= m.work.right && r.top >= m.work.top && r.bottom <= m.work.bottom); assert!(((r.left + r.right) - (m.work.left + m.work.right)).abs() <= 2, "centred"); assert_eq!(r.width(), s.px(300).max(s.px(360)) + 2 * s.px(6));
            unsafe { let h = s.view().w.h(); let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(h, GWL_EXSTYLE) as u32); assert!(ex.contains(WS_EX_TOPMOST | WS_EX_NOACTIVATE)); assert_ne!(GetForegroundWindow(), h); let mut a = 0; GetWindowDisplayAffinity(h, &mut a).unwrap(); assert_eq!(a, 0, "it may be in screenshots") }

            // The next file, by the arrow key.
            s.select(&b); s.q.op(QuickLookOp::SelectionMayHaveMoved); assert!(s.wait(|s| s.shows() == "pdf of 3 pages"), "{}", s.shows());
            let r = s.window().unwrap(); assert!(r.height() > m.work.height() * 9 / 10 && r.height() > r.width()); assert_eq!(s.pages()[0], 0, "it opens with its first page"); assert!(s.wait(|s| s.pages() == [0, 1]), "the next one is drawn in advance");
            // The wheel moves pixels, small steps add up, and with Control it does nothing.
            let step = s.px(100); s.wheel(-120); assert_eq!(s.view().offset, step); for _ in 0..4 { s.wheel(-30) } assert_eq!(s.view().offset, 2 * step); s.wheel(240); assert_eq!(s.view().offset, 0); s.wheel(120); assert_eq!(s.view().offset, 0); s.send(WM_MOUSEWHEEL, (-120i32 as u32 as usize) << 16 | 8, 0, 0); assert_eq!(s.view().offset, 0);
            for _ in 0..40 { s.wheel(-1200) } let end = s.view().offset; s.wheel(-1200); assert_eq!(s.view().offset, end); assert!(s.wait(|s| s.pages() == [0, 1, 2])); assert_eq!(s.window().unwrap(), r, "its size stays");

            // Without a hint it is noticed as well. A deselection changes nothing.
            s.select(&t); assert!(s.wait(|s| s.shows().starts_with("text 500 lines"))); *s.selected.borrow_mut() = None; assert!(!s.run(400, |s| s.window().is_none()));
            assert!(s.wait(|s| s.reports.borrow().len() >= 3)); assert!(s.reports.borrow().iter().all(|r| *r));
            let (n, since) = (s.reports.borrow().len(), Instant::now()); assert!(s.wait(|s| s.reports.borrow().len() > n) && since.elapsed() < Duration::from_secs(3), "after 3 s without a report the engine takes the keys back");
            // For a moment no window is in front, then another program.
            s.front.set(Front::Nobody); assert!(!s.run(400, |s| s.window().is_none())); s.front.set(Front::Other); assert!(s.wait(|s| s.window().is_none() && !s.q.open)); assert_eq!(s.reports.borrow().last(), Some(&false));
            let n = s.reports.borrow().len(); s.run(1200, |_| false); assert_eq!(s.reports.borrow().len(), n, "all is quiet");

            // The key, the close button, and the engine's order.
            s.front.set(Front::Desktop(s.explorer)); s.select(&t);
            for how in 0..4 {
                s.q.op(QuickLookOp::Toggle); assert!(s.wait(|s| s.window().is_some()), "{how}");
                match how { 0 => s.q.op(QuickLookOp::Toggle), 1 => s.click(20, 18), 2 => s.q.op(QuickLookOp::Close), _ => s.send(WM_CLOSE, 0, 0, 0) }
                assert!(s.window().is_none() && !s.q.open && s.reports.borrow().last() == Some(&false), "{how}");
            }
            // Closed before the answer has come.
            s.q.op(QuickLookOp::Toggle); s.q.op(QuickLookOp::Toggle); assert!(!s.run(500, |s| s.window().is_some()));
            // Closed: no thread is left that has the file or a decoder, and no image.
            s.open(&b, "pdf"); assert!(Arc::strong_count(&s.q.out.answer) > 1); s.q.op(QuickLookOp::Close); assert!(s.wait(|s| Arc::strong_count(&s.q.out.answer) == 1)); assert_eq!(s.shows(), "card None "); fs::remove_file(&b).unwrap();
        })
    }
    /// A folder keeps the size of a card, whatever was shown before.
    #[test] fn cards_and_contents_have_sizes_of_their_own() {
        on_own_desktop("MacButWindows.ql.sizes2", || {
            let d = Folder::new("ql sizes"); let (pdf, t) = (d.file("b.pdf", samples::pdf(3, false)), d.file("c.txt", "some text\n".repeat(500))); let mut s = Stage::new(); let size = |s: &Stage| { let r = s.window().unwrap(); (r.width(), r.height()) };
            s.open(&d.0, "card Some"); let card = (s.px(560), s.px(244)); assert_eq!(size(&s), card); s.open(&pdf, "pdf"); let whole = size(&s); assert!(whole.1 > 2 * card.1);
            s.pull(&[(whole.0 - 2, whole.1 - 2), (whole.0 - 40, whole.1 - 100), (whole.0 + 98, whole.1 - 202)], true); let hand = size(&s); assert_eq!(hand, (whole.0 + 100, whole.1 - 200));
            // Its pages are drawn again in the new size: a wider window means bigger print.
            let width = |s: &Stage| { let Content::Pdf(p) = &s.view().content else { return 0 }; p.image(0).flatten().map_or(0, |i| i.w as i32) }; let paper = hand.0 - 2 * s.px(6); assert!(s.wait(|s| width(s) == paper), "{} {paper}", width(&s));
            s.open(&d.0, "card Some"); assert_eq!(size(&s), card); s.open(&t, "text"); assert_eq!(size(&s), hand); s.open(&d.0, "card Some"); s.pull(&[(card.0 - 2, 100), (card.0 + 98, 100)], true); assert_eq!(size(&s), (card.0 + 100, card.1)); s.open(&pdf, "pdf"); assert_eq!(size(&s), hand, "the size of a card means nothing here"); s.open(&d.0, "card Some"); assert_eq!(size(&s), card);
            s.q.op(QuickLookOp::Close); s.open(&pdf, "pdf"); assert_eq!(size(&s), whole, "after closing, everything is as at first");
        })
    }
    #[test] fn a_slow_file_does_not_make_the_window_jump() {
        on_own_desktop("MacButWindows.ql.slow", || {
            let d = Folder::new("ql slow"); let (t, a, b, small) = (d.file("a.txt", "some text\n".repeat(500)), d.file("b.png", png(500, 1000)), d.file("c.png", png(600, 400)), d.file("d.png", png(700, 380))); let mut s = Stage::new(); s.point_nowhere();
            select::thumbnail(&small, 256, false).unwrap(); let content = |m: &QlMsg| matches!(m, QlMsg::Found { .. }); let kept = |s: &Stage| s.kept.as_ref().unwrap().iter().filter(|m| content(m)).count();
            // No window yet: after a while the small card.
            s.kept = Some(vec![]); s.select(&a); s.q.op(QuickLookOp::Toggle); assert!(!s.run(200, |s| s.window().is_some())); assert!(s.wait(|s| s.window().is_some())); assert!(s.shows().ends_with("b | Loading\u{2026}")); assert_eq!(s.view().facts.name, "b.png", "what is known already");
            assert!(s.wait(|s| kept(s) == 1)); s.go_on(|_| true); assert!(s.shows().ends_with("of (500, 1000)"));
            // A window with contents keeps its size. The old one stays for a moment, with its own facts.
            s.open(&t, "text"); let r = s.window().unwrap(); assert!(s.wait(|s| s.view().facts.kind.is_some())); s.kept = Some(vec![]); s.select(&b); s.run(250, |_| false); assert!(s.shows().starts_with("text") && s.view().facts.name == "a.txt");
            assert!(s.wait(|s| s.shows() == "loading")); assert_eq!((s.window().unwrap(), s.view().facts.name.as_str()), (r, "c.png")); assert!(s.wait(|s| kept(s) == 1)); s.go_on(|_| true); assert!(s.shows().ends_with("of (600, 400)")); let (own, before) = (s.window().unwrap(), s.view().facts.clone()); assert!(own.width() < r.width() && own.height() < r.height());
            // With a thumbnail: not before the time is over, and then it neither makes the window bigger nor smaller.
            s.kept = Some(vec![]); s.select(&small); assert!(s.wait(|s| kept(s) == 2)); let all = s.kept.replace(vec![]).unwrap(); let (mut thumbnail, mut rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|m| matches!(m, QlMsg::Found { found: Found::Content(Content::Picture { full: (0, 0), .. }), .. }));
            assert_eq!(thumbnail.len(), 1); s.q.on_msg(thumbnail.remove(0)); assert!(s.shows().ends_with("of (600, 400)")); assert_eq!(s.view().facts, before); assert!(s.wait(|s| s.shows().ends_with("of (0, 0)"))); assert_eq!(s.window().unwrap(), own); s.kept.as_mut().unwrap().append(&mut rest); s.go_on(|_| true); assert!(s.shows().ends_with("of (700, 380)"));
            let last = s.window().unwrap(); s.q.op(QuickLookOp::Close);
            // The same into a new window.
            s.kept = Some(vec![]); s.q.op(QuickLookOp::Toggle); assert!(s.wait(|s| kept(s) == 2)); let all = s.kept.take().unwrap(); let mut last_one = None; for m in all { if matches!(m, QlMsg::Found { found: Found::Content(Content::Picture { full: (700, 380), .. }), .. }) { last_one = Some(m) } else { s.q.on_msg(m) } }
            assert!(s.wait(|s| s.shows().ends_with("of (0, 0)"))); let first = s.window().unwrap(); assert!(first.width() <= last.width() && first.height() <= last.height(), "{first:?} {last:?}"); s.q.on_msg(last_one.unwrap()); assert_eq!(s.window().unwrap(), last);
        })
    }
    /// A key every 150 ms, and no file comes in time. Name and thumbnail go along with the user all the same.
    #[test] fn steps_through_slow_files_do_not_show_the_old_one_for_ever() {
        on_own_desktop("MacButWindows.ql.steps", || {
            let d = Folder::new("ql steps"); let first = d.file("first.txt", "text"); let files: Vec<_> = (0..8).map(|i| { let p = d.file(&format!("{i}.png"), png(400 + i, 300)); select::thumbnail(&p, 256, false).unwrap(); p }).collect(); let mut s = Stage::new(); s.point_nowhere(); s.open(&first, "text"); s.kept = Some(vec![]);
            for f in &files { s.select(f); s.q.op(QuickLookOp::SelectionMayHaveMoved); s.run(150, |_| false); let all = s.kept.replace(vec![]).unwrap(); for m in all { if !matches!(m, QlMsg::Found { found: Found::Content(Content::Picture { full: (1.., _), .. }), .. }) { s.q.on_msg(m) } } }
            assert!(!s.shows().starts_with("text") && s.view().facts.name != "first.txt", "{} of {}", s.shows(), s.view().facts.name);
        })
    }
    #[test] fn a_file_that_never_came_leaves_nothing_behind() {
        on_own_desktop("MacButWindows.ql.never", || {
            let d = Folder::new("ql never"); let (t, a, b) = (d.file("a.txt", "text"), d.file("b.png", png(700, 380)), d.file("c.txt", "other")); select::thumbnail(&a, 256, false).unwrap(); let mut s = Stage::new(); s.point_nowhere(); s.open(&t, "text"); s.kept = Some(vec![]);
            let is_thumbnail = |m: &QlMsg| matches!(m, QlMsg::Found { found: Found::Content(Content::Picture { full: (0, 0), .. }), .. }); s.select(&a); assert!(s.wait(|s| s.kept.as_ref().unwrap().iter().any(is_thumbnail))); s.go_on(is_thumbnail); assert!(s.q.held.is_some()); s.kept = Some(vec![]);
            s.select(&b); assert!(s.wait(|s| !s.q.waiting)); assert_eq!((s.shows().as_str(), s.view().facts.name.as_str()), ("loading", "c.txt"), "not the thumbnail of the file before it");
        })
    }
    #[test] fn changes_by_hand_while_the_next_file_is_on_its_way() {
        on_own_desktop("MacButWindows.ql.meanwhile", || {
            let d = Folder::new("ql meanwhile"); let (a, t, p, q) = (d.file("a.png", png(1800, 1200)), d.file("b.txt", "text"), d.file("c.pdf", samples::pdf(9, false)), d.file("d.pdf", samples::pdf(9, false))); let mut s = Stage::new(); s.point_nowhere();
            // The old picture is wanted in another size no more: that would stop the new file.
            s.open(&a, "picture"); s.kept = Some(vec![]); s.select(&t); assert!(s.wait(|s| s.q.waiting && s.kept.as_ref().unwrap().iter().any(|m| matches!(m, QlMsg::Found { .. })))); let r = s.window().unwrap(); s.pull(&[(r.width() - 2, r.height() - 2), (r.width() - 102, r.height() - 102)], true); s.go_on(|_| true); assert!(s.shows().starts_with("text"), "{}", s.shows());
            // A document that comes while the mouse holds the window begins at its beginning.
            s.open(&p, "pdf"); for _ in 0..3 { s.wheel(-1200) } assert!(s.view().offset > 0); s.pull(&[(300, 18)], false); s.select(&q); assert!(s.wait(|s| s.view().facts.name == "d.pdf")); assert_eq!(s.view().offset, 0); s.send(WM_LBUTTONUP, 0, 300, 18); assert_eq!(s.view().offset, 0);
        })
    }
    #[test] fn a_whole_web_page_can_be_read() {
        on_own_desktop("MacButWindows.ql.long", || {
            let d = Folder::new("ql long"); let (a, b) = (d.file("a.png", png(300, 4000)), d.file("b.png", png(300, 4050))); let mut s = Stage::new(); s.point_nowhere(); s.open(&a, "picture"); let shown = |s: &Stage, w: i32, h: i32| s.shows() == format!("picture {} x {} of (300, {h})", s.px(w), s.px(h * w / 300));
            assert!(s.wait(|s| shown(s, 300, 4000)), "{}", s.shows()); let r = s.window().unwrap(); s.wheel(-1200); let before = s.view().offset; assert_eq!(before, s.px(1000));
            // Twice as wide: a picture for that size comes, and the place is the same.
            let (x, y) = (r.width() - 2, r.height() / 2); let wide = 2 * s.px(300) + 2 * s.px(6); s.pull(&[(x, y), (x + wide - r.width(), y)], true); assert!(s.wait(|s| shown(s, 600, 4000)), "{}", s.shows()); assert!((s.view().offset - 2 * before).abs() <= 1); s.open(&b, "picture"); assert!(s.wait(|s| shown(s, 600, 4050))); assert_eq!(s.view().offset, 0);
        })
    }
    #[test] fn answers_and_facts_of_another_file_are_ignored() {
        on_own_desktop("MacButWindows.ql.late", || {
            let d = Folder::new("ql late"); let (a, b, pdf) = (d.file("a.png", png(300, 200)), d.file("b.png", png(400, 300)), d.file("c.pdf", samples::pdf(9, false))); let mut s = Stage::new();
            // Facts that come before the content wait for it.
            s.open(&a, "picture"); s.kept = Some(vec![]); s.select(&b); let facts = |s: &Stage| s.kept.as_ref().unwrap().iter().filter(|m| matches!(m, QlMsg::Facts { .. })).count(); assert!(s.wait(|s| facts(s) == 2 && s.kept.as_ref().unwrap().len() > 2)); let all = s.kept.take().unwrap(); let (facts, found): (Vec<_>, Vec<_>) = all.into_iter().partition(|m| matches!(m, QlMsg::Facts { .. }));
            for m in facts { s.q.on_msg(m) } assert_eq!(s.view().facts.name, "a.png"); for m in found { s.q.on_msg(m) } assert!(s.shows().ends_with("of (400, 300)")); assert!(s.view().facts.name == "b.png" && s.view().facts.kind.is_some(), "{:?}", s.view().facts);
            // Late ones of the last file, and a late picture of it.
            let (look, request) = (s.q.look, s.q.newest.load(Relaxed)); s.open(&pdf, "pdf"); let shown = s.view().facts.clone(); s.q.on_msg(QlMsg::Facts { look, facts: Facts { name: "old".into(), ..Default::default() } }); s.q.on_msg(QlMsg::Found { request, found: Found::Content(Content::Loading) }); s.q.on_msg(QlMsg::Found { request, found: Found::Page(0, None) });
            assert_eq!((s.view().facts.name.as_str(), s.shows().as_str()), ("c.pdf", "pdf of 9 pages")); assert!(s.pages().contains(&0)); assert_eq!(shown.name, "c.pdf");
            // Pages of a document do not bring back its beginning. One that failed stays white, and the others are asked for all the same.
            assert!(s.wait(|s| s.pages().len() == 2)); for _ in 0..3 { s.wheel(-1200) } let offset = s.view().offset; let request = s.q.newest.load(Relaxed); s.q.on_msg(QlMsg::Found { request, found: Found::Page(7, None) }); assert_eq!(s.view().offset, offset); assert!(s.wait(|s| s.pages().len() >= 4)); assert_eq!(s.view().offset, offset);
            for _ in 0..40 { s.wheel(-1200) } assert!(s.wait(|s| s.pages().ends_with(&[8]))); assert!(!s.pages().contains(&7));
            // After closing nothing arrives, also not in a preview that is opened again.
            let (look, request) = (s.q.look, s.q.newest.load(Relaxed)); s.q.op(QuickLookOp::Close); let late = |s: &mut Stage| { s.q.on_msg(QlMsg::Facts { look, facts: Facts { name: "old".into(), ..Default::default() } }); s.q.on_msg(QlMsg::Found { request, found: Found::Content(Content::Loading) }) }; late(&mut s); assert!(s.window().is_none()); s.kept = Some(vec![]); s.q.op(QuickLookOp::Toggle); late(&mut s); assert!(s.window().is_none() && s.view().facts == Facts::default());
            // Closed before there was anything to show, and the timer's message was on its way already.
            assert!(s.wait(|s| s.q.waiting)); s.q.op(QuickLookOp::Close); s.send(WM_TIMER, SLOW, 0, 0); assert!(s.window().is_none() && s.view().facts == Facts::default());
        })
    }
    #[test] fn the_info_panel_comes_and_goes_with_the_pointer() {
        on_own_desktop("MacButWindows.ql.info2", || {
            let d = Folder::new("ql info"); let (a, b, pdf) = (d.file("a.png", png(300, 200)), d.file("b.png", png(310, 200)), d.file("c.pdf", samples::pdf(9, false))); let mut s = Stage::new(); let shown = |s: &Stage| s.panel().is_some();
            s.point_nowhere(); s.open(&a, "picture"); assert!(s.wait(|s| s.view().facts.kind.is_some())); assert!(!s.run(300, shown)); let (r, work) = (s.window().unwrap(), monitors::of_window(s.explorer).work);
            // Not at once, below the icon, inside the work area, never in front.
            let t = Instant::now(); s.point(true); assert!(!shown(&s)); assert!(s.wait(shown)); assert!(t.elapsed().as_millis() >= 100); let p = s.panel().unwrap(); assert_eq!((p.right, p.top), (r.right - s.px(6), r.top + s.px(34) + s.px(6))); assert_eq!(p.intersect(&work), Some(p));
            unsafe { let h = s.view().info.w.h(); assert_ne!(GetForegroundWindow(), h); let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(h, GWL_EXSTYLE) as u32); assert!(ex.contains(WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_LAYERED)); }
            // It goes at once: to another place in the window, out of the window, with a press elsewhere. A click on the icon changes nothing.
            s.point(false); assert!(!shown(&s)); s.point(true); assert!(s.wait(shown)); s.send(WM_MOUSELEAVE, 0, 0, 0); assert!(!shown(&s)); s.point(true); assert!(s.wait(shown)); let (x, y) = (r.width() - s.px(22), s.px(18)); s.click(x, y); assert!(shown(&s)); s.point(false); s.point(true); s.send(WM_LBUTTONDOWN, 0, x, y); assert!(s.wait(shown), "also under a slow click"); s.send(WM_LBUTTONUP, 0, x, y); assert!(shown(&s)); s.send(WM_LBUTTONDOWN, 0, 200, 18); assert!(!shown(&s)); s.send(WM_LBUTTONUP, 0, 200, 18);
            // Left within the first moment: no panel, also not later.
            s.point(true); s.point(false); assert!(!s.run(400, shown)); s.point(true); s.send(WM_MOUSELEAVE, 0, 0, 0); assert!(!s.run(400, shown));
            // The next file under a resting pointer: its facts, at the new place.
            s.point(true); assert!(s.wait(shown)); let before = s.panel().unwrap(); s.open(&b, "picture 388 x 250 of (310"); assert!(shown(&s)); assert_eq!(s.view().facts.name, "b.png"); assert!((s.panel().unwrap().right - before.right).abs() <= s.px(8));
            // The icon is somewhere else now: gone.
            s.open(&pdf, "pdf"); assert!(!shown(&s)); s.point(true); assert!(s.wait(shown)); let top = s.panel().unwrap();
            // Scrolling draws it again, for the number of the page. It comes back only then.
            pump::hide(s.view().info.w); for _ in 0..4 { s.wheel(-1200) } assert!(shown(&s)); assert_eq!(s.panel().unwrap().top, top.top);
            // Closed while it is open, and in the moment before it opens. A message of the timer that comes too late does nothing.
            s.q.op(QuickLookOp::Close); assert!(!shown(&s)); s.send(WM_TIMER, 2, 0, 0); assert!(!s.run(300, shown)); s.open(&pdf, "pdf"); assert!(!s.run(300, shown), "it was not moved there"); s.point(true); s.q.op(QuickLookOp::Close); assert!(!s.run(400, shown));
            // Opened again with the pointer on the icon: Windows tells the new window about it.
            s.open(&pdf, "pdf"); s.point(true); assert!(s.wait(shown)); s.open(&d.0, "card Some"); assert!(!shown(&s)); s.point(true); assert!(!s.run(400, shown), "a card says everything itself");
        })
    }
    /// From the key until the window shows it, with a selection that is known at once. Every file is new to Windows' thumbnails.
    #[test] #[ignore = "measures; needs --release and a quiet PC"] fn how_long_opening_takes() {
        on_own_desktop("MacButWindows.ql.opening", || {
            let d = Folder::new("ql opening"); let mut s = Stage::new(); let report: Vec<_> = (0..12).map(view::tests::page_of_text).collect();
            let bgr = |file: Vec<u8>| -> Vec<u8> { file[54..].chunks(4).flat_map(|p| [p[0], p[1], p[2]]).collect() }; let photo = samples::encode(&GUID_ContainerFormatJpeg, 4000, 3000, &bgr(view::tests::photo(4000, 3000)), None).unwrap(); let web_page = samples::encode(&GUID_ContainerFormatPng, 1280, 9000, &bgr(view::tests::web_page()), None).unwrap();
            for (name, bytes) in [("report", samples::pdf_of(&report, false)), ("photo", photo), ("web page", web_page), ("text", "some words in a line\n".repeat(20_000).into_bytes())] {
                let ending = match name { "report" => "pdf", "photo" => "jpg", "web page" => "png", _ => "txt" }; let mut times: Vec<_> = (0..7).map(|i| {
                    let p = d.file(&format!("{name}{i}.{ending}"), &bytes); s.select(&p); let t = Instant::now(); s.q.op(QuickLookOp::Toggle); assert!(s.wait(|s| s.window().is_some() && !s.shows().starts_with("card"))); let t = t.elapsed(); s.q.op(QuickLookOp::Close); assert!(s.wait(|s| Arc::strong_count(&s.q.out.answer) == 1)); t
                }).collect(); times.sort(); println!("{name:8} {:6} KB: middle {:?}, worst {:?}", bytes.len() >> 10, times[3], times[6]);
            }
        })
    }
    /// Only with two monitors.
    #[test] fn dragged_to_another_monitor() {
        on_own_desktop("MacButWindows.ql.monitors", || {
            let all = monitors::all(); let d = Folder::new("ql monitors"); let pdf = d.file("b.pdf", samples::pdf(3, false)); let mut s = Stage::new(); s.open(&pdf, "pdf"); let here = monitors::of_window(s.view().w); let Some(there) = all.iter().find(|m| m.handle != here.handle).copied() else { println!("only one monitor"); return };
            let first = s.window().unwrap(); let to = |s: &Stage, m: &monitors::Monitor| { let r = s.window().unwrap(); (m.work.left + m.work.width() / 2 - r.left, m.work.top + 300 - r.top) }; let x = first.width() / 2;
            // It gets the size for that monitor, and all of it can be seen.
            s.wheel(-1200); let way = to(&s, &there); s.pull(&[(x, 18), way], true); let now = s.window().unwrap(); println!("{first:?} on {} dpi, {now:?} on {} dpi", here.dpi, there.dpi); assert_eq!(monitors::of_window(s.view().w), there); assert_eq!(now.intersect(&there.work), Some(now)); assert!(now.height() > there.work.height() * 9 / 10); assert!(s.view().offset > 0);
            let way = to(&s, &here); s.pull(&[(now.width() / 2, 18), way], true); let back = s.window().unwrap(); assert_eq!((back.width(), back.height()), (first.width(), first.height()));
            // On the same monitor it stays where it is put, also half outside.
            let y = back.height() / 2; s.pull(&[(300, 18), (300, 18 + y)], true); assert_eq!(s.window().unwrap(), Rect { top: back.top + y, bottom: back.bottom + y, ..back });
        })
    }
    #[test] fn moved_and_resized_by_hand() {
        on_own_desktop("MacButWindows.ql.move", || {
            let d = Folder::new("ql move"); let (a, t) = (d.file("a.png", png(3000, 1500)), d.file("c.txt", "some text\n".repeat(500))); let mut s = Stage::new();
            s.open(&a, "picture"); let r = s.window().unwrap(); println!("{r:?} {}", s.shows()); assert!(s.shows().ends_with("of (3000, 1500)"));
            // Smaller by the lower right corner, then moved by the title.
            s.pull(&[(r.width() - 3, r.height() - 3), (r.width() - 503, r.height() - 303)], true); let small = s.window().unwrap(); assert_eq!(small, Rect { right: r.right - 500, bottom: r.bottom - 300, ..r });
            let x = small.width() / 2 - 40; s.pull(&[(x, 18), (x + 60, 18 + 40)], true); let moved = s.window().unwrap(); assert_eq!((moved.left - small.left, moved.top - small.top, moved.width(), moved.height()), (60, 40, small.width(), small.height()));
            // While the mouse holds it, new content does not change its size. Afterwards it does.
            s.pull(&[(x, 18)], false); s.q.view.as_mut().unwrap().show(s.explorer, "x", Content::Card { icon: None, lines: vec![] }); assert_eq!(s.window().unwrap(), moved); s.send(WM_LBUTTONUP, 0, x, 18); let card = s.window().unwrap(); assert_eq!((card.width(), card.height()), (s.px(560), s.px(244)));
            // The next file keeps both.
            s.open(&t, "text"); let now = s.window().unwrap(); assert!((now.left - moved.left).abs() <= 1 && (now.top - moved.top).abs() <= 1 && now.width() == moved.width() && now.height() == moved.height(), "{now:?} {moved:?}");
            // Reading on, by wheel and by scroll bar, whose thumb follows the pointer.
            s.wheel(-120); assert_eq!(s.view().offset, s.px(100)); for _ in 0..12 { s.wheel(-1) } assert_eq!(s.view().offset, s.px(100) + s.px(100) / 10, "small steps add up");
            let (x, y) = (now.width() - s.px(12), now.height() - 20); s.send(WM_LBUTTONDOWN, 0, x, (now.height() + s.px(36) - s.px(6)) / 2); let middle = s.view().offset; s.send(WM_MOUSEMOVE, 0, x, y + 500); let end = s.view().offset; s.send(WM_MOUSEMOVE, 0, x, -500); assert_eq!(s.view().offset, 0); s.send(WM_MOUSEMOVE, 0, x, y + 500); s.send(WM_LBUTTONUP, 0, x, y);
            assert_eq!((s.view().offset, end), (end, 500 * s.px(22) + 2 * s.px(18) - (now.height() - s.px(36) - s.px(6)))); assert!((middle - end / 2).abs() < end / 50, "{middle} {end}"); s.wheel(-1200); assert_eq!(s.view().offset, end); s.wheel(30_000); assert_eq!(s.view().offset, 0);
            // While the mouse holds the window, the wheel does nothing.
            s.pull(&[(300, 18)], false); s.wheel(-120); assert_eq!(s.view().offset, 0); s.send(WM_LBUTTONUP, 0, 300, 18);
            // A bigger window gets a sharper picture, but only once, and only if there is one.
            s.open(&a, "picture"); assert!(s.shows().ends_with("of (3000, 1500)")); let (before, n) = (s.shows(), s.q.newest.load(Relaxed)); let r = s.window().unwrap(); s.pull(&[(r.width() - 3, r.height() - 3), (r.width() + 197, r.height() + 97)], true); assert!(s.wait(|s| s.shows() != before)); println!("{before} -> {}", s.shows()); s.run(200, |_| false); assert_eq!(s.q.newest.load(Relaxed), n + 1);
            let r = s.window().unwrap(); fs::remove_file(&a).unwrap(); let before = s.shows(); s.pull(&[(r.width() - 3, r.height() - 3), (r.width() - 103, r.height() - 53)], true); assert!(s.wait(|s| Arc::strong_count(&s.q.out.answer) == 1)); s.run(200, |_| false); assert_eq!((s.shows(), s.q.newest.load(Relaxed)), (before, n + 2), "the file is gone, the picture stays"); s.click(300, 100); assert_eq!(s.q.newest.load(Relaxed), n + 2);
            // Windows takes the mouse away in the middle of a pull.
            let r = s.window().unwrap(); s.pull(&[(r.width() - 3, 200), (r.width() + 47, 200)], false); s.send(WM_CAPTURECHANGED, 0, 0, 0); let wide = s.window().unwrap(); assert_eq!(wide.width(), r.width() + 50); s.send(WM_MOUSEMOVE, 0, 100, 100); assert_eq!(s.window().unwrap(), wide);
        })
    }
    #[test] fn sound_and_film() {
        on_own_desktop("MacButWindows.ql.media", || {
            let d = Folder::new("ql media"); let (wav, bad, t) = (d.file("a.wav", media::tests::wav()), d.file("b.mp3", vec![0; 500]), d.file("c.txt", "text"));
            let mp4 = d.0.join("d.mp4"); let film = media::tests::mp4(&mp4).is_ok(); let mut s = Stage::new();
            let playing = |s: &Stage| s.view().player().map(|p| p.progress());
            s.select(&wav); s.q.op(QuickLookOp::Toggle); assert!(s.wait(|s| playing(s).is_some_and(|p| p.at > 0.1)), "{}", s.shows()); s.run(500, |_| false); println!("{} {:?}", s.shows(), playing(&s)); assert!(s.wait(|s| s.shows().contains("| 16 KB |")), "the card stays, and the sound goes on: {}", s.shows());
            // The bar is below the card: pause, seek, go on.
            let r = s.window().unwrap(); let dpi = s.dpi(); let y = r.height() - 22 * dpi / 96;
            s.click(20 * dpi / 96, y); assert!(s.wait(|s| playing(s).unwrap().paused)); s.click(r.width() / 2, y); assert!(s.wait(|s| playing(s).unwrap().at > 0.7));
            // It goes on, and is quiet as soon as another file is chosen. What cannot be played says so.
            s.click(20 * dpi / 96, y); assert!(s.wait(|s| !playing(s).unwrap().paused)); s.kept = Some(vec![]); s.select(&bad); assert!(s.wait(|s| s.q.waiting)); assert!(s.run(300, |s| playing(s).unwrap().paused), "it is still heard"); s.go_on(|_| true);
            assert!(s.wait(|s| s.shows().contains("cannot play")), "{}", s.shows()); assert!(s.view().player().is_none());
            if film {
                s.select(&mp4); assert!(s.wait(|s| s.shows() == "media" && playing(s).is_some_and(|p| p.at > 0.3)), "{}", s.shows()); s.run(500, |_| false); assert_eq!(s.shows(), "media", "the card that comes later is not wanted");
                let r = s.window().unwrap(); println!("film in {r:?}"); assert_eq!((r.width(), r.height()), (s.px(360) + 2 * s.px(6), s.px(180) + s.px(36) + s.px(44) + s.px(6))); // 320 is less than the smallest window
                s.click(r.width() / 2, r.height() / 2); assert!(s.wait(|s| playing(s).unwrap().paused), "a click on the film");
            }
            s.select(&t); assert!(s.wait(|s| s.shows().starts_with("text"))); assert!(s.view().player().is_none());
            s.select(&wav); assert!(s.wait(|s| playing(s).is_some())); s.q.op(QuickLookOp::Close); assert!(s.view().player().is_none());
        })
    }
}
