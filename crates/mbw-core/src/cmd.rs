//! What the engine asks other threads to do. `Copy`, so the hook thread never allocates.
use crate::key::Chord;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cmd {
    /// The on/off shortcut was pressed.
    Toggle,
    /// The settings window asked for a shortcut and this was pressed. Not checked yet.
    Recorded(Chord),
    Switch(SwitchOp),
    /// cmd+backtick. The first press after Command went down takes a snapshot of the windows.
    Cycle { back: bool },
    /// Command was released after at least one `Cycle`.
    CycleEnd,
    QuitApp, CloseWindow, Minimize, HideApp,
    Lock, ForceQuit, AppSettings,
    /// The Eject key: the window that ejects drives, and with Control the one that asks about restart, sleep and shutdown.
    EjectDrives, PowerDialog,
    /// Come when nothing of their shortcut is held any more, or letting go of it would wake the PC at once.
    DisplaysOff, Sleep,
    /// In 64ths of the full range. 4 is one normal step, 1 is a fine step.
    Brightness(i8),
    Shot { area: bool, clipboard: bool },
    Overlay(OverlayKey),
    QuickLook(QuickLookOp),
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SwitchOp { Open { back: bool }, /** `repeat`: the key is being held, so stop at the end of the row. */ Step { back: bool, repeat: bool }, Quit, Hide, Cancel, Commit }
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum OverlayKey { SpaceDown, SpaceUp, Esc }
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum QuickLookOp { Toggle, Close, SelectionMayHaveMoved }
