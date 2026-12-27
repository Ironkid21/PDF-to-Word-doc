//! Starting helper programs from a windowed application.

use std::{ffi::OsStr, process::{Command, Stdio}};

/// A command that opens no console window and never shares our input.
///
/// The conversion worker keeps reading its input pipe for "cancel" while it
/// works. A helper that inherits that pipe can stall on it, so helpers get an
/// empty input instead.
pub fn quiet_command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    command.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}
