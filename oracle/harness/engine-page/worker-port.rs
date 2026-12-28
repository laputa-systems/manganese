
// Appended to LibWeb's html/message_port.rs in the static build.
mod browser_relay {
    use super::*;
    use crate::bindings::interface::InterfaceCell;
    use crate::html::structured_serialize::transfer_data_holder::CarriedChannelEnd;

    // Both sides use the donor's structured clone format. Only this relay
    // interprets the prefix. No descriptor is sent to the browser.
    const MESSAGE: u8 = 0;
    const TRANSFER: u8 = 1;
    const PORT_MESSAGE: u8 = 2;
    const CLOSE: u8 = 3;

    enum Channel {
        Unused,
        Open { end: PortChannelEnd, pending: VecDeque<PortMessage> },
        Closed,
    }

    impl Channel {
        fn open(&mut self, end: PortChannelEnd) {
            *self = Self::Open { end, pending: VecDeque::new() };
        }

        fn take(&mut self, port: &InterfaceCell, out: &mut [u8]) -> Result<usize, ()> {
            let vm = port.vm();
            if let Self::Open { end, pending } = self {
                if pending.is_empty() {
                    let (queue, peer) = end.read();
                    if queue.len() > 16 || matches!(peer, PeerState::Transport(_)) { return Err(()); }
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
            let relay = port.object::<MessagePort>();
            let Some(record) = relay.port_message_queue.borrow_mut(vm).pop_front() else { return Ok(0); };
            let mut kind = MESSAGE;
            {
                let mut holders = record.data_holders.borrow_mut();
                if let [holder] = holders.as_mut_slice() && !holder.channel_ends.is_empty() {
                    if !matches!(self, Self::Unused) { return Err(()); }
                    let Some(CarriedChannelEnd::Held(end)) = holder.channel_ends.pop_front() else { return Err(()); };
                    self.open(end);
                    kind = TRANSFER;
                }
            }
            encode(vm, record, kind, out)
        }

        fn deliver(&mut self, port: &InterfaceCell, bytes: &[u8]) -> Result<(), ()> {
            let (&kind, data) = bytes.split_first().ok_or(())?;
            if kind == CLOSE && data.is_empty() && !matches!(self, Self::Unused) {
                *self = Self::Closed;
                return Ok(());
            }
            let vm = port.vm();
            let mut decoder = Decoder::new(data, []);
            let record = TransferRecord::decode(vm, &mut decoder).map_err(|_| ())?;
            if decoder.remaining_bytes() != 0 || !local_record(record) { return Err(()); }
            match kind {
                MESSAGE => {}
                TRANSFER if matches!(self, Self::Unused) => {
                    let mut holders = record.data_holders.borrow_mut();
                    let [holder] = holders.as_mut_slice() else { return Err(()); };
                    let (end, peer) = PortChannelEnd::create_pair();
                    holder.channel_ends.push_back(CarriedChannelEnd::Held(peer));
                    self.open(end);
                }
                PORT_MESSAGE => return match self {
                    Self::Open { end, .. } => end.send(TransferRecord::into_port_message(record, vm)).map_err(|_| ()),
                    Self::Closed => Ok(()),
                    Self::Unused => Err(()),
                },
                _ => return Err(()),
            }
            let relay = port.object::<MessagePort>();
            let receiver = relay.remote_port.get().ok_or(())?;
            MessagePort::add_message_task(receiver, vm, record);
            Ok(())
        }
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
        unsafe { drop(Box::from_raw(channel)); }
    }

    #[unsafe(no_mangle)]
    extern "C" fn lb_port_take(port: &InterfaceCell, channel: &mut Channel, out: ak::SpanMut<'_, u8>) -> usize {
        let out = out.into_slice();
        if out.is_empty() { return usize::MAX; }
        channel.take(port, out).unwrap_or(usize::MAX)
    }

    #[unsafe(no_mangle)]
    extern "C" fn lb_port_deliver(port: &InterfaceCell, channel: &mut Channel, data: ak::Span<'_, u8>) -> bool {
        channel.deliver(port, data.as_slice()).is_ok()
    }
}
