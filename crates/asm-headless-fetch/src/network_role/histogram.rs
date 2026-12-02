use std::io;
use std::sync::atomic::{AtomicU32, Ordering};

use super::protocol;
use services::parcel::{InlineParcel, RouterTransfer};

const BIND_RECEIVER: u32 = 0x5cc8fb0b;
const CREATE_FETCHER: u32 = 0x314d7472;
const PING: u32 = 0x675506fe;
const FACTORY: &[u8] = b"metrics.mojom.ChildHistogramFetcherFactory";

#[derive(Debug, Default)]
pub(super) enum Binding {
    #[default]
    Unbound,
    Factory { route: u64 },
    Fetcher { route: u64, state: services::RouterState, queued: Option<u64>, sequence: u64 },
}

pub(super) struct Reply {
    pub route: u64,
    pub sequence: u64,
    pub payload: [u8; 64],
}

fn word(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap())
}

fn wide(data: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(data[at..at + 8].try_into().unwrap())
}

fn message(data: &[u8], method: u32, flags: u32, length: usize) -> bool {
    data.len() == length && word(data, 0) == 56 && word(data, 4) == 3 && word(data, 8) == 0
        && word(data, 12) == method && word(data, 16) == flags && wide(data, 32) == 24 && wide(data, 40) == 0
}

impl Binding {
    pub(super) fn dispatch(&mut self, link: &services::NodeLinkMemory, parcel: InlineParcel, bytes: &[u8], trailer: Option<&[u8; 120]>) -> io::Result<Option<Reply>> {
        match self {
            Self::Unbound if parcel.sublink == 1 => {
                let descriptor = trailer.ok_or_else(|| protocol("missing transferred receiver"))?;
                if !message(bytes, BIND_RECEIVER, 0, 152) || wide(bytes, 56) != 16 || wide(bytes, 64) != 8
                    || wide(bytes, 72) != 24 || wide(bytes, 80) != 16 || wide(bytes, 88) != 0
                    || word(bytes, 96) != 50 || word(bytes, 100) != 42 || &bytes[104..146] != FACTORY
                {
                    return Err(protocol("unsupported child interface binding"));
                }
                let RouterTransfer::Closing { sublink, incoming_length: 1 } = RouterTransfer::decode(descriptor, parcel.sublink)?
                    else { return Err(protocol("unexpected factory closure sequence")); };
                *self = Self::Factory { route: sublink };
                Ok(None)
            }
            Self::Factory { route } if parcel.sublink == *route && parcel.parcel_sequence == 0 => {
                let descriptor = trailer.ok_or_else(|| protocol("missing transferred receiver"))?;
                let RouterTransfer::Bypassed { sublink, decaying, decaying_length: 1, state_offset } = RouterTransfer::decode(descriptor, parcel.sublink)?
                    else { return Err(protocol("unexpected fetcher transfer")); };
                let state = link.adopt_router_state(state_offset)?;
                if !message(bytes, CREATE_FETCHER, 0, 80) || wide(bytes, 56) != 24 || wide(bytes, 64) != 0 || wide(bytes, 72) != 0 {
                    return Err(protocol("unsupported fetcher creation"));
                }
                *self = Self::Fetcher { route: sublink, state, queued: Some(decaying), sequence: 0 };
                Ok(None)
            }
            Self::Fetcher { route, state, queued, sequence } => {
                if trailer.is_some() || parcel.sublink != queued.unwrap_or(*route) || parcel.parcel_sequence != *sequence
                    || !message(bytes, PING, 1, 72) || wide(bytes, 56) != 16 || word(bytes, 64) > 1 {
                    return Err(protocol("unexpected histogram fetcher request"));
                }
                let mut reply = Reply { route: *route, sequence: *sequence, payload: [0; 64] };
                static TRACE_NONCE: AtomicU32 = AtomicU32::new(1);
                reply.payload[..16].copy_from_slice(&bytes[..16]);
                reply.payload[20..24].copy_from_slice(&TRACE_NONCE.fetch_add(1, Ordering::Relaxed).to_le_bytes());
                reply.payload[24..40].copy_from_slice(&bytes[24..40]);
                reply.payload[16..20].copy_from_slice(&2u32.to_le_bytes());
                reply.payload[56..60].copy_from_slice(&8u32.to_le_bytes());
                *sequence = sequence.checked_add(1).ok_or_else(|| protocol("fetcher sequence exhausted"))?;
                if queued.take().is_some() { state.mark_stable(); }
                Ok(Some(reply))
            }
            _ => Err(protocol("unexpected transferred portal route")),
        }
    }
}
