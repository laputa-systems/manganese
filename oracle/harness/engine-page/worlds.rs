use web_protocol::{MAX_WORLDS, WorldSlot};

pub(super) struct Worlds {
    reserved: [bool; MAX_WORLDS as usize],
    contexts: Vec<IsolatedWorld>,
}

struct IsolatedWorld {
    name: String,
    slot: WorldSlot,
    unique: UniqueContextId,
}

impl Worlds {
    pub(super) fn new(scripts: &[(Option<WorldSlot>, String)]) -> Self {
        let mut reserved = [false; MAX_WORLDS as usize];
        for (slot, _) in scripts {
            if let Some(slot) = slot { reserved[usize::from(slot.get() - 1)] = true; }
        }
        Self { reserved, contexts: Vec::new() }
    }

    fn available(&self) -> Option<WorldSlot> {
        let index = self.reserved.iter().position(|used| !used)?;
        WorldSlot::new(index as u8 + 1).ok()
    }

    fn reserve(&mut self, slot: WorldSlot) {
        self.reserved[usize::from(slot.get() - 1)] = true;
    }
}

impl IsolatedWorld {
    fn id(&self, main: i32) -> i32 {
        main + i32::from(self.slot.get())
    }

    fn notify(&self, tab: &Tab, client: &RendererClient) {
        client.notify(format!(
            r#"{{"method":"Runtime.executionContextCreated","params":{{"context":{{"id":{},"origin":"","name":{},"uniqueId":"{}","auxData":{{"isDefault":false,"type":"isolated","frameId":"{}"}}}}}}}}"#,
            self.id(tab.context), quote(&self.name), self.unique, tab.frame,
        ).as_bytes());
    }
}

impl Tab {
    pub(super) fn run_script(&mut self, extension: &crate::extensions::Injection, script: &web_protocol::ExtensionScript,
                             events: &EventPublisher, reply: smol::channel::Sender<String>) -> Option<()> {
        if self.evaluations.len() >= 16 { return None; }
        let (route, runtime, source) = extension.script(script)?;
        if matches!(script, web_protocol::ExtensionScript::AllFramesFile(_)) {
            let selector = "iframe, frame".encode_utf16().collect::<Vec<_>>();
            if self.page.query_selector(0, &selector).ok()?.is_some() { return None; }
        }
        let (slot, result) = if matches!(script, web_protocol::ExtensionScript::MainFile(_)) {
            (None, self.page.evaluate(&source.encode_utf16().collect::<Vec<_>>(), true, false, None))
        } else {
            let slot = match self.mailbox.world(route) {
                Some(slot) => slot,
                None => {
                    let slot = self.worlds.available()?;
                    self.page.install_extension(slot, runtime).ok()?;
                    self.worlds.reserve(slot);
                    self.mailbox.bind(Some(slot), route);
                    slot
                }
            };
            (Some(slot), self.page.evaluate_extension(slot, source))
        };
        match result {
            Ok(Evaluation::Pending(evaluation)) => {
                self.evaluations.push(Awaited { evaluation, recipient: Recipient::Extension { slot, reply } });
                self.poll_requests(events).ok()
            }
            value => {
                self.poll_requests(events).ok()?;
                Self::finish_script(value.ok()?, reply);
                Some(())
            }
        }
    }

    fn finish_script(result: Evaluation, reply: smol::channel::Sender<String>) {
        let value = match result {
            Evaluation::ByValue(value) => value,
            Evaluation::Returned(Value::Boolean(value)) => InspectorValue::Boolean(value),
            Evaluation::Returned(Value::Number(n)) if n.is_finite() => InspectorValue::Number(n),
            Evaluation::Returned(Value::String(units)) => InspectorValue::String(units),
            Evaluation::Returned(Value::Undefined | Value::Null | Value::Number(_)) => InspectorValue::Null,
            _ => return,
        };
        let mut json = String::new();
        write_value(&value, &mut json);
        if json.len() <= web_protocol::MAX_WORKER_MESSAGE { let _ = reply.try_send(json); }
    }

    fn create_isolated_world(&mut self, params: Option<&[u8]>) -> Result<String> {
        use FieldKind::{Bool, String as Text};
        let [frame, name, access, alias] = fields(params, [
            required("frameId", Text), optional("worldName", Text),
            optional("grantUniveralAccess", Bool), optional("grantUniversalAccess", Bool),
        ])?;
        if !matches!(frame, Some(FieldValue::String(frame)) if frame == self.frame) {
            return Err(Error::Unavailable("No frame for given id".into()));
        }
        if [access, alias].contains(&Some(FieldValue::Bool(true))) {
            return Err(Error::Unavailable("Universal access is unavailable".into()));
        }
        let name = match name {
            Some(FieldValue::String(text)) if text.len() <= 256 => text,
            None => String::new(),
            _ => return Err(Error::Invalid("Invalid worldName".into())),
        };
        let reply = |id: i32| format!(r#"{{"executionContextId":{id}}}"#);
        if !name.is_empty() && let Some(world) = self.worlds.contexts.iter().find(|world| world.name == name) {
            return Ok(reply(world.id(self.context)));
        }
        let slot = self.worlds.available()
            .ok_or_else(|| Error::Unavailable("Isolated world limit reached".into()))?;
        self.page.create_world(slot)?;
        self.worlds.reserve(slot);
        let world = IsolatedWorld { slot, name, unique: UniqueContextId::random() };
        let id = world.id(self.context);
        self.runtime.retain(RendererClient::is_active);
        for client in &self.runtime { world.notify(self, client); }
        self.worlds.contexts.push(world);
        Ok(reply(id))
    }
}
