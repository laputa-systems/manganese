//! Chromium's cookie access policy: content settings patterns, third-party
//! blocking, the scheme allowlists and the `CookieSettingsBase` decisions.
//!
//! ```
//! use net_policy::setting::{ContentSetting, CookieSettingOverrides};
//! use net_policy::site::SiteForCookies;
//! use net_policy::CookieSettings;
//! use url_parser::Url;
//!
//! let url = Url::parse("https://a.example/").unwrap();
//! let site = SiteForCookies::from_url(&url);
//! let settings = CookieSettings::new();
//! let (setting, _info) = settings.get_cookie_setting(&url, &site, Some(&url), CookieSettingOverrides::default());
//! assert_eq!(setting, ContentSetting::Allow);
//! ```

pub mod cors;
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

pub mod hsts;
pub mod https_upgrades;

pub mod http_auth;
