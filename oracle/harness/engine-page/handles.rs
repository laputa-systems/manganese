use std::num::NonZeroU64;

use devtools_endpoint::registry::{IdSource, RandomIds};
use web_protocol::{CallArgument, CallMode, MAX_CALL_ARGUMENTS, MAX_OBJECTS, MAX_SCRIPT, ObjectKind};

pub(super) struct RemoteObject {
    id: String,
    client: RendererClient,
    group: Option<String>,
    object: NonZeroU64,
}

struct EvaluationOptions {
    by_value: bool,
    awaited: bool,
    group: Option<String>,
}

fn object_group(field: Option<FieldValue>) -> Result<Option<String>> {
    match field {
        Some(FieldValue::String(name)) if name.len() <= 256 => Ok(Some(name)),
        None => Ok(None),
        _ => Err(Error::Invalid("Invalid objectGroup".into())),
    }
}

fn unknown_object() -> Error {
    Error::Unavailable("Could not find object with given id".into())
}

impl Tab {
    fn check_capacity(&mut self, options: &EvaluationOptions) -> Result<()> {
        if options.awaited && self.evaluations.len() >= 16 {
            return Err(Error::Unavailable("Too many pending evaluations".into()));
        }
        if !options.by_value && !options.awaited {
            self.release_detached_objects()?;
            if self.objects.len() >= MAX_OBJECTS {
                return Err(Error::Unavailable("Too many retained objects".into()));
            }
        }
        Ok(())
    }

    fn retain_node(&mut self, node: u32, params: Option<&[u8]>, client: RendererClient) -> Result<String> {
        let [context, group] = fields(params, [
            optional("executionContextId", FieldKind::Int), optional("objectGroup", FieldKind::String),
        ])?;
        if context.is_some() && context != Some(FieldValue::Int(self.context)) {
            return Err(Error::Unavailable("Cannot find context with specified id".into()));
        }
        let options = EvaluationOptions { by_value: false, awaited: false, group: object_group(group)? };
        self.check_capacity(&options)?;
        let object = self.page.resolve_node(node)?;
        let value = self.retain_remote(object, ObjectKind::Node, client, options.group);
        Ok(format!(r#"{{"object":{value}}}"#))
    }

    fn retain_remote(&mut self, object: NonZeroU64, kind: ObjectKind, client: RendererClient, group: Option<String>) -> String {
        let fields = match kind {
            ObjectKind::Object => r#""type":"object""#,
            ObjectKind::Function => r#""type":"function""#,
            ObjectKind::Array => r#""type":"object","subtype":"array""#,
            ObjectKind::Node => r#""type":"object","subtype":"node""#,
            ObjectKind::Promise => r#""type":"object","subtype":"promise""#,
        };
        let id = RandomIds.target_id();
        let reply = format!(r#"{{{fields},"objectId":"{id}"}}"#);
        self.objects.push(RemoteObject { id, client, group, object });
        reply
    }

    fn inspected(&mut self, value: Evaluation, options: EvaluationOptions, client: RendererClient) -> Result<Dispatch> {
        let EvaluationOptions { by_value, awaited, group } = options;
        match value {
            Evaluation::Pending(evaluation) => Ok(Dispatch::Await { evaluation, by_value }),
            Evaluation::Retained(object, kind) if !by_value && !awaited => {
                let value = self.retain_remote(object, kind, client, group);
                Ok(Dispatch::Ready(format!(r#"{{"result":{value}}}"#)))
            }
            value => self.evaluation_result(value, by_value, awaited).map(Dispatch::Ready),
        }
    }

    fn object(&self, client: &RendererClient, id: &str) -> Result<&RemoteObject> {
        self.objects.iter().find(|entry| entry.id == id && client.same_session(&entry.client))
            .ok_or_else(unknown_object)
    }

    pub(super) fn has_detached_object(&self) -> bool {
        self.objects.iter().any(|entry| !entry.client.is_active())
    }

    pub(super) fn release_detached_objects(&mut self) -> std::io::Result<()> {
        self.release_matching(|entry| !entry.client.is_active())
    }

    fn release_matching(&mut self, matches: impl Fn(&RemoteObject) -> bool) -> std::io::Result<()> {
        for index in (0..self.objects.len()).rev() {
            let entry = &self.objects[index];
            if matches(entry) {
                self.page.release_object(entry.object)?;
                self.objects.swap_remove(index);
            }
        }
        Ok(())
    }

    fn release_object(&mut self, params: Option<&[u8]>, client: &RendererClient) -> Result<()> {
        let [id] = fields(params, [required("objectId", FieldKind::String)])?;
        let Some(FieldValue::String(id)) = id else { return Err(Error::Invalid("objectId".into())); };
        let object = self.object(client, &id)?.object;
        Ok(self.release_matching(|entry| entry.object == object)?)
    }

    fn release_group(&mut self, params: Option<&[u8]>, client: &RendererClient) -> Result<()> {
        let [group] = fields(params, [required("objectGroup", FieldKind::String)])?;
        let group = object_group(group)?;
        Ok(self.release_matching(|entry| client.same_session(&entry.client) && entry.group == group)?)
    }

    fn call_function(&mut self, params: Option<&[u8]>, client: RendererClient) -> Result<Dispatch> {
        use FieldKind::{ArrayOf, Bool, Int, Json, Object, ObjectWith, String as Text, Utf16};
        const ARGUMENT: FieldKind = ObjectWith(&[
            Field { name: "objectId", kind: Text, optional: true },
            Field { name: "value", kind: Json, optional: true },
            Field { name: "unserializableValue", kind: Text, optional: true },
        ]);
        let [source, object, context, unique, arguments, by_value, awaited, group, gesture, effects, options] = fields(params, [
            required("functionDeclaration", Utf16), optional("objectId", Text),
            optional("executionContextId", Int), optional("uniqueContextId", Text),
            optional("arguments", ArrayOf(&ARGUMENT)), optional("returnByValue", Bool),
            optional("awaitPromise", Bool), optional("objectGroup", Text), optional("userGesture", Bool),
            optional("throwOnSideEffect", Bool), optional("serializationOptions", Object),
        ])?;
        if [gesture, effects].contains(&Some(FieldValue::Bool(true))) || options.is_some() {
            return Err(Error::Unavailable("Unsupported call option".into()));
        }
        let mut group = object_group(group)?;
        let receiver = match (object, context, unique) {
            (Some(FieldValue::String(id)), None, None) => {
                let entry = self.object(&client, &id)?;
                if group.is_none() { group = entry.group.clone(); }
                Some(entry.object)
            }
            (None, Some(FieldValue::Int(id)), None) if id == self.context => None,
            (None, None, Some(FieldValue::String(text))) if UniqueContextId::parse(&text) == Some(self.unique) => None,
            (None, Some(_), None) | (None, None, Some(_)) => {
                return Err(Error::Unavailable("Cannot find context with specified id".into()));
            }
            _ => return Err(Error::Invalid("Specify one object or execution context".into())),
        };
        let by_value = matches!(by_value, Some(FieldValue::Bool(true)));
        let awaited = matches!(awaited, Some(FieldValue::Bool(true)));
        let mode = match (by_value, awaited) {
            (true, true) => CallMode::AwaitValue,
            (true, false) => CallMode::Value,
            (false, false) => CallMode::Handle,
            (false, true) => return Err(Error::Unavailable("Awaited calls require returnByValue".into())),
        };
        let Some(FieldValue::Utf16(mut units)) = source else { return Err(Error::Invalid("functionDeclaration".into())); };
        if units.len() > MAX_SCRIPT / 2 { return Err(Error::Invalid("Declaration exceeds 1 MiB".into())); }
        let declaration = (units.len() * 2) as u32;
        let mut args = Vec::new();
        if let Some(FieldValue::List(items)) = arguments {
            if items.len() > MAX_CALL_ARGUMENTS { return Err(Error::Invalid("Too many arguments".into())); }
            for item in items {
                let FieldValue::Record(fields) = item else { return Err(Error::Invalid("argument".into())); };
                args.push(match fields.as_slice() {
                    [None, None, None] => CallArgument::Undefined,
                    [Some(FieldValue::String(id)), None, None] => CallArgument::Object(self.object(&client, id)?.object),
                    [None, Some(FieldValue::Json(json)), None] => {
                        let start = units.len();
                        units.extend(json.encode_utf16().take(MAX_SCRIPT / 2 - start + 1));
                        if units.len() > MAX_SCRIPT / 2 { return Err(Error::Invalid("Call exceeds 1 MiB".into())); }
                        CallArgument::Json { bytes: ((units.len() - start) * 2) as u32 }
                    }
                    _ => return Err(Error::Invalid("Invalid or unsupported call argument".into())),
                });
            }
        }
        let data = web_protocol::Utf16::Script.encode(&units).map_err(|_| Error::Invalid("Invalid call".into()))?;
        let options = EvaluationOptions { by_value, awaited, group };
        self.check_capacity(&options)?;
        let value = self.page.call_function(receiver, declaration, args, mode, &data)?;
        self.inspected(value, options, client)
    }
}
