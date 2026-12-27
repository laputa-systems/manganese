//! Supply document-local randomness after the renderer has given up system access.
use rand_chacha::{ChaCha20Rng, rand_core::{OsRng, RngCore, SeedableRng}};
use super::ResourceExit;
use std::io;
use std::sync::{Mutex, OnceLock};

static SOURCE: OnceLock<Mutex<ChaCha20Rng>> = OnceLock::new();

pub(super) fn seed() -> io::Result<()> {
    let random = ChaCha20Rng::from_rng(OsRng).map_err(io::Error::other)?;
    SOURCE.set(Mutex::new(random)).map_err(|_| io::Error::other("duplicate page seed"))
}

pub(super) fn random_word() -> Result<u64, ResourceExit> {
    let source = SOURCE.get().ok_or(ResourceExit::MissingSeed)?;
    let mut source = source.try_lock().map_err(|_| ResourceExit::GeneratorUnavailable)?;
    Ok(source.next_u64())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_once() {
        assert!(matches!(random_word(), Err(ResourceExit::MissingSeed)));
        seed().unwrap();
        assert!(seed().is_err());
        assert!(random_word().is_ok());
        let _guard = SOURCE.get().unwrap().lock().unwrap();
        assert!(matches!(random_word(), Err(ResourceExit::GeneratorUnavailable)));
    }
}
