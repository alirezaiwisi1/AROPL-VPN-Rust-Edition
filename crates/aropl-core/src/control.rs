//! How the interface asks the platform for the tunnel, and how the platform
//! says where it got to.
//!
//! The interface and the VPN service live in the same process but in two
//! libraries, so they cannot share a variable. They share two small files in
//! the data directory instead: the interface writes what it wants, the
//! service writes what happened. Both sides only ever read a whole file that
//! was written in one call, which is why no lock is needed.

use std::fs;
use std::io;
use std::path::Path;

/// What the interface wants: `on` or `off`.
pub const WANT_FILE: &str = "tunnel.want";
/// Where the service says the tunnel got to.
pub const STATE_FILE: &str = "tunnel.state";

/// Where the tunnel is, as the service reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// Nothing was asked for, or it was switched off.
    Off,
    /// Asked for, and the platform is bringing the interface up.
    Starting,
    /// The interface is up and carrying traffic.
    On,
    /// It could not start; the text is why, for the user.
    Failed(String),
}

impl State {
    /// The file's text, without a trailing newline.
    pub fn encode(&self) -> String {
        match self {
            State::Off => "off".to_string(),
            State::Starting => "starting".to_string(),
            State::On => "on".to_string(),
            State::Failed(e) => format!("error: {e}"),
        }
    }

    /// The state a file's text stands for, or `None` for anything else: a
    /// half-written or unknown file is not a state to act on.
    pub fn decode(text: &str) -> Option<State> {
        let text = text.trim_end_matches(['\n', '\r']);
        match text {
            "off" => Some(State::Off),
            "starting" => Some(State::Starting),
            "on" => Some(State::On),
            other => other
                .strip_prefix("error: ")
                .map(|e| State::Failed(e.to_string())),
        }
    }
}

/// Ask for the tunnel, or for it to stop. Written in one call, so a reader
/// never sees half of it.
pub fn set_want(dir: &Path, on: bool) -> io::Result<()> {
    fs::write(
        dir.join(WANT_FILE),
        if on { "on\n" } else { "off\n" },
    )
}

/// What was last asked for, or `None` when nothing was.
pub fn want(dir: &Path) -> Option<bool> {
    match fs::read_to_string(dir.join(WANT_FILE)).ok()?.trim() {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

/// The service's report.
pub fn set_state(dir: &Path, state: &State) -> io::Result<()> {
    fs::write(dir.join(STATE_FILE), format!("{}\n", state.encode()))
}

/// Where the service last said the tunnel was, or `None` when it never did.
pub fn state(dir: &Path) -> Option<State> {
    State::decode(&fs::read_to_string(dir.join(STATE_FILE)).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("aropl-control-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn states_round_trip() {
        for state in [
            State::Off,
            State::Starting,
            State::On,
            State::Failed("no permission".into()),
        ] {
            assert_eq!(State::decode(&state.encode()), Some(state));
        }
    }

    #[test]
    fn a_trailing_newline_is_not_part_of_the_state() {
        assert_eq!(State::decode("on\n"), Some(State::On));
        assert_eq!(State::decode("on"), Some(State::On));
        assert_eq!(State::decode("error: x\n"), Some(State::Failed("x".into())));
    }

    #[test]
    fn an_unknown_file_is_no_state_rather_than_a_wrong_one() {
        assert_eq!(State::decode(""), None);
        assert_eq!(State::decode("half-writ"), None);
        assert_eq!(State::decode("onn"), None);
    }

    #[test]
    fn want_and_state_cross_the_files() {
        let dir = scratch("roundtrip");
        assert_eq!(want(&dir), None, "nothing asked for yet");
        assert_eq!(state(&dir), None, "nothing reported yet");

        set_want(&dir, true).unwrap();
        assert_eq!(want(&dir), Some(true));

        set_state(&dir, &State::Failed("no permission".into())).unwrap();
        assert_eq!(state(&dir), Some(State::Failed("no permission".into())));

        set_want(&dir, false).unwrap();
        assert_eq!(want(&dir), Some(false));
    }

    #[test]
    fn a_missing_directory_is_no_state_rather_than_a_panic() {
        let dir = std::path::Path::new("/nonexistent/aropl");
        assert_eq!(want(dir), None);
        assert_eq!(state(dir), None);
    }
}
