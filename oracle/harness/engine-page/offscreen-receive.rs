
// Appended to LibWeb's service_worker/service_worker_container.rs in the static build.
#[unsafe(no_mangle)]
extern "C" fn lb_receive_client(
    settings: &crate::bindings::cpp_cell::LentCppCell<crate::bindings::cpp_cell::cpp_class::EnvironmentSettingsObject>,
    source: ak::Span<'_, u8>,
    origin: ak::Span<'_, u8>,
    channel: &mut crate::html::message_port::browser_relay::Channel,
    data: ak::Span<'_, u8>,
) -> bool {
    let (vm, realm) = crate::bindings::environment_settings_object::settings_object_argument(settings);
    let (Ok(script_url), Ok(origin)) = (str::from_utf8(source.as_slice()), str::from_utf8(origin.as_slice())) else {
        return false;
    };
    let record = match channel.receive(vm, data.as_slice()) {
        Ok(Some(record)) => record,
        Ok(None) => return true,
        Err(()) => return false,
    };
    if !realm_data(vm, realm).service_worker_client_message_queue.enabled.get() {
        TransferRecord::discard(record);
        return false;
    }
    let descriptor = ServiceWorkerDescriptor { id: 1, script_url: script_url.to_owned(), state: ServiceWorkerState::Activated };
    dispatch_client_record(vm, realm, &descriptor, origin, record);
    true
}
