
// Appended to LibWeb's service_worker/messages.rs in the static build.
#[unsafe(no_mangle)]
unsafe extern "C" fn lb_receive_service(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    global: *mut c_void,
    id: ak::Span<'_, u8>,
    url: ak::Span<'_, u8>,
    origin: &FfiOrigin,
    channel: &mut crate::html::message_port::browser_relay::Channel,
    data: ak::Span<'_, u8>,
) -> bool {
    let (vm, realm) = settings_object_argument(settings);
    let record = match channel.receive(vm, data.as_slice()) {
        Ok(Some(record)) => record,
        Ok(None) => return true,
        Err(()) => return false,
    };
    let (Ok(id), Ok(url)) = (str::from_utf8(id.as_slice()), str::from_utf8(url.as_slice())) else { return false; };
    let source = MessageSource::Client(ServiceWorkerClientSnapshot {
        id: id.to_owned(),
        url: url.to_owned(),
        r#type: ClientType::Window,
        frame_type: crate::service_worker::client::FrameType::TopLevel,
        visibility_state: crate::dom::document::DocumentVisibilityState::Visible,
        focused: true,
        ancestor_origins: Vec::new(),
    });
    // SAFETY: the worker roots this global for the life of its realm.
    let target = unsafe { CppEventTarget::from_raw(global) };
    // SAFETY: the host lends all origin fields for this call.
    let origin = unsafe { origin.to_origin() };
    dispatch_message_event(vm, realm, target, source, origin, record);
    true
}
