#![windows_subsystem = "windows"]
//! One program, several processes (DESIGN section 2). The first argument says which one this is.

// The files that DESIGN 14.3 names allow it for themselves, in their first lines.
#![deny(unsafe_code)]
mod agent;
mod decode;
mod engine;
mod guard;
mod install;
mod pc;
mod ui;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role<'a> { Guard(guard::Start), Engine(&'a str), Agent, Decoder([&'a str; 4]), Settings, ForceQuit, Eject, Power, Install, Uninstall }
impl<'a> Role<'a> {
    fn from(args: &[&'a str]) -> Option<Role<'a>> {
        Some(match *args {
            [] => Role::Guard(guard::Start::ByUser),
            ["--task"] => Role::Guard(guard::Start::AtLogin),
            ["--engine", shared] => Role::Engine(shared),
            ["--agent"] => Role::Agent,
            ["--decode", file, section, kind, page] => Role::Decoder([file, section, kind, page]),
            ["--settings"] => Role::Settings,
            ["--force-quit"] => Role::ForceQuit,
            ["--eject"] => Role::Eject,
            ["--power"] => Role::Power,
            ["--install"] => Role::Install,
            ["--uninstall"] => Role::Uninstall,
            _ => return None,
        })
    }
    /// These may run with administrator rights. See `harden_process`.
    fn is_trusted(self) -> bool { matches!(self, Role::Guard(_) | Role::Engine(_) | Role::Install | Role::Uninstall) }
}

/// The role is decided before any toolkit, COM or window is touched.
fn main() {
    // `args` would panic on a file name that is not valid Unicode. No role has such an argument, so it may turn into nonsense and be refused.
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let Some(role) = Role::from(&args) else { std::process::exit(2) };
    mbw_win::launch::harden_process(role.is_trusted());
    let code = match role {
        Role::Guard(how) => guard::run(how),
        Role::Engine(shared) => engine::run(shared),
        Role::Agent => agent::run(),
        Role::Decoder(args) => decode::child(args),
        Role::Settings => ui::settings(),
        Role::ForceQuit => ui::force_quit(),
        Role::Eject => ui::eject(),
        Role::Power => ui::power(),
        Role::Install => install::install(),
        Role::Uninstall => install::uninstall(),
    };
    mbw_win::log::flush(); // here, so that no role can forget it
    std::process::exit(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn arguments_choose_the_role() {
        let is = |args: &[&'static str], role: Role<'static>, trusted: bool| { let r = Role::from(args); assert!(r == Some(role), "{args:?}"); assert!(role.is_trusted() == trusted, "{args:?}") };
        is(&[], Role::Guard(guard::Start::ByUser), true);
        is(&["--task"], Role::Guard(guard::Start::AtLogin), true);
        is(&["--engine", "123"], Role::Engine("123"), true);
        is(&["--install"], Role::Install, true);
        is(&["--uninstall"], Role::Uninstall, true);
        // The helpers show the user's files and start programs, so they must not get the strict rules for folder links.
        is(&["--agent"], Role::Agent, false);
        is(&["--decode", "1", "2", "png", "0"], Role::Decoder(["1", "2", "png", "0"]), false);
        is(&["--settings"], Role::Settings, false);
        is(&["--force-quit"], Role::ForceQuit, false);
        is(&["--eject"], Role::Eject, false);
        is(&["--power"], Role::Power, false);
    }
    #[test] fn anything_else_starts_nothing() {
        for args in [&["--Task"][..], &["--engine"], &["--engine", "1", "2"], &["--agent", "x"], &["--decode", "1", "2", "3"], &["C:\\picture.png"], &[""], &["--settings", "--install"], &["--eject", "E:"], &["--power", "--restart"], &["--restart"]] { assert!(Role::from(args).is_none(), "{args:?}") }
    }
}
