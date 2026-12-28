enum Dispatch {
    Ready(String),
    Await { evaluation: std::num::NonZeroU64, by_value: bool },
}

pub(super) struct Awaited {
    evaluation: std::num::NonZeroU64,
    by_value: bool,
    command: RendererCommand,
}

impl Tab {
    pub(super) fn has_detached_evaluation(&self) -> bool {
        self.evaluations.iter().any(|pending| !pending.command.client().is_active())
    }

    pub(super) fn poll_evaluations(&mut self) -> std::io::Result<()> {
        let mut slot = 0;
        while slot < self.evaluations.len() {
            let pending = &self.evaluations[slot];
            if !pending.command.client().is_active() {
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
            let reply = self.evaluation_result(value, settled.by_value, true);
            Self::finish_command(settled.command, reply);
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
