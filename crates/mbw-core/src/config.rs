//! The settings file. Input to an elevated process, so: closed enums only, no paths, programs or text to type.
use crate::key::{Chord, Mods, vk};
use serde::{Deserialize, Serialize};

pub const SCHEMA: u32 = 1;
pub const MAX_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TopRow { Media, Function }
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptionChars { Both, Left, Off }
/// The dropdown for Magic Utilities. What each choice means is decided in `driver::Integration`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriverIntegration { /** Work with it while it is there. */ Auto, /** Always expect it. */ MagicUtilities, /** Ignore it. */ Off }
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub schema: u32,
    pub top_row: TopRow,
    pub driver_integration: DriverIntegration,
    pub option_chars: OptionChars,
    pub text_navigation: bool,
    /// cmd+click and cmd+scroll act like Ctrl+click and Ctrl+scroll.
    pub command_mouse: bool,
    pub finder_keys: bool,
    pub quick_look: bool,
    pub screenshots: bool,
    /// Magic Utilities can send the Eject key as Insert. Then every Insert key does what Eject does.
    pub insert_is_eject: bool,
    pub toggle: Chord,
    /// The first-run page has been seen.
    pub welcomed: bool,
}
impl Default for Config {
    fn default() -> Self {
        Config { schema: SCHEMA, top_row: TopRow::Media, driver_integration: DriverIntegration::Auto, option_chars: OptionChars::Both, text_navigation: true, command_mouse: true, finder_keys: true, quick_look: true, screenshots: true, insert_is_eject: true,
            toggle: Chord { mods: Mods::CTRL.or(Mods::OPT).or(Mods::CMD), key: vk::ESC }, welcomed: false }
    }
}

/// Never carries file contents: TOML error texts quote the offending line.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum ConfigError { TooBig, Damaged { line: u32 }, NewerSchema(u32), UnsafeToggle }

impl Config {
    pub fn parse(s: &str) -> Result<Config, ConfigError> {
        if s.len() > MAX_BYTES { return Err(ConfigError::TooBig) }
        let line = |e: &toml::de::Error| e.span().map_or(0, |r| s[..r.start.min(s.len())].matches('\n').count() as u32 + 1);
        let mut t: toml::Table = s.parse().map_err(|e| ConfigError::Damaged { line: line(&e) })?;
        let v = t.get("schema").and_then(|v| v.as_integer()).unwrap_or(SCHEMA as i64);
        if v > SCHEMA as i64 { return Err(ConfigError::NewerSchema(v.min(u32::MAX as i64) as u32)) }
        // Future: if v < 2 { migrate_1_to_2(&mut t) } and so on, in order.
        t.insert("schema".into(), toml::Value::Integer(SCHEMA as i64));
        // One bad value must not cost the user all other settings: it falls back to its default.
        t.retain(|k, v| Config::deserialize(toml::Value::Table([(k.to_string(), v.clone())].into_iter().collect())).is_ok_and(|c| c.check().is_ok()));
        Config::deserialize(toml::Value::Table(t)).map_err(|_| ConfigError::Damaged { line: 0 })
    }
    /// For settings that arrive over the pipe, and for a recorded shortcut. What this accepts can be saved and read back.
    pub fn check(self) -> Result<Config, ConfigError> {
        if self.toggle.is_safe() && !crate::rules::is_taken(self.toggle) { Ok(Config { schema: SCHEMA, ..self }) } else { Err(ConfigError::UnsafeToggle) }
    }
    pub fn to_toml(&self) -> String { toml::to_string(self).expect("plain data") }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn round_trip() {
        for driver_integration in [DriverIntegration::Auto, DriverIntegration::MagicUtilities, DriverIntegration::Off] { for command_mouse in [true, false] { for insert_is_eject in [true, false] {
            let c = Config { option_chars: OptionChars::Left, driver_integration, command_mouse, insert_is_eject, ..Default::default() }; assert_eq!(Config::parse(&c.to_toml()), Ok(c));
        } } }
    }
    /// Files from before the later settings, word for word as the versions of that time wrote them.
    #[test] fn an_older_file_still_loads() {
        let old = "schema = 1\ntop_row = \"function\"\noption_chars = \"left\"\ntext_navigation = false\nfinder_keys = true\nquick_look = true\nscreenshots = true\ntoggle = \"ctrl+option+cmd+esc\"\nwelcomed = true\n";
        assert_eq!(Config::parse(old), Ok(Config { top_row: TopRow::Function, option_chars: OptionChars::Left, text_navigation: false, welcomed: true, ..Default::default() }));
        let second = "schema = 1\ntop_row = \"media\"\ndriver_integration = \"magic_utilities\"\noption_chars = \"both\"\ntext_navigation = true\ncommand_mouse = false\nfinder_keys = true\nquick_look = true\nscreenshots = false\ntoggle = \"f19\"\nwelcomed = true\n";
        assert_eq!(Config::parse(second), Ok(Config { driver_integration: DriverIntegration::MagicUtilities, command_mouse: false, screenshots: false, toggle: "f19".parse().unwrap(), welcomed: true, ..Default::default() }));
        assert_eq!((Config::default().driver_integration, Config::default().command_mouse, Config::default().insert_is_eject), (DriverIntegration::Auto, true, true));
    }
    #[test] fn names_in_the_file() {
        for (text, want) in [("auto", DriverIntegration::Auto), ("magic_utilities", DriverIntegration::MagicUtilities), ("off", DriverIntegration::Off), ("Magic Utilities", DriverIntegration::Auto)] {
            assert_eq!(Config::parse(&format!("driver_integration = \"{text}\"")).unwrap().driver_integration, want);
        }
    }
    #[test] fn missing_keys_use_defaults_and_unknown_are_ignored() { assert_eq!(Config::parse("later = 1\nquick_look = false").unwrap(), Config { quick_look: false, ..Default::default() }); }
    #[test] fn errors_have_a_line_and_no_content() { assert_eq!(Config::parse("quick_look = true\ntop_row = = x"), Err(ConfigError::Damaged { line: 2 })); assert_eq!(Config::parse("schema = 9"), Err(ConfigError::NewerSchema(9))); }
    #[test] fn one_bad_value_costs_only_itself() {
        for bad in ["toggle = \"ctrl+unknown\"", "toggle = \"ctrl+c\"", "toggle = \"option+cmd+esc\"", "top_row = 5", "option_chars = \"x\"", "driver_integration = true", "driver_integration = \"on\"", "command_mouse = \"no\"", "insert_is_eject = 1", "toggle = \"ctrl+option+tab\""] { assert_eq!(Config::parse(&format!("quick_look = false\n{bad}")).unwrap(), Config { quick_look: false, ..Default::default() }, "{bad}"); }
    }
    #[test] fn what_check_accepts_can_be_read_back() {
        for k in 0..=255u8 { for m in 0..16u8 { if let Ok(c) = (Config { schema: 9, toggle: Chord { mods: Mods(m), key: crate::key::Vk(k) }, ..Default::default() }).check() { assert_eq!(Config::parse(&c.to_toml()), Ok(c)); } } }
    }
}
