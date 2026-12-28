//! Whose top row is it? Drivers such as Magic Utilities can come, go or be switched off while the app runs.
//! Everything that has to know asks `Integration`: the hook (through `Rules`), brightness, battery and the settings window. So they cannot disagree.
use crate::config::{Config, DriverIntegration, TopRow};
use crate::rules::Row;
use serde::{Deserialize, Serialize};

/// The driver that handles the top row of the connected Apple keyboard, from `devices::look`. If there are several, the last one here counts.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default, Serialize, Deserialize)]
pub enum Driver {
    #[default] None,
    /// AppleKeyboardFilter, or a user-mode driver such as MagicFn. We know little about them.
    Other,
    /// Apple's own, from Boot Camp. It leaves F3 to F6 alone, so F3 and F4 stay ours.
    KeyMagic2,
    /// Handles the whole row and fn. Its Mission Control and Launchpad keys arrive as Win+Tab and Ctrl+Alt+Tab.
    MagicUtilities,
}
/// What to do with the Win+Tab and Ctrl+Alt+Tab that Magic Utilities makes of its keys. They are told from typed ones by their speed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DriverChords {
    /// No such driver. Command and Tab at the same moment are a quick hand and open the app switcher.
    Typed,
    /// Task View and the Start menu.
    Act,
    /// They reach Windows as the driver meant them: Task View and Windows' own list of windows.
    LeaveToWindows,
}

/// What the dropdown, the connected keyboard and the switch for standard function keys add up to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Integration {
    /// The driver the app works with: the one that was found, after the dropdown had its say.
    pub driver: Driver,
    pub row: Row,
    pub chords: DriverChords,
    /// Magic Utilities' log and the brightness reports it leaves over may be read. Only while its driver is really there, so an old battery value
    /// disappears together with the driver, and nobody waits for a device that is gone. Never with the dropdown on Off.
    pub may_read: bool,
    /// The dropdown says Magic Utilities, an Apple keyboard is connected, and the driver is not on it. The user has to hear about it.
    pub missing: bool,
    /// The rest is only for the texts.
    apple_keyboard: bool,
    found: Driver,
}
impl Integration {
    /// `apple_keyboard`: one is connected, or we could not find out. `found`: what `devices::look` saw, never the result of an earlier decision.
    pub fn new(c: &Config, apple_keyboard: bool, found: Driver) -> Integration {
        let found = if apple_keyboard { found } else { Driver::None };
        let driver = match c.driver_integration {
            DriverIntegration::Auto => found,
            DriverIntegration::MagicUtilities if apple_keyboard => Driver::MagicUtilities,
            DriverIntegration::MagicUtilities | DriverIntegration::Off => Driver::None,
        };
        let row = match driver {
            _ if !apple_keyboard => Row::Function, // other keyboards do not have these legends
            Driver::MagicUtilities => Row::Function, // an F-key that still arrives was pressed with fn, or with the driver's fn lock
            _ if c.top_row == TopRow::Function => Row::Function,
            Driver::None => Row::Media,
            Driver::Other | Driver::KeyMagic2 => Row::DriverOwned,
        };
        let chords = match (driver, found) {
            (Driver::MagicUtilities, _) => DriverChords::Act,
            (_, Driver::MagicUtilities) => DriverChords::LeaveToWindows,
            _ => DriverChords::Typed,
        };
        let here = found == Driver::MagicUtilities;
        Integration { driver, row, chords, may_read: driver == Driver::MagicUtilities && here, missing: driver == Driver::MagicUtilities && !here, apple_keyboard, found }
    }
    /// The Eject key can arrive, as Insert: only Magic Utilities passes it on, so it has to be chosen and really there.
    pub fn hears_eject(&self) -> bool { self.may_read }
    /// Why the switch for the Insert key changes nothing. Settings shows it greyed, with this next to it.
    pub fn why_no_eject(&self) -> Option<&'static str> {
        match self.found {
            _ if self.hears_eject() => None,
            _ if !self.apple_keyboard => Some(NO_KEYBOARD),
            Driver::MagicUtilities => Some("This does nothing while Magic Utilities is ignored above."),
            _ => Some("Without Magic Utilities, Windows gets no signal from the Eject key."),
        }
    }
    /// The switch for standard function keys does something.
    pub fn switch_works(&self) -> bool { self.why_idle().is_none() }
    /// Why the switch for standard function keys changes nothing: with Magic Utilities chosen, the row is decided before we see a key. Settings shows the switch
    /// greyed, with this next to it.
    pub fn why_idle(&self) -> Option<&'static str> {
        match self.driver {
            _ if self.missing => Some("This does nothing while Magic Utilities is chosen above but not found."),
            Driver::MagicUtilities => Some("Magic Utilities decides this. Hold fn for F1 to F12, or use the fn lock in Magic Utilities."),
            _ => None,
        }
    }
    /// The line below the dropdown.
    pub fn in_words(&self) -> &'static str {
        match (self.driver, self.found, self.row) {
            _ if !self.apple_keyboard => NO_KEYBOARD,
            _ if self.missing => MISSING,
            (Driver::MagicUtilities, ..) => "Magic Utilities was found and handles the top row. If the printed functions stop working, for example because its trial has ended, choose Off.",
            (Driver::None, Driver::MagicUtilities, Row::Media) => "Magic Utilities is installed but ignored. Its brightness keys do nothing, and fn with a key of the top row does what is printed on it. Choose Automatic to use both together.",
            (Driver::None, Driver::MagicUtilities, _) => "Magic Utilities is installed but ignored. Its brightness keys do nothing, and fn with a key of the top row gives F1 to F12. Choose Automatic to use both together.",
            (Driver::None, Driver::None, Row::Media) => "MacButWindows handles the top row itself.",
            (Driver::None, Driver::None, _) => "The top row gives F1 to F12.",
            (Driver::None, _, Row::Media) => "Another driver on the keyboard is ignored: each F-key that it lets through does what is printed on it. Choose Automatic to use both together.",
            (_, _, Row::DriverOwned) => "Another driver handles the top row. MacButWindows only adds Mission Control and Launchpad.",
            _ => "Another driver handles the top row. MacButWindows adds nothing to it.",
        }
    }
}

const NO_KEYBOARD: &str = "This takes effect as soon as an Apple keyboard is connected.";
/// The dropdown, in this order.
pub const TITLE: &str = "Work with Magic Utilities";
pub const CHOICES: [(DriverIntegration, &str); 3] = [(DriverIntegration::Auto, "Automatic"), (DriverIntegration::MagicUtilities, "Magic Utilities"), (DriverIntegration::Off, "Off")];
/// Also good as a tray notification at the moment `missing` becomes true: the settings window is rarely open then. Another driver may be there instead, and
/// the switch for standard function keys may be on, so it does not say what the row does now.
pub const MISSING: &str = "Magic Utilities was not found on your Apple keyboard, so what is printed on the top row may not work. Choose Automatic in the settings, and MacButWindows takes over.";

#[cfg(test)]
mod tests {
    use super::*;
    use DriverIntegration::{Auto, Off};
    const FOUND: [Driver; 4] = [Driver::None, Driver::Other, Driver::KeyMagic2, Driver::MagicUtilities];
    fn go(driver_integration: DriverIntegration, top_row: TopRow, apple: bool, found: Driver) -> Integration { Integration::new(&Config { driver_integration, top_row, ..Default::default() }, apple, found) }

    /// Every dropdown choice, every driver, both positions of the switch.
    #[test] fn the_whole_table() {
        use {Driver::*, DriverChords::*, Row::*};
        let mu = DriverIntegration::MagicUtilities;
        for (choice, found, driver, row, chords, may_read, missing) in [
            (Auto, None, None, Media, Typed, false, false),
            (Auto, Other, Other, DriverOwned, Typed, false, false),
            (Auto, KeyMagic2, KeyMagic2, DriverOwned, Typed, false, false),
            (Auto, MagicUtilities, MagicUtilities, Function, Act, true, false),
            (mu, None, MagicUtilities, Function, Act, false, true),
            (mu, Other, MagicUtilities, Function, Act, false, true),
            (mu, KeyMagic2, MagicUtilities, Function, Act, false, true),
            (mu, MagicUtilities, MagicUtilities, Function, Act, true, false),
            (Off, None, None, Media, Typed, false, false),
            (Off, Other, None, Media, Typed, false, false),
            (Off, KeyMagic2, None, Media, Typed, false, false),
            (Off, MagicUtilities, None, Media, LeaveToWindows, false, false),
        ] {
            let want = Integration { driver, row, chords, may_read, missing, apple_keyboard: true, found };
            assert_eq!(go(choice, TopRow::Media, true, found), want, "{choice:?} {found:?}");
            assert_eq!(go(choice, TopRow::Function, true, found), Integration { row: Function, ..want }, "{choice:?} {found:?}, standard function keys");
        }
    }
    #[test] fn without_an_apple_keyboard_nothing_is_expected() {
        for (choice, _) in CHOICES { for found in FOUND { for row in [TopRow::Media, TopRow::Function] {
            assert_eq!(go(choice, row, false, found), Integration { driver: Driver::None, row: Row::Function, chords: DriverChords::Typed, may_read: false, missing: false, apple_keyboard: false, found: Driver::None });
        } } }
    }
    /// Never a dead row without a word, never a word about a driver that is not there, and nothing that is untrue in one position of the switch. Each phrase
    /// stands exactly where it is true.
    #[test] fn every_state_has_its_words() {
        for (choice, name) in CHOICES { for found in FOUND { for top_row in [TopRow::Media, TopRow::Function] { for apple in [true, false] {
            let i = go(choice, top_row, apple, found); let words = i.in_words(); let at = format!("{name}, {found:?}, {top_row:?}, Apple keyboard {apple}: {words}");
            let says = |part: &str, when: bool| assert_eq!(words.contains(part), apple && when, "{part:?} in {at}");
            let (mu, other, ignored) = (found == Driver::MagicUtilities, matches!(found, Driver::KeyMagic2 | Driver::Other), choice == Off);
            assert_eq!(words == "This takes effect as soon as an Apple keyboard is connected.", !apple, "{at}");
            says("was not found", i.missing); says("may not work", i.missing); says("Magic Utilities", i.missing || mu);
            says("found and handles", mu && !ignored); says("installed but ignored", mu && ignored); says("brightness keys do nothing", mu && ignored);
            // Who does the printed functions, and whether anybody does.
            says("MacButWindows handles the top row itself", found == Driver::None && i.row == Row::Media); says("does what is printed", found != Driver::None && i.row == Row::Media);
            says("only adds Mission Control and Launchpad", i.row == Row::DriverOwned);
            says("F1 to F12", ignored && mu && top_row == TopRow::Function || found == Driver::None && !i.missing && top_row == TopRow::Function);
            says("Another driver handles", other && !i.missing && i.row != Row::Media); says("adds nothing", other && !i.missing && top_row == TopRow::Function);
            // The way out, wherever there is something to get out of.
            says("Choose Automatic", i.missing || ignored && (mu || other && top_row == TopRow::Media)); says("choose Off", mu && !ignored);
        } } } }
    }
    #[test] fn the_switch_is_greyed_exactly_when_it_changes_nothing() {
        for (choice, name) in CHOICES { for found in FOUND {
            let (media, function) = (go(choice, TopRow::Media, true, found), go(choice, TopRow::Function, true, found)); assert_eq!(media.why_idle(), function.why_idle());
            assert_eq!(media.switch_works(), media != function, "{name} {found:?}"); assert_eq!(media.switch_works(), media.in_words() != function.in_words(), "{name} {found:?}: and the line above says so");
            // Hold fn is only good advice if there is somebody who hears fn.
            let why = media.why_idle().unwrap_or(""); assert_eq!((why.contains("Hold fn"), why.contains("not found")), (media.may_read, media.missing), "{name} {found:?}");
        } }
    }
    /// Eject comes only from a Magic Utilities that is there and not ignored. In every other state the switch is greyed and says the reason that is true.
    #[test] fn eject_needs_magic_utilities() {
        for (choice, name) in CHOICES { for found in FOUND { for top_row in [TopRow::Media, TopRow::Function] { for apple in [true, false] {
            let i = go(choice, top_row, apple, found); let at = format!("{name} {found:?} {apple}"); let there = apple && found == Driver::MagicUtilities;
            assert_eq!(i.hears_eject(), there && choice != Off, "{at}"); let why = i.why_no_eject().unwrap_or("");
            assert_eq!((why.is_empty(), why.contains("ignored above"), why.contains("no signal"), why.contains("as soon as an Apple keyboard")), (there && choice != Off, there && choice == Off, apple && !there, !apple), "{at}");
        } } } }
    }
    #[test] fn magic_utilities_counts_before_any_other_driver() { assert_eq!(FOUND.iter().max(), Some(&Driver::MagicUtilities)); assert!(Driver::KeyMagic2 > Driver::Other && Driver::Other > Driver::None); }
}
