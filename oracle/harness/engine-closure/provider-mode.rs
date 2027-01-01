#[cfg(test)]
enum ProviderMode {
    Read,
    Write,
}

#[cfg(test)]
impl ProviderMode {
    fn from_env() -> Self {
        match std::env::var("PROVIDER_MODE").unwrap().as_str() {
            "write" => Self::Write,
            "read" => Self::Read,
            _ => panic!("unexpected comparison mode"),
        }
    }
}
