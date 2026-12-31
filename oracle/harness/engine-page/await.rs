enum Dispatch {
    Ready(String),
    Await { evaluation: std::num::NonZeroU64, by_value: bool },
}

pub(super) struct Awaited {
    evaluation: std::num::NonZeroU64,
    recipient: Recipient,
}

enum Recipient {
    Inspector { by_value: bool, command: RendererCommand },
    Extension { slot: Option<WorldSlot>, reply: smol::channel::Sender<String> },
}

impl Recipient {
    fn detached(&self) -> bool {
        match self {
            Self::Inspector { command, .. } => !command.client().is_active(),
            Self::Extension { reply, .. } => reply.is_closed(),
        }
    }
}

impl Tab {
    pub(super) fn copy_recipient(&self, slot: WorldSlot) -> Option<smol::channel::WeakSender<String>> {
        let mut owners = self.evaluations.iter().filter_map(|pending| match &pending.recipient {
            Recipient::Extension { slot: Some(world), reply } if *world == slot => Some(reply),
            _ => None,
        });
        let reply = owners.next()?;
        // A clipboard request identifies its world but not a particular concurrent injection.
        if reply.is_closed() || owners.next().is_some() { return None; }
        Some(reply.downgrade())
    }

    pub(super) fn has_detached_evaluation(&self) -> bool {
        self.evaluations.iter().any(|pending| pending.recipient.detached())
    }

    pub(super) fn poll_evaluations(&mut self) -> std::io::Result<()> {
        let mut slot = 0;
        while slot < self.evaluations.len() {
            let pending = &self.evaluations[slot];
            if pending.recipient.detached() {
                let detached = self.evaluations.remove(slot);
                self.page.cancel_evaluation(detached.evaluation)?;
                continue;
            }
            let value = self.page.poll_evaluation(pending.evaluation)?;
            if matches!(value, Evaluation::Pending(_)) {
                slot += 1;
                continue;
            }
            let settled = self.evaluations.remove(slot);
            match settled.recipient {
                Recipient::Inspector { by_value, command } => {
                    let reply = self.evaluation_result(value, by_value, true);
                    Self::finish_command(command, reply);
                }
                Recipient::Extension { reply, .. } => Self::finish_script(value, reply),
            }
        }
        Ok(())
    }

    pub(super) fn abandon_evaluations(&mut self) {
        for pending in self.evaluations.drain(..) {
            if let Err(error) = self.page.cancel_evaluation(pending.evaluation) {
                eprintln!("manganese: failed to cancel an evaluation: {error}");
            }
        }
    }

    fn finish_command(request: RendererCommand, result: Result<String>) {
        let id = request.id;
        match result {
            Ok(value) => request.respond(format!(r#"{{"id":{id},"result":{value}}}"#).as_bytes()),
            Err(error) => {
                let (code, text) = error.message();
                let reply = format!(r#"{{"id":{id},"error":{{"code":{code},"message":{}}}}}"#, quote(&text));
                request.reject(reply.as_bytes());
            }
        }
    }
}
