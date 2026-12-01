//! Chromium's cookie access policy: content settings patterns, third-party
//! blocking, the scheme allowlists and the `CookieSettingsBase` decisions.

pub mod index;
pub mod pattern;
pub mod session;
pub mod setting;
pub mod settings;
pub mod site;

#[cfg(test)]
mod tests;

#[doc(inline)]
pub use settings::CookieSettings;
