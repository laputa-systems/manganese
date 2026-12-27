//! Supply document-local randomness after the renderer has given up system access.
use rand_chacha::{ChaCha20Rng, rand_core::{OsRng, RngCore, SeedableRng}};
use std::io;
use std::sync::{Mutex, OnceLock};

static SOURCE: OnceLock<Mutex<ChaCha20Rng>> = OnceLock::new();

pub(super) fn seed() -> io::Result<()> {
    let random = ChaCha20Rng::from_rng(OsRng).map_err(io::Error::other)?;
    SOURCE.set(Mutex::new(random)).map_err(|_| io::Error::other("duplicate page seed"))
}

// SAFETY: the embedded page role supplies the only definition of this donor import.
#[unsafe(no_mangle)]
extern "C" fn manganese_page_random_word() -> u64 {
    let Some(mut source) = SOURCE.get().and_then(|rng| rng.try_lock().ok()) else {
        std::process::exit(1);
    };
    source.next_u64()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_once() {
        seed().unwrap();
        assert!(seed().is_err());
        let _ = manganese_page_random_word();
    }
}
