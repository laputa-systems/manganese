use std::io;

use devtools_endpoint::launch::HEADLESS_USER_AGENT;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AgentHeaders {
    user_agent: String,
    language: String,
}

impl AgentHeaders {
    pub const MAX_AGENT: usize = 4096;
    pub const MAX_LANGUAGE: usize = 32 * 128 + 31 * 7;

    pub fn new(user_agent: &str, language: &str) -> io::Result<Self> {
        for (text, limit) in [(user_agent, Self::MAX_AGENT), (language, Self::MAX_LANGUAGE)] {
            if text.len() > limit || text.contains(char::is_control) || text.trim_ascii() != text {
                return Err(io::ErrorKind::InvalidInput.into());
            }
        }
        Ok(Self { user_agent: user_agent.into(), language: language.into() })
    }

    pub(super) fn overrides(&self) -> [&[u8]; 2] {
        [self.user_agent.as_bytes(), self.language.as_bytes()]
    }

    pub(super) fn send_client_hints(&self) -> bool { self.user_agent.is_empty() }

    pub(crate) fn agent(&self) -> &str {
        if self.user_agent.is_empty() { HEADLESS_USER_AGENT } else { &self.user_agent }
    }

    pub(super) fn language(&self) -> &str {
        if self.language.is_empty() { "en-US,en;q=0.9" } else { &self.language }
    }
}
