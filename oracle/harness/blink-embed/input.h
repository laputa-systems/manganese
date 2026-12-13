#include <algorithm>
#include <cmath>

#include "base/json/json_reader.h"
#include "base/json/json_writer.h"
#include "base/numerics/safe_conversions.h"
#include "base/strings/utf_string_conversions.h"
#include "third_party/blink/public/common/input/web_coalesced_input_event.h"
#include "third_party/blink/public/common/input/web_keyboard_event.h"
#include "third_party/blink/public/common/input/web_mouse_wheel_event.h"
#include "third_party/blink/public/web/web_range.h"
#include "third_party/blink/public/web/web_input_method_controller.h"
#include "third_party/blink/renderer/core/input/event_handler.h"
#include "third_party/blink/renderer/core/layout/layout_box.h"
#include "third_party/blink/renderer/core/scroll/scrollable_area.h"
#include "ui/base/ime/ime_text_span.h"
#include "ui/events/keycodes/dom/keycode_converter.h"
#include "ui/latency/latency_info.h"

namespace {
using Event = blink::WebInputEvent;
constexpr int kViewportWidth = 640;
constexpr int kViewportHeight = 480;

int InputModifiers(const base::DictValue& params) {
  const int keys = params.FindInt("modifiers").value_or(0);
  const int buttons = params.FindInt("buttons").value_or(0);
  const int location = params.FindInt("location").value_or(0);
  int flags = Event::kFromDebugger;
  if (keys & 1) flags |= Event::kAltKey;
  if (keys & 2) flags |= Event::kControlKey;
  if (keys & 4) flags |= Event::kMetaKey;
  if (keys & 8) flags |= Event::kShiftKey;
  if (buttons & 1) flags |= Event::kLeftButtonDown;
  if (buttons & 2) flags |= Event::kRightButtonDown;
  if (buttons & 4) flags |= Event::kMiddleButtonDown;
  if (buttons & 8) flags |= Event::kBackButtonDown;
  if (buttons & 16) flags |= Event::kForwardButtonDown;
  if (location & 1) flags |= Event::kIsLeft;
  if (location & 2) flags |= Event::kIsRight;
  if (params.FindBool("autoRepeat").value_or(false)) flags |= Event::kIsAutoRepeat;
  if (params.FindBool("isKeypad").value_or(false)) flags |= Event::kIsKeyPad;
  return flags;
}

base::TimeTicks InputTime(const base::DictValue& params) {
  const auto timestamp = params.FindDouble("timestamp");
  if (!timestamp) return base::TimeTicks::Now();
  const auto time = base::Time::UnixEpoch() + base::Seconds(*timestamp);
  return base::TimeTicks::Now() - (base::Time::Now() - time);
}

void ScrollWheel(blink::WebLocalFrame& frame, const blink::WebMouseWheelEvent& wheel) {
  using Action = blink::WebMouseWheelEvent::EventAction;
  if (wheel.event_action == Action::kPageZoom) return;
  auto* root = static_cast<blink::WebLocalFrameImpl&>(frame).GetFrame();
  const blink::HitTestLocation location(wheel.PositionInRootFrame());
  auto hit = root->GetEventHandler().HitTestResultAtLocation(location);
  float x = -wheel.delta_x;
  float y = -wheel.delta_y;
  if (wheel.event_action == Action::kScrollHorizontal && x == 0) {
    x = std::exchange(y, 0);
  }
  const auto chains = [](blink::EOverscrollBehavior behavior) {
    return behavior == blink::EOverscrollBehavior::kAuto || behavior == blink::EOverscrollBehavior::kChain;
  };
  for (auto& area : blink::ScrollableAreaTraversal(hit.InnerNode())) {
    if (x == 0 && y == 0) break;
    const auto consumption = area.UserScroll(wheel.delta_units, blink::ScrollOffset(x, y),
        cc::ScrollSourceType::kRelativeScroll, {});
    x = consumption.unused_scroll_delta_x;
    y = consumption.unused_scroll_delta_y;
    if (const auto* box = area.GetLayoutBox()) {
      if (!chains(box->StyleRef().OverscrollBehaviorX())) x = 0;
      if (!chains(box->StyleRef().OverscrollBehaviorY())) y = 0;
    }
  }
}

std::string MouseInput(blink::WebLocalFrame& frame, blink::WebFrameWidget& widget,
                       const base::DictValue& params) {
  const auto* type = params.FindString("type");
  const auto x = params.FindDouble("x");
  const auto y = params.FindDouble("y");
  if (!type || !x || !y) return "Failed to deserialize mouse event";
  constexpr std::pair<std::string_view, Event::Type> types[] = {
      {"mousePressed", Event::Type::kMouseDown}, {"mouseReleased", Event::Type::kMouseUp},
      {"mouseMoved", Event::Type::kMouseMove}, {"mouseWheel", Event::Type::kMouseWheel}};
  const auto found = std::ranges::find_if(types, [&](const auto& entry) { return entry.first == *type; });
  if (found == std::end(types)) return "Unexpected event type '" + *type + "'";
  using Button = blink::WebMouseEvent::Button;
  constexpr struct { std::string_view name; Button button; int modifier; } buttons[] = {
      {"", Button::kNoButton, 0}, {"none", Button::kNoButton, 0},
      {"left", Button::kLeft, Event::kLeftButtonDown},
      {"middle", Button::kMiddle, Event::kMiddleButtonDown},
      {"right", Button::kRight, Event::kRightButtonDown},
      {"back", Button::kBack, Event::kBackButtonDown},
      {"forward", Button::kForward, Event::kForwardButtonDown}};
  const auto* name = params.FindString("button");
  const auto button = std::ranges::find_if(buttons, [&](const auto& entry) {
    return entry.name == (name ? *name : "");
  });
  if (button == std::end(buttons)) return "Invalid mouse button";
  const auto modifiers = InputModifiers(params) | button->modifier;
  const auto time = InputTime(params);
  blink::WebMouseEvent mouse(found->second, modifiers, time);
  blink::WebMouseWheelEvent wheel(Event::Type::kMouseWheel, modifiers, time);
  auto& event = found->second == Event::Type::kMouseWheel
      ? static_cast<blink::WebMouseEvent&>(wheel) : mouse;
  if (&event == &wheel) {
    const auto dx = params.FindDouble("deltaX");
    const auto dy = params.FindDouble("deltaY");
    if (!dx || !dy) return "'deltaX' and 'deltaY' are expected for mouseWheel event";
    wheel.delta_x = -*dx;
    wheel.delta_y = -*dy;
    wheel.wheel_ticks_x = (*dx < 0) - (*dx > 0);
    wheel.wheel_ticks_y = (*dy < 0) - (*dy > 0);
    wheel.phase = blink::WebMouseWheelEvent::kPhaseBegan;
    wheel.delta_units = ui::ScrollGranularity::kScrollByPrecisePixel;
    wheel.event_action = blink::WebMouseWheelEvent::GetPlatformSpecificDefaultEventAction(wheel);
  }
  const auto* pointer = params.FindString("pointerType");
  event.pointer_type = pointer && *pointer == "pen"
      ? blink::WebPointerProperties::PointerType::kPen
      : blink::WebPointerProperties::PointerType::kMouse;
  event.button = button->button;
  event.click_count = params.FindInt("clickCount").value_or(0);
  event.force = params.FindDouble("force").value_or(0);
  event.tangential_pressure = params.FindDouble("tangentialPressure").value_or(0);
  event.tilt_x = params.FindDouble("tiltX").value_or(0);
  event.tilt_y = params.FindDouble("tiltY").value_or(0);
  event.twist = params.FindInt("twist").value_or(0);
  const auto point = widget.DIPsToBlinkSpace(gfx::PointF(*x, *y));
  event.SetPositionInWidget(point);
  event.SetPositionInScreen(point);
  const auto handled = widget.HandleInputEvent(blink::WebCoalescedInputEvent(event, ui::LatencyInfo()));
  // A non-composited widget has no input handler on a compositor thread to perform default scrolling.
  if (&event == &wheel && handled == blink::WebInputEventResult::kNotHandled)
    ScrollWheel(frame, wheel);
  return {};
}

std::string KeyboardInput(blink::WebFrameWidget& widget, const base::DictValue& params) {
  const auto* type = params.FindString("type");
  if (!type) return "Failed to deserialize key event";
  constexpr std::pair<std::string_view, Event::Type> types[] = {
      {"keyDown", Event::Type::kKeyDown}, {"rawKeyDown", Event::Type::kRawKeyDown},
      {"keyUp", Event::Type::kKeyUp}, {"char", Event::Type::kChar}};
  const auto found = std::ranges::find_if(types, [&](const auto& entry) { return entry.first == *type; });
  if (found == std::end(types)) return "Unexpected event type '" + *type + "'";
  blink::WebKeyboardEvent event(found->second, InputModifiers(params), InputTime(params));
  for (auto [name, target] : {std::pair{"text", &event.text},
                              std::pair{"unmodifiedText", &event.unmodified_text}}) {
    if (const auto* value = params.FindString(name)) {
      const auto text = base::UTF8ToUTF16(*value);
      if (text.size() >= std::size(*target)) return std::string("Invalid '") + name + "' parameter";
      std::ranges::copy(text, std::begin(*target));
    }
  }
  event.windows_key_code = params.FindInt("windowsVirtualKeyCode").value_or(0);
  event.native_key_code = params.FindInt("nativeVirtualKeyCode").value_or(0);
  event.is_system_key = params.FindBool("isSystemKey").value_or(false);
  if (const auto* code = params.FindString("code"))
    event.dom_code = static_cast<int>(ui::KeycodeConverter::CodeStringToDomCode(*code));
  if (const auto* key = params.FindString("key"))
    event.dom_key = static_cast<int>(ui::KeycodeConverter::KeyStringToDomKey(*key));
  if (const auto* commands = params.FindList("commands")) {
    if (!std::ranges::all_of(*commands, [](const auto& value) { return value.is_string(); }))
      return "Invalid 'commands' parameter";
    for (const auto& command : *commands)
      widget.AddEditCommandForNextKeyEvent(blink::WebString::FromUtf8(command.GetString()), {});
  }
  widget.HandleInputEvent(blink::WebCoalescedInputEvent(event, ui::LatencyInfo()));
  widget.ClearEditCommands();
  return {};
}

std::string SetMetrics(blink::WebLocalFrame& frame, blink::WebFrameWidget& widget,
                       const base::DictValue& params) {
  const auto width = params.FindInt("width");
  const auto height = params.FindInt("height");
  const auto ratio = params.FindDouble("deviceScaleFactor");
  const auto mobile = params.FindBool("mobile");
  if (!width || !height || !ratio || !mobile) return "Failed to deserialize device metrics";
  if (*width < 0 || *height < 0 || *width > 10000000 || *height > 10000000)
    return "Width and height values must be positive, not greater than 10000000";
  if (*ratio < 0 || !std::isfinite(static_cast<float>(*ratio)))
    return "deviceScaleFactor must be non-negative";
  const double scale = params.FindDouble("scale").value_or(1);
  if (scale <= 0 || scale > 10) return "scale must be positive, not greater than 10";
  const int screen_width = params.FindInt("screenWidth").value_or(0);
  const int screen_height = params.FindInt("screenHeight").value_or(0);
  if (screen_width < 0 || screen_height < 0 || screen_width > 10000000 || screen_height > 10000000)
    return "Screen width and height values must be positive, not greater than 10000000";
  const auto x = params.FindInt("positionX");
  const auto y = params.FindInt("positionY");
  if (x.value_or(0) < 0 || y.value_or(0) < 0 || x.value_or(0) > screen_width || y.value_or(0) > screen_height)
    return "View position should be on the screen";
  // WebView::EnableDeviceEmulation requires a composited widget's LayerTreeHost.
  auto* root = static_cast<blink::WebLocalFrameImpl&>(frame).GetFrame();
  root->GetPage()->SetInspectorDeviceScaleFactorOverride(*ratio == 0 ? 1 : *ratio);
  root->MediaQueryAffectingValueChangedForLocalSubtree(blink::MediaValueChange::kOther);
  auto* settings = frame.View()->GetSettings();
  settings->SetViewportEnabled(*mobile);
  settings->SetViewportMetaEnabled(*mobile);
  settings->SetTextSizeAdjustEnabled(*mobile);
  widget.Resize(gfx::Size(*width ? *width : base::ClampRound(kViewportWidth / scale),
                          *height ? *height : base::ClampRound(kViewportHeight / scale)));
  return {};
}

std::string RunWidgetCommand(blink::WebLocalFrame& frame, blink::WebFrameWidget& widget,
                             std::string_view method, const base::DictValue& params) {
  if (method == "Input.dispatchMouseEvent") return MouseInput(frame, widget, params);
  if (method == "Input.dispatchKeyEvent") return KeyboardInput(widget, params);
  if (method == "Emulation.setDeviceMetricsOverride") return SetMetrics(frame, widget, params);
  const auto* text = params.FindString("text");
  if (!text) return "Failed to deserialize text";
  if (auto* input = widget.GetActiveWebInputMethodController())
    input->CommitText(blink::WebString::FromUtf8(*text), {}, blink::WebRange(), 0);
  return {};
}

int WidgetCommand(blink::WebLocalFrame& frame, blink::WebFrameWidget& widget,
                  std::string_view method, int id, std::string_view message,
                  char* output, size_t capacity) {
  const auto request = base::JSONReader::ReadDict(message, base::JSON_PARSE_RFC);
  const auto* params = request ? request->FindDict("params") : nullptr;
  const auto error = params ? RunWidgetCommand(frame, widget, method, *params) : "Invalid parameters";
  base::DictValue response;
  response.Set("id", id);
  if (error.empty()) {
    response.Set("result", base::DictValue());
  } else {
    base::DictValue details;
    details.Set("code", -32602);
    details.Set("message", error);
    response.Set("error", std::move(details));
  }
  const auto json = base::WriteJson(response);
  if (!json || json->size() > capacity) return -1;
  std::memcpy(output, json->data(), json->size());
  base::RunLoop().RunUntilIdle();
  return static_cast<int>(json->size());
}
}
