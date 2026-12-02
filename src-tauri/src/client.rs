#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClientKind {
    ChatGpt,
    ClaudeDesktop,
}

impl ClientKind {
    pub(crate) fn display_name(self) -> &'static str {
        match self {
            Self::ChatGpt => "ChatGPT",
            Self::ClaudeDesktop => "Claude",
        }
    }

    #[cfg(windows)]
    pub(crate) fn start_app_names(self) -> &'static str {
        match self {
            Self::ChatGpt => "ChatGPT|Codex",
            Self::ClaudeDesktop => "Claude",
        }
    }

    #[cfg(windows)]
    pub(crate) fn process_names(self) -> &'static str {
        match self {
            Self::ChatGpt => "ChatGPT|Codex",
            Self::ClaudeDesktop => "claude",
        }
    }
}

#[cfg(windows)]
#[path = "client_windows.rs"]
mod platform;

#[cfg(target_os = "macos")]
#[path = "client_macos.rs"]
mod platform;

pub use platform::{find_client, launch_client, stop_client};
