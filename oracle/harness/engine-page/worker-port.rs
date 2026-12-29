
// Appended to LibWeb's html/message_port.rs in the static build.
pub(crate) mod browser_relay {
    use super::*;
    use crate::bindings::interface::InterfaceCell;
    use crate::html::structured_serialize::transfer_data_holder::CarriedChannelEnd;

    // Both sides use the donor's structured clone format. Only this relay
    // interprets the prefix. No descriptor is sent to the browser.
    const MAX_BATCH: usize = 16;
    const MESSAGE: u8 = 0;
    const TRANSFER: u8 = 1;
    const PORT_MESSAGE: u8 = 2;
    const CLOSE: u8 = 3;
    const TRANSFER_SECOND: u8 = 4;

    pub(crate) enum Channel {
        Unused,
        Open { end: PortChannelEnd, pending: VecDeque<PortMessage> },
        Closed,
    }

    impl Channel {
        fn open(&mut self, end: PortChannelEnd) {
            *self = Self::Open { end, pending: VecDeque::new() };
        }

        fn take_peer(&mut self, vm: &Vm, out: &mut [u8]) -> Result<usize, ()> {
            if let Self::Open { end, pending } = self {
                if pending.is_empty() {
                    let (queue, peer) = end.read();
                    if queue.len() > MAX_BATCH || matches!(peer, PeerState::Transport(_)) { return Err(()); }
                    if queue.is_empty() && matches!(peer, PeerState::Gone) {
                        *self = Self::Closed;
                        out[0] = CLOSE;
                        return Ok(1);
                    }
                    *pending = queue;
                }
                if let Some(message) = pending.pop_front() {
                    let record = TransferRecord::from_port_message(vm, message);
                    return encode(vm, record, PORT_MESSAGE, out);
                }
            }
            Ok(0)
        }

        fn take(&mut self, port: &InterfaceCell, out: &mut [u8]) -> Result<usize, ()> {
            let vm = port.vm();
            let peer = self.take_peer(vm, out)?;
            if peer != 0 { return Ok(peer); }
            let relay = port.object::<MessagePort>();
            let record = {
                let mut queue = relay.port_message_queue.borrow_mut(vm);
                if queue.len() > MAX_BATCH { return Err(()); }
                let Some(record) = queue.pop_front() else { return Ok(0); };
                record
            };
            let mut kind = MESSAGE;
            {
                let mut holders = record.data_holders.borrow_mut();
                let transfer = match holders.as_mut_slice() {
                    [holder] if !holder.channel_ends.is_empty() => Some((holder, TRANSFER)),
                    [first, holder] if first.channel_ends.is_empty() && !holder.channel_ends.is_empty() => {
                        Some((holder, TRANSFER_SECOND))
                    }
                    _ => None,
                };
                if let Some((holder, tag)) = transfer {
                    if matches!(self, Self::Open { .. }) { return Err(()); }
                    let Some(CarriedChannelEnd::Held(end)) = holder.channel_ends.pop_front() else { return Err(()); };
                    self.open(end);
                    kind = tag;
                }
            }
            encode(vm, record, kind, out)
        }

        pub(crate) fn receive(&mut self, vm: &Vm, bytes: &[u8]) -> Result<Option<TransferRecordRef>, ()> {
            let (&kind, data) = bytes.split_first().ok_or(())?;
            if kind == CLOSE && data.is_empty() && !matches!(self, Self::Unused) {
                *self = Self::Closed;
                return Ok(None);
            }
            let mut decoder = Decoder::new(data, []);
            let record = TransferRecord::decode(vm, &mut decoder).map_err(|_| ())?;
            if decoder.remaining_bytes() != 0 || !local_record(record) { return Err(()); }
            match kind {
                MESSAGE => {}
                TRANSFER | TRANSFER_SECOND if !matches!(self, Self::Open { .. }) => {
                    let mut holders = record.data_holders.borrow_mut();
                    let holder = match (kind, holders.as_mut_slice()) {
                        (TRANSFER, [holder]) | (TRANSFER_SECOND, [_, holder]) => holder,
                        _ => return Err(()),
                    };
                    let (end, peer) = PortChannelEnd::create_pair();
                    holder.channel_ends.push_back(CarriedChannelEnd::Held(peer));
                    self.open(end);
                }
                PORT_MESSAGE => return match self {
                    Self::Open { end, .. } => end.send(TransferRecord::into_port_message(record, vm)).map(|()| None).map_err(|_| ()),
                    Self::Closed => Ok(None),
                    Self::Unused => Err(()),
                },
                _ => return Err(()),
            }
            Ok(Some(record))
        }

        fn deliver(&mut self, port: &InterfaceCell, bytes: &[u8]) -> Result<(), ()> {
            let vm = port.vm();
            let Some(record) = self.receive(vm, bytes)? else { return Ok(()); };
            let relay = port.object::<MessagePort>();
            let receiver = relay.remote_port.get().ok_or(())?;
            MessagePort::add_message_task(receiver, vm, record);
            Ok(())
        }
    }

    unsafe extern "C" {
        unsafe fn lb_service_channel(id: u64) -> *const InterfaceCell;
        unsafe fn lb_worker_relay() -> *const InterfaceCell;
    }

    pub(crate) fn post_to_service(vm: &Vm, id: u64, record: TransferRecordRef) {
        // SAFETY: this runs on the document thread and cannot start a script.
        let relay = unsafe { lb_service_channel(id) };
        // SAFETY: the page roots the returned interface in this VM until deregistration.
        enqueue(vm, unsafe { relay.as_ref() }, record);
    }

    pub(crate) fn post_to_client(vm: &Vm, record: TransferRecordRef) {
        // SAFETY: this runs on the worker thread. The active global roots its port for the worker lifetime.
        enqueue(vm, unsafe { lb_worker_relay().as_ref() }, record);
    }

    fn enqueue(vm: &Vm, relay: Option<&InterfaceCell>, record: TransferRecordRef) {
        if let Some(port) = relay {
            let port = port.object::<MessagePort>();
            let mut queue = port.port_message_queue.borrow_mut(vm);
            // Retain the first excess record so take() rejects the whole burst.
            if queue.len() <= MAX_BATCH {
                queue.push_back(record);
                return;
            }
        }
        TransferRecord::discard(record);
    }

    // A carried end would ask LibIPC to create a socket while encoding.
    fn local_record(record: TransferRecordRef) -> bool {
        record.data_holders.borrow().iter().all(|holder| holder.channel_ends.is_empty() && holder.attachments.is_empty())
    }

    fn encode(vm: &Vm, record: TransferRecordRef, kind: u8, out: &mut [u8]) -> Result<usize, ()> {
        if !local_record(record) { return Err(()); }
        let mut encoder = Encoder::new();
        TransferRecord::encode_into(record, vm, &mut encoder).map_err(|_| ())?;
        let (bytes, attachments) = encoder.finish();
        if !attachments.is_empty() || bytes.is_empty() || bytes.len() >= out.len() { return Err(()); }
        out[0] = kind;
        out[1..=bytes.len()].copy_from_slice(&bytes);
        Ok(bytes.len() + 1)
    }

    // The parser reserves its work zone on first use. Include it in
    // the trusted startup measurement as the document role does.
    #[unsafe(no_mangle)]
    extern "C" fn lb_prepare_worker_parser() -> bool {
        let options = libjs_rust::parser::ParseOptions::new(libjs_rust::ast::ProgramType::Script);
        libjs_rust::parser::check_syntax(&ak::Utf16String::from_ascii(b"void 0"), &options).is_ok()
    }

    #[unsafe(no_mangle)]
    extern "C" fn lb_channel_new() -> *mut Channel {
        Box::into_raw(Box::new(Channel::Unused))
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn lb_channel_drop(channel: *mut Channel) {
        // SAFETY: the corresponding Rust port owns this allocation until drop.
        let channel = unsafe { Box::from_raw(channel) };
        drop(channel);
    }

    #[unsafe(no_mangle)]
    extern "C" fn lb_port_take(port: &InterfaceCell, channel: &mut Channel, out: ak::SpanMut<'_, u8>) -> usize {
        let out = out.into_slice();
        if out.is_empty() { return usize::MAX; }
        channel.take(port, out).unwrap_or(usize::MAX)
    }

    #[unsafe(no_mangle)]
    extern "C" fn lb_take_port_reply(channel: &mut Channel, out: ak::SpanMut<'_, u8>) -> usize {
        let out = out.into_slice();
        if out.is_empty() { return usize::MAX; }
        channel.take_peer(Vm::of_this_thread(), out).unwrap_or(usize::MAX)
    }

    #[unsafe(no_mangle)]
    extern "C" fn lb_deliver_port_reply(channel: &mut Channel, data: ak::Span<'_, u8>) -> bool {
        let bytes = data.as_slice();
        matches!(bytes.first(), Some(&PORT_MESSAGE) | Some(&CLOSE))
            && matches!(channel.receive(Vm::of_this_thread(), bytes), Ok(None))
    }

    #[unsafe(no_mangle)]
    extern "C" fn lb_port_deliver(port: &InterfaceCell, channel: &mut Channel, data: ak::Span<'_, u8>) -> bool {
        channel.deliver(port, data.as_slice()).is_ok()
    }
}
