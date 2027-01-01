use core::convert::Infallible;
use ml_dsa::signature::rand_core::{TryCryptoRng, TryRng};

// The renderer seeds its generator before entering the sandbox.
pub(crate) struct PageRng;

impl TryRng for PageRng {
    type Error = Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        let mut bytes = [0; 4];
        self.try_fill_bytes(&mut bytes)?;
        Ok(u32::from_ne_bytes(bytes))
    }

    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        let mut bytes = [0; 8];
        self.try_fill_bytes(&mut bytes)?;
        Ok(u64::from_ne_bytes(bytes))
    }

    fn try_fill_bytes(&mut self, bytes: &mut [u8]) -> Result<(), Infallible> {
        ak::page_random_bytes(bytes);
        Ok(())
    }
}

impl TryCryptoRng for PageRng {}
