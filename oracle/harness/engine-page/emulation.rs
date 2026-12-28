use crate::browser::PageSettings;

#[derive(Clone, Default)]
pub(super) struct Overrides {
    viewport: Vec<(RendererClient, (u32, u32))>,
    locale: Vec<(RendererClient, String)>,
    time_zone: Vec<(RendererClient, String)>,
}

fn replace<T>(entries: &mut Vec<(RendererClient, T)>, client: RendererClient, next: Option<T>) {
    entries.retain(|(old, _)| old.is_active() && !old.same_session(&client));
    if let Some(value) = next { entries.push((client, value)); }
}

impl Overrides {
    pub(super) fn navigation(old: Option<&Tab>, events: &EventPublisher, frame: &str) -> std::result::Result<Self, String> {
        if let Some(old) = old {
            let mut active = old.overrides.clone();
            active.retain_active();
            return Ok(active);
        }
        let mut active = Self::default();
        for (client, message) in events.renderer_overrides(frame) {
            let cbor = to_cbor(&message).map_err(|_| "Cannot read page override")?;
            let command = Dispatchable::parse(&cbor).map_err(|_| "Invalid page override")?;
            if command.method() == b"Emulation.setDeviceMetricsOverride" {
                let size = Tab::metrics(command.params()).map_err(|error| error.message().1.into_owned())?;
                active.viewport.push((client, size));
            }
        }
        Ok(active)
    }

    pub(super) fn selected(&self) -> PageSettings {
        let (width, height) = self.viewport.last().map_or((DEFAULT_WIDTH, DEFAULT_HEIGHT), |(_, size)| *size);
        PageSettings {
            width, height,
            locale: self.locale.last().map_or("en-US", |(_, s)| s.as_str()).to_owned(),
            time_zone: self.time_zone.last().map_or("UTC", |(_, s)| s.as_str()).to_owned(),
        }
    }

    fn retain_active(&mut self) {
        self.viewport.retain(|(client, _)| client.is_active());
        self.locale.retain(|(client, _)| client.is_active());
        self.time_zone.retain(|(client, _)| client.is_active());
    }
}

impl Tab {
    fn apply_overrides(&mut self, next: Overrides) -> std::io::Result<()> {
        let settings = next.selected();
        self.page.emulate(&settings)?;
        self.width = settings.width;
        self.height = settings.height;
        self.overrides = next;
        Ok(())
    }

    pub(super) fn expire_overrides(&mut self) -> std::io::Result<()> {
        let state = &self.overrides;
        if state.viewport.iter().any(|(client, _)| !client.is_active())
            || state.locale.iter().chain(&state.time_zone).any(|(client, _)| !client.is_active()) {
            let mut next = state.clone();
            next.retain_active();
            self.apply_overrides(next)?;
        }
        Ok(())
    }

    fn emulate(&mut self, client: RendererClient, method: &str, params: Option<&[u8]>) -> Result<()> {
        let mut next = self.overrides.clone();
        match method {
            "Emulation.setDeviceMetricsOverride" => replace(&mut next.viewport, client, Some(Self::metrics(params)?)),
            "Emulation.clearDeviceMetricsOverride" => replace(&mut next.viewport, client, None),
            "Emulation.setLocaleOverride" => {
                let value = match fields(params, [optional("locale", FieldKind::String)])? {
                    [Some(FieldValue::String(value))] if !value.is_empty() => Some(value),
                    _ => None,
                };
                replace(&mut next.locale, client, value);
            }
            "Emulation.setTimezoneOverride" => {
                let [Some(FieldValue::String(zone))] = fields(params, [required("timezoneId", FieldKind::String)])? else {
                    return Err(Error::Invalid("Missing time zone".into()));
                };
                replace(&mut next.time_zone, client, (!zone.is_empty()).then_some(zone));
            }
            _ => return Err(Error::Unknown),
        }
        self.apply_overrides(next).map_err(|error| match error.kind() {
            std::io::ErrorKind::InvalidInput | std::io::ErrorKind::Unsupported =>
                Error::Invalid("Unsupported viewport, locale or time zone".into()),
            _ => Error::Page(error),
        })
    }
}
