use std::io;
use super::mojo::{Reply, binds, message, wide, word};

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

impl Binding {
    pub(super) fn dispatch(&mut self, link: &services::NodeLinkMemory, parcel: InlineParcel, bytes: &[u8], routers: &[RouterTransfer]) -> io::Result<Option<Reply>> {
        match self {
            Self::Unbound if parcel.sublink == 1 => {
                let [descriptor] = routers else { return Err(protocol("expected one transferred receiver")); };
                if !binds(bytes, BIND_RECEIVER, FACTORY) {
                    return Err(protocol("unsupported child interface binding"));
                }
                let RouterTransfer::Closing { sublink, incoming_length: 1 } = *descriptor
                    else { return Err(protocol("unexpected factory closure sequence")); };
                *self = Self::Factory { route: sublink };
                Ok(None)
            }
            Self::Factory { route } if parcel.sublink == *route && parcel.parcel_sequence == 0 => {
                let [descriptor] = routers else { return Err(protocol("expected one transferred receiver")); };
                let RouterTransfer::Bypassed { sublink, decaying, decaying_length: 1, state_offset, outgoing: 0 } = *descriptor
                    else { return Err(protocol("unexpected fetcher transfer")); };
                let state = link.adopt_router_state(state_offset)?;
                if !message(bytes, CREATE_FETCHER, 0, 80) || wide(bytes, 56) != 24 || wide(bytes, 64) != 0 || wide(bytes, 72) != 0 {
                    return Err(protocol("unsupported fetcher creation"));
                }
                *self = Self::Fetcher { route: sublink, state, queued: Some(decaying), sequence: 0 };
                Ok(None)
            }
            Self::Fetcher { route, state, queued, sequence } => {
                if !routers.is_empty() || parcel.sublink != queued.unwrap_or(*route) || parcel.parcel_sequence != *sequence
                    || !message(bytes, PING, 1, 72) || wide(bytes, 56) != 16 || word(bytes, 64) > 1 {
                    return Err(protocol("unexpected histogram fetcher request"));
                }
                let mut reply = Reply::new(*route, *sequence, bytes, 64);
                reply.payload[56..60].copy_from_slice(&8u32.to_le_bytes());
                *sequence = sequence.checked_add(1).ok_or_else(|| protocol("fetcher sequence exhausted"))?;
                if queued.take().is_some() { state.mark_stable(); }
                Ok(Some(reply))
            }
            _ => Err(protocol("unexpected transferred portal route")),
        }
    }
}
