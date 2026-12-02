"""Identify the managed document's factory, loader and response in Hydrogen's trace."""

import hashlib

from network_mojo_flow import method_names, unique


def document_loader(events: list[dict], network: int, url: str) -> None:
    browser = unique([e['pid'] for e in events if e['name'] == 'process_name' and
                      e['args']['name'] == 'Browser'], 'browser process')
    for interface, method in [('NetworkService', 'CreateNetworkContext'), ('NetworkContext', 'CreateURLLoaderFactory'),
                              ('URLLoaderFactory', 'CreateLoaderAndStart')]:
        method_names(events, interface, method, browser, network)
    events = [e for e in events if e['pid'] == network]
    slices = [e for e in events if e['ph'] == 'X']
    flows = [e for e in events if e['cat'] == 'loading' and e['ph'] in ('s', 'f')]

    def at_start(flow: dict) -> dict:
        matches = [e for e in slices if e['name'] == flow['name'] and
                   (e['tid'], e['ts']) == (flow['tid'], flow['ts'])]
        event, = matches
        return event

    def predecessor(event: dict) -> dict:
        end, = [e for e in flows if e['ph'] == 'f' and (e['tid'], e['ts']) == (event['tid'], event['ts'])]
        start, = [e for e in flows if e['ph'] == 's' and (e['name'], e['id']) == (end['name'], end['id'])]
        return at_start(start)

    def contains(parent: dict, child: dict) -> bool:
        return (parent['tid'] == child['tid'] and parent['ts'] <= child['ts'] and
                child['ts'] + child['dur'] <= parent['ts'] + parent['dur'])

    def dispatch(event: dict, interface: str, method: str) -> dict:
        stable = int.from_bytes(hashlib.sha256(f'network::mojom::{interface}::{method}'.encode()).digest()[:4], 'big')
        for parent in slices:
            if parent['name'] == 'Receive mojo message' and contains(parent, event):
                info = parent['args']['chrome_mojo_event_info']
                if info.get('ipc_hash') == stable and info.get('mojo_interface_tag') == f'network.mojom.{interface}':
                    return parent
        raise ValueError(f'{method} did not dispatch {event["name"]}')

    response, = [e for e in slices if e['name'] == 'network::URLLoader::SendResponseToClient' and e['args'].get('url') == url]
    loader = response
    while loader['name'] != 'CorsURLLoader::CorsURLLoader':
        previous = predecessor(loader)
        if previous['ts'] >= loader['ts']:
            raise ValueError('noncausal document loader flow')
        loader = previous
    if loader['args']['url'] != url:
        raise ValueError('document response originated from a different URL')
    request = dispatch(loader, 'URLLoaderFactory', 'CreateLoaderAndStart')
    start, = [e for e in slices if e['name'] == 'CorsURLLoaderFactory::CreateLoaderAndStart' and
              contains(request, e) and contains(e, loader)]
    factory = predecessor(start)
    if factory['name'] != 'CorsURLLoaderFactory::CorsURLLoaderFactory':
        raise ValueError('document request did not flow from factory creation')
    dispatch(factory, 'NetworkContext', 'CreateURLLoaderFactory')
    contexts = [e for e in slices if e['name'] == 'NetworkContext::NetworkContext' and e['ts'] < factory['ts']]
    if not contexts:
        raise ValueError('missing preceding network context creation')
    for context in contexts:
        dispatch(context, 'NetworkService', 'CreateNetworkContext')
