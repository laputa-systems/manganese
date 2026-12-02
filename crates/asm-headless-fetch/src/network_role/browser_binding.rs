use std::io;

use services::parcel::{HEADER_BYTES, InlineParcel, RouterTransfer};
use smol::io::{AsyncReadExt, AsyncWriteExt};

use super::mojo::{message, notification, wide};
use super::native_service::{BIND_SERVICE, CONFIGURE_HTTP_AUTH_PREFS, SET_PARAMS, SET_UP_HTTP_AUTH};
use super::{NETWORK_SERVICE_PORTAL, Socket, advance, protocol};

fn field(bytes: &mut [u8], at: usize, value: u64) {
    bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
}

fn string_array(bytes: &mut Vec<u8>, at: usize, strings: &[&str]) {
    let array = bytes.len();
    field(bytes, at, (array - at) as u64);
    let size = 8 + strings.len() * 8;
    bytes.resize(array + size, 0);
    field(bytes, array, (strings.len() as u64) << 32 | size as u64);
    for (i, string) in strings.iter().enumerate() {
        let pointer = array + 8 + i * 8;
        let start = bytes.len();
        field(bytes, pointer, (start - pointer) as u64);
        let length = string.len();
        bytes.resize(start + (8 + length).next_multiple_of(8), 0);
        field(bytes, start, (length as u64) << 32 | (8 + length) as u64);
        bytes[start + 8..start + 8 + length].copy_from_slice(string.as_bytes());
    }
}

fn auth_message(schemes: &str) -> io::Result<Vec<u8>> {
    if schemes.len() > services::MAX_FRAME_SIZE / 32 { return Err(protocol("AuthSchemes exceeds channel capacity")); }
    let mut bytes = notification(CONFIGURE_HTTP_AUTH_PREFS, 128);
    field(&mut bytes, 56, 16);
    field(&mut bytes, 64, 8);
    field(&mut bytes, 72, 56);
    field(&mut bytes, 112, 0x28);
    let names: Vec<_> = schemes.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
    string_array(&mut bytes, 80, &names);
    for at in [88, 96, 104, 120] {
        let offset = bytes.len() - at;
        field(&mut bytes, at, offset as u64);
        bytes.extend_from_slice(&8u64.to_le_bytes());
    }
    Ok(bytes)
}

impl Socket {
    async fn transfer_receivers(&mut self, route: u64, sequence: u64, node: &mut u64, payload: &[u8], links: &[u64]) -> io::Result<()> {
        let link = self.node_link.as_ref().ok_or_else(|| protocol("native receiver requires a node link"))?;
        let states = links.iter().map(|_| link.allocate_router_state()).collect::<io::Result<Vec<_>>>()?;
        for state in &states { state.mark_stable(); }
        let routes: Vec<_> = links.iter().zip(&states).map(|(&central, state)| (central, central + 1, state)).collect();
        let parcel = InlineParcel { sublink: route, node_sequence: *node, parcel_sequence: sequence, payload_len: payload.len() };
        let fragment = if route != link.initial_sublink(NETWORK_SERVICE_PORTAL)? { link.allocate_data(payload)? } else { None };
        let frame = match &fragment {
            Some(data) => RouterTransfer::shared_frame(parcel, data, &routes)?,
            None => RouterTransfer::frame(parcel, payload, &routes)?,
        };
        let reservations = states.iter().map(|state| state.reserve_transfer()).collect::<io::Result<Vec<_>>>()?;
        (&self.stream).write_all(&frame).await?;
        if let Some(data) = fragment { data.sent(); }
        for transfer in reservations { transfer.sent(); }
        self.browser_routes.extend(links.iter().copied().zip(states));
        advance(node)
    }

    pub(super) async fn bind_network_service(&mut self, schemes: &str, create_context: Vec<u8>) -> io::Result<()> {
        let preferences = auth_message(schemes)?;
        let link = self.node_link.as_ref().ok_or_else(|| protocol("native service requires a node link"))?;
        let initial = link.initial_sublink(NETWORK_SERVICE_PORTAL)?;
        let service = link.allocate_sublinks(2)?;
        let observer = link.allocate_sublinks(2)?;
        let resolver = link.allocate_sublinks(2)?;
        let context = link.allocate_sublinks(2)?;
        let factory = link.allocate_sublinks(2)?;
        let clone = link.allocate_sublinks(2)?;
        let interface = b"network.mojom.NetworkService";
        let mut bind = notification(BIND_SERVICE, (104 + interface.len()).next_multiple_of(8));
        for (at, value) in [(56, 16), (64, 8), (72, 24), (80, 16), (96, (interface.len() as u64) << 32 | (8 + interface.len()) as u64)] {
            field(&mut bind, at, value);
        }
        bind[104..104 + interface.len()].copy_from_slice(interface);

        let mut params = notification(SET_PARAMS, 128);
        for (at, value) in [(56, 16), (64, 8), (72, 48), (96, 24), (112, 1), (120, 8)] {
            field(&mut params, at, value);
        }
        let mut setup = notification(SET_UP_HTTP_AUTH, 96);
        for (at, value) in [(56, 16), (64, 8), (72, 16), (80, 8), (88, 8)] { field(&mut setup, at, value); }

        let mut node = 0;
        self.transfer_receivers(initial, 0, &mut node, &bind, &[service]).await?;
        self.transfer_receivers(service, 0, &mut node, &params, &[observer, resolver]).await?;
        self.write_parcel(service, 1, &mut node, &setup).await?;
        self.write_parcel(service, 2, &mut node, &preferences).await?;
        let mut query = notification(u32::MAX, 88);
        query[16..20].copy_from_slice(&1u32.to_le_bytes());
        for (at, value) in [(24, 1), (56, 24), (64, 16), (72, 8), (80, 8)] { field(&mut query, at, value); }
        self.write_parcel(service, 3, &mut node, &query).await?;
        self.transfer_receivers(service, 4, &mut node, &create_context, &[context]).await?;
        self.write_parcel(context, 0, &mut node, &query).await?;

        let parameters = super::native_service::factory::create_message()?;
        self.transfer_receivers(context, 1, &mut node, &parameters, &[factory]).await?;
        self.transfer_receivers(factory, 0, &mut node, &super::native_service::factory::clone_message(), &[clone]).await?;
        self.write_parcel(factory, 1, &mut node, &query).await?;
        let closed = services::parcel::RouteClosed { node_sequence: node, sublink: factory, sequence_length: 2 };
        (&self.stream).write_all(&closed.frame()).await?;
        advance(&mut node)?;
        self.write_native_parcel(clone, 0, &mut node, &query).await?;

        let mut reader = crate::socket_io::ParcelReader(&self.stream);
        let mut received = 0;
        for route in [service, context, factory, clone] {
            let mut header = [0; HEADER_BYTES];
            reader.read_exact(&mut header[..8]).await?;
            services::parcel::validate_channel_prefix(header[..8].try_into().unwrap())?;
            let frame_len = u32::from_le_bytes(header[4..8].try_into().unwrap()) as usize;
            let header_len = frame_len.min(HEADER_BYTES);
            reader.read_exact(&mut header[8..header_len]).await?;
            let (reply, bytes) = if header_len == services::parcel::SHARED_FRAME_BYTES {
                InlineParcel::receive_shared(header[..header_len].try_into().unwrap(), self.node_link.as_ref().expect("native binding owns a node link"))?
            } else {
                let reply = InlineParcel::decode(&header)?;
                if reply.payload_len != 96 { return Err(protocol("unexpected native interface version size")); }
                let mut bytes = vec![0; 96];
                reader.read_exact(&mut bytes).await?;
                (reply, bytes)
            };
            if (reply.sublink, reply.node_sequence, reply.parcel_sequence, reply.payload_len) != (route, received, 0, 96) {
                return Err(protocol("missing native interface version response"));
            }
            if !message(&bytes, u32::MAX, 2, 96) || wide(&bytes, 24) != 1 || bytes[56..80] != query[56..80]
                || wide(&bytes, 80) != 16 || wide(&bytes, 88) != 0 {
                return Err(protocol("invalid native interface version response"));
            }
            advance(&mut received)?;
        }
        if self.browser_routes.values().any(|state| !state.both_sides_stable()) {
            return Err(protocol("native receiver did not stabilize"));
        }
        self.browser_routes.remove(&factory);
        self.sending.get_mut().node = node;
        self.sending.get_mut().initial = 1;
        self.receiving.get_mut().sequences.node = received;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_encodes_hydrogens_default_and_managed_auth_parameters() {
        for (names, frozen) in [
            ("basic,digest,ntlm,negotiate", include_bytes!("../../../services/tests/data/hydrogen-configure-http-auth.bin").as_slice()),
            ("basic", include_bytes!("../../../services/tests/data/hydrogen-configure-http-auth-basic.bin").as_slice()),
            ("digest", include_bytes!("../../../services/tests/data/hydrogen-configure-http-auth-digest.bin").as_slice()),
        ] {
            let payload = auth_message(names).unwrap();
            assert_eq!(payload[..20], frozen[120..140]);
            assert_eq!(payload[24..], frozen[144..]);
        }
    }
}
