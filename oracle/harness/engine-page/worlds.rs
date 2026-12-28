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
        let index = self.worlds.reserved.iter().position(|used| !used)
            .ok_or_else(|| Error::Unavailable("Isolated world limit reached".into()))?;
        let slot = WorldSlot::new(index as u8 + 1).map_err(|_| Error::Unavailable("Invalid world slot".into()))?;
        self.page.create_world(slot)?;
        self.worlds.reserved[index] = true;
        let world = IsolatedWorld { slot, name, unique: UniqueContextId::random() };
        let id = world.id(self.context);
        self.runtime.retain(RendererClient::is_active);
        for client in &self.runtime { world.notify(self, client); }
        self.worlds.contexts.push(world);
        Ok(reply(id))
    }
}
