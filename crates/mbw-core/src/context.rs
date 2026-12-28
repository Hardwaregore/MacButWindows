//! Where a key press would land. The Windows side reads class names, this file decides what they mean.

/// Fixed-size ASCII copy of a window class or file name, so the hook thread does not allocate.
#[derive(Clone, Copy)]
pub struct Name { len: u8, buf: [u8; 64] }
impl Name {
    pub const EMPTY: Name = Name { len: 0, buf: [0; 64] };
    /// Lower-cases. Non-ASCII becomes '?'. Longer names are cut, so they match nothing in the tables.
    pub fn from_utf16(s: &[u16]) -> Name {
        let mut n = Name::EMPTY;
        for (d, c) in n.buf.iter_mut().zip(s) { *d = if *c < 128 { (*c as u8).to_ascii_lowercase() } else { b'?' }; n.len += 1; }
        n
    }
    pub fn as_str(&self) -> &str { std::str::from_utf8(&self.buf[..self.len as usize]).unwrap_or("") }
}

/// What kind of control has the focus.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    /// File list of an Explorer window.
    Items,
    Desktop,
    /// File list of an Open or Save dialog.
    DialogItems,
    /// Folder tree of an Explorer window or a file dialog.
    Tree,
    /// Any other list or tree. Select-and-delete would act on its items.
    List,
    /// A classic menu is open.
    Menu,
    /// A classic `Edit` control: dialogs, rename boxes. Ctrl+Backspace is not reliable there.
    ClassicEdit,
    /// Everything else. Treated as ordinary typing.
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AppKind {
    /// Nothing known. cmd+W closes the window.
    Normal,
    /// Closes a tab or document with Ctrl+W.
    Tabs,
    /// A standard dialog, whichever program it belongs to.
    Dialog,
    /// Shows mostly lists in which Delete does damage: Task Manager, Registry Editor, Photos.
    Tool,
    /// Blender and games: Option and Control belong to the program.
    OwnKeys,
    WindowsTerminal, Console, Mintty, OtherTerminal,
    /// VS Code and relatives, Claude: an editor with a terminal inside that we cannot tell apart.
    CodeEditor, Claude,
    /// Visual Studio. As above, but other keys for tabs.
    VisualStudio,
    Excel, Mail, /** Like `Mail`, but Ctrl+F forwards the message there. */ Outlook, Firefox, Chromium, Explorer,
    /// IntelliJ IDEA and its relatives. Like `Normal`, but Ctrl+Y deletes the line there.
    JetBrains,
    /// Windows' own, new or classic. Like `Normal`, but Clear is Esc there.
    Calculator,
}
impl AppKind {
    pub fn is_terminal(self) -> bool { matches!(self, AppKind::WindowsTerminal | AppKind::Console | AppKind::Mintty | AppKind::OtherTerminal) }
}

/// All names lower case. `parent` is the direct parent of the focused window, `root` its top-level window.
pub fn classify_place(focus: &str, parent: &str, root: &str, menu_open: bool) -> Place {
    if menu_open { return Place::Menu }
    if matches!(focus, "directuihwnd" | "syslistview32") && parent == "shelldll_defview" {
        match root { "cabinetwclass" => return Place::Items, "progman" | "workerw" => return Place::Desktop, "#32770" => return Place::DialogItems, _ => {} }
    }
    if focus == "systreeview32" && (root == "cabinetwclass" || (root == "#32770" && parent == "namespacetreecontrol")) { return Place::Tree }
    // .NET wraps the standard names: "WindowsForms10.SysListView32.app.0.141b42a_r6_ad1".
    let name = focus.strip_prefix("windowsforms10.").map_or(focus, |r| r.split(".app").next().unwrap_or(r));
    const LISTS: [&str; 7] = ["listview", "treeview", "listbox", "combolbox", "directuihwnd", "stringtree", "datagrid"];
    if name == "edit" { Place::ClassicEdit } else if LISTS.iter().any(|l| name.contains(l)) { Place::List } else { Place::Other }
}

/// `class` is the foreground window's class, `exe` the file name, without folder, of the program inside: a Store app's window belongs to Windows' own
/// `ApplicationFrameHost.exe`. Both lower case.
pub fn classify_app(class: &str, exe: &str) -> AppKind {
    match class {
        "cascadia_hosting_window_class" => return AppKind::WindowsTerminal,
        "consolewindowclass" => return AppKind::Console,
        "mintty" => return AppKind::Mintty,
        "ghost_windowclass" | "glfw30" | "unrealwindow" | "unitywndclass" | "sdl_app" => return AppKind::OwnKeys, // Blender, then the usual game frameworks
        "cabinetwclass" | "progman" | "workerw" => return AppKind::Explorer,
        "#32770" => return AppKind::Dialog,
        _ => {}
    }
    match exe {
        "windowsterminal.exe" => AppKind::WindowsTerminal,
        "alacritty.exe" | "wezterm-gui.exe" | "putty.exe" | "kitty.exe" => AppKind::OtherTerminal,
        "code.exe" | "code - insiders.exe" | "cursor.exe" | "windsurf.exe" | "vscodium.exe" => AppKind::CodeEditor,
        "claude.exe" => AppKind::Claude,
        "devenv.exe" => AppKind::VisualStudio,
        "excel.exe" => AppKind::Excel,
        "calculatorapp.exe" | "calculator.exe" | "calc.exe" | "win32calc.exe" => AppKind::Calculator,
        "outlook.exe" | "olk.exe" => AppKind::Outlook,
        "thunderbird.exe" => AppKind::Mail,
        "idea64.exe" | "pycharm64.exe" | "webstorm64.exe" | "clion64.exe" | "rider64.exe" | "goland64.exe" | "phpstorm64.exe" | "studio64.exe" => AppKind::JetBrains,
        "blender.exe" => AppKind::OwnKeys,
        "taskmgr.exe" | "regedit.exe" | "mmc.exe" | "photos.exe" => AppKind::Tool,
        "firefox.exe" => AppKind::Firefox,
        "chrome.exe" | "msedge.exe" | "brave.exe" | "vivaldi.exe" => AppKind::Chromium,
        "notepad.exe" | "obsidian.exe" | "winword.exe" | "powerpnt.exe" | "onenote.exe" | "miktex-texworks.exe" | "notepad++.exe" | "sublime_text.exe" | "acrobat.exe" | "acrord32.exe" | "sumatrapdf.exe" => AppKind::Tabs,
        _ => AppKind::Normal,
    }
}

/// Everything the engine may ask about the outside world. Called only for events that need it.
pub trait Env {
    fn place(&mut self) -> Place;
    fn app(&mut self) -> AppKind;
    /// Any value that changes when the focused window changes.
    fn focus_id(&mut self) -> u64;
    /// What Windows believed about this key before the current event.
    fn sys_down(&self, vk: crate::key::Vk) -> bool;
    fn caps_lock(&self) -> bool;
    /// The screenshot overlay covers the screen.
    fn overlay_active(&self) -> bool;
    fn quick_look_open(&self) -> bool;
    /// The settings window is waiting for a shortcut.
    fn recording(&self) -> bool;
    /// The window under the pointer would not get a click from us, because it has higher rights.
    fn refuses_clicks(&mut self) -> bool;
    /// How far the pointer may move, to each side, before a click becomes a drag.
    fn drag_distance(&self) -> (i32, i32);
    /// The program in front is dragging something with Windows' drag and drop. True as well if we cannot find out.
    fn dragging(&mut self) -> bool;
    /// The title of the window in front is that of a table in Google Sheets. Asked only when Clear is pressed in a browser.
    fn sheet(&mut self) -> bool;
}
/// Browsers show "Budget - Google Sheets", then their own name or nothing. The title is only compared, never kept.
pub fn names_a_sheet(title: &[u16]) -> bool {
    const NAME: &[u8] = b" - Google Sheets";
    let is = |t: &[u16], s: &[u8]| t.len() >= s.len() && t.iter().zip(s).all(|(a, b)| *a == *b as u16);
    (0..title.len()).any(|i| is(&title[i..], NAME) && { let rest = &title[i + NAME.len()..]; rest.is_empty() || is(rest, b" - ") || rest.starts_with(&[0x20, 0x2014, 0x20]) || is(rest, b" and ") }) // Edge: "and 3 more pages"
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn titles_of_google_sheets() {
        let is = |t: &str| names_a_sheet(&t.encode_utf16().collect::<Vec<_>>());
        for t in ["Budget - Google Sheets", "Budget - Google Sheets \u{2014} Mozilla Firefox", "Budget - Google Sheets \u{2014} Mozilla Firefox Private Browsing", "a - b - Google Sheets - Google Chrome", "\u{1F600} - Google Sheets - Brave", "x - Google Sheets and 3 more pages - Personal - Microsoft\u{200B} Edge"] { assert!(is(t), "{t}") }
        for t in ["", "Google Sheets", "Google Sheets - Google Chrome", "How to use Google Sheets - YouTube \u{2014} Mozilla Firefox", "Tips - Google Sheets: part 2 - Google Chrome", "Budget - Google Docs \u{2014} Mozilla Firefox", "Budget - Google Sheet"] { assert!(!is(t), "{t}") }
    }
    #[test] fn places() {
        assert_eq!(classify_place("directuihwnd", "shelldll_defview", "cabinetwclass", false), Place::Items);
        assert_eq!(classify_place("edit", "ctrlnotifysink", "cabinetwclass", false), Place::ClassicEdit); // rename box
        assert_eq!(classify_place("inputsitewindowclass", "microsoft.ui.content.desktopchildsitebridge", "cabinetwclass", false), Place::Other); // search, address bar
        assert_eq!(classify_place("directuihwnd", "shelldll_defview", "cabinetwclass", true), Place::Menu);
        assert_eq!(classify_place("directuihwnd", "shelldll_defview", "somethingnew", false), Place::List);
        assert_eq!(classify_place("systreeview32", "namespacetreecontrol", "#32770", false), Place::Tree);
        assert_eq!(classify_place("syslistview32", "x", "regedit_regedit", false), Place::List);
        assert_eq!(classify_place("windowsforms10.syslistview32.app.0.141b42a_r6_ad1", "x", "y", false), Place::List);
        assert_eq!(classify_place("windowsforms10.edit.app.0.141b42a_r6_ad1", "x", "y", false), Place::ClassicEdit);
    }
    #[test] fn calculators() {
        for exe in ["calculatorapp.exe", "calculator.exe", "calc.exe", "win32calc.exe"] { for class in ["applicationframewindow", "calcframe"] { assert_eq!(classify_app(class, exe), AppKind::Calculator); } }
        assert_eq!(classify_app("applicationframewindow", "applicationframehost.exe"), AppKind::Normal); // any other Store app, or one that is still starting
    }
    #[test] fn mail_programs_are_not_all_the_same() { for (exe, want) in [("outlook.exe", AppKind::Outlook), ("olk.exe", AppKind::Outlook), ("thunderbird.exe", AppKind::Mail), ("rider64.exe", AppKind::JetBrains)] { assert_eq!(classify_app("x", exe), want); } }
    #[test] fn names() { let w: Vec<u16> = "CabinetWClass".encode_utf16().collect(); assert_eq!(Name::from_utf16(&w).as_str(), "cabinetwclass"); assert_eq!(Name::from_utf16(&[65; 200]).as_str().len(), 64); }
}
