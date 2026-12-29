use crate::browser::PageSettings;

#[derive(Clone, Copy)]
struct Viewport {
    width: u32,
    height: u32,
}

enum Emulation {
    Metrics(Option<Viewport>),
    Locale(Option<String>),
    TimeZone(Option<String>),
}

impl Emulation {
    fn parse(method: &[u8], params: Option<&[u8]>) -> Result<Option<Self>> {
        Ok(Some(match method {
            b"Emulation.setDeviceMetricsOverride" => Self::Metrics(Some(Tab::metrics(params)?)),
            b"Emulation.clearDeviceMetricsOverride" => Self::Metrics(None),
            b"Emulation.setLocaleOverride" => Self::Locale(match fields(params, [optional("locale", FieldKind::String)])? {
                [Some(FieldValue::String(value))] if !value.is_empty() => Some(value),
                _ => None,
            }),
            b"Emulation.setTimezoneOverride" => {
                let [Some(FieldValue::String(zone))] = fields(params, [required("timezoneId", FieldKind::String)])? else {
                    return Err(Error::Invalid("Missing time zone".into()));
                };
                Self::TimeZone((!zone.is_empty()).then_some(zone))
            }
            _ => return Ok(None),
        }))
    }
}

#[derive(Clone, Default)]
pub(super) struct Overrides {
    viewport: Vec<(RendererClient, Viewport)>,
    locale: Vec<(RendererClient, String)>,
    time_zone: Vec<(RendererClient, String)>,
}

fn replace<T>(entries: &mut Vec<(RendererClient, T)>, client: RendererClient, next: Option<T>) {
    entries.retain(|(old, _)| old.is_active() && !old.same_session(&client));
    if let Some(value) = next { entries.push((client, value)); }
}

impl Overrides {
    pub(super) fn navigation(old: Option<&Tab>, events: &EventPublisher, frame: &str) -> Result<Self> {
        if let Some(old) = old {
            let mut active = old.overrides.clone();
            active.retain_active();
            return Ok(active);
        }
        let mut active = Self::default();
        for (client, message) in events.renderer_overrides(frame) {
            let cbor = to_cbor(&message).map_err(|_| Error::Invalid("Cannot read page override".into()))?;
            let command = Dispatchable::parse(&cbor).map_err(|_| Error::Invalid("Invalid page override".into()))?;
            if let Some(Emulation::Metrics(Some(size))) = Emulation::parse(command.method(), command.params())? {
                active.viewport.push((client, size));
            }
        }
        Ok(active)
    }

    pub(super) fn viewport(&self) -> Option<(u32, u32)> {
        self.viewport.last().map(|(_, size)| (size.width, size.height))
    }

    pub(super) fn selected(&self) -> PageSettings {
        let (width, height) = self.viewport().unwrap_or((DEFAULT_WIDTH, DEFAULT_HEIGHT));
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

    fn emulate(&mut self, client: RendererClient, change: Emulation) -> Result<()> {
        let mut next = self.overrides.clone();
        match change {
            Emulation::Metrics(value) => replace(&mut next.viewport, client, value),
            Emulation::Locale(value) => replace(&mut next.locale, client, value),
            Emulation::TimeZone(value) => replace(&mut next.time_zone, client, value),
        }
        self.apply_overrides(next).map_err(|error| match error.kind() {
            std::io::ErrorKind::InvalidInput | std::io::ErrorKind::Unsupported =>
                Error::Invalid("Unsupported viewport, locale or time zone".into()),
            _ => Error::Page(error),
        })
    }
}
