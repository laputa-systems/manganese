#pragma once

#include <AK/Base64.h>
#include <LibRequests/NetworkError.h>
#include <LibURL/Origin.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CookieJar.h>
#include <LibWebView/ViewImplementation.h>

namespace WebView::HostInspection {

inline JsonValue cookies(ViewImplementation& view, URL::URL const& url)
{
    JsonArray rows;
    for (auto const& cookie : view.session().cookie_jar->get_all_cookies_webdriver(url)) {
        JsonObject item;
        item.set("name"sv, cookie.name);
        item.set("value"sv, cookie.value);
        item.set("domain"sv, cookie.domain);
        item.set("path"sv, cookie.path);
        item.set("secure"sv, cookie.secure);
        item.set("httpOnly"sv, cookie.http_only);
        item.set("session"sv, !cookie.persistent);
        rows.must_append(move(item));
    }
    JsonObject result;
    result.set("cookies"sv, move(rows));
    return result;
}

inline JsonObject packet(u64 id, StringView phase)
{
    JsonObject result;
    result.set("phase"sv, phase);
    result.set("request"sv, String::number(id));
    return result;
}

inline void watch(ViewImplementation& view, auto send)
{
    view.on_network_request_started = [send](u64 id, URL::URL const& url, ByteString const& method,
        auto const&, ByteBuffer, Optional<String> initiator, String, bool navigation, auto) {
        auto start = packet(id, "start"sv);
        start.set("url"sv, url.serialize());
        start.set("method"sv, MUST(String::from_utf8(method.view())));
        start.set("navigation"sv, navigation);
        if (initiator.has_value())
            start.set("initiator"sv, *initiator);
        send(move(start));
    };
    view.on_network_response_headers_received = [send](u64 id, u32 status, auto const&, auto const&, auto) {
        auto headers = packet(id, "headers"sv);
        headers.set("status"sv, status);
        send(move(headers));
    };
    view.on_network_response_body_received = [send](u64 id, ByteBuffer data) {
        auto bytes = data.bytes();
        while (!bytes.is_empty()) {
            auto chunk = bytes.slice(0, min(bytes.size(), static_cast<size_t>(32768)));
            auto part = packet(id, "body"sv);
            part.set("base64"sv, MUST(encode_base64(chunk)));
            send(move(part));
            bytes = bytes.slice(chunk.size());
        }
    };
    view.on_network_request_finished = [send](u64 id, u64 bytes, auto const&, Optional<Requests::NetworkError> const& error) {
        auto end = packet(id, "end"sv);
        end.set("bytes"sv, bytes);
        end.set("failed"sv, error.has_value());
        end.set("canceled"sv, error == Requests::NetworkError::CanceledByEmbedder);
        send(move(end));
    };
    view.did_connect_devtools_client();
}

}
