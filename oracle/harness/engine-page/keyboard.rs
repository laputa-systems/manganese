//! CDP keyboard commands supported by the confined page fixture.

use devtools_endpoint::dispatchable::{FieldKind, FieldValue};
use web_protocol::{KeyboardInput, MAX_INSERT_TEXT};

use super::{Error, Result};

pub(super) fn insert(params: Option<&[u8]>) -> Result<KeyboardInput> {
    let [Some(FieldValue::Utf16(units))] = super::fields(params, [super::required("text", FieldKind::Utf16)])? else {
        return Err(Error::Invalid("Missing text".into()));
    };
    let text = String::from_utf16(&units).map_err(|_| Error::Invalid("Invalid text".into()))?;
    if text.len() > MAX_INSERT_TEXT {
        return Err(Error::Invalid("Text exceeds insertion limit".into()));
    }
    Ok(KeyboardInput::Text(text))
}

pub(super) fn event(params: Option<&[u8]>) -> Result<KeyboardInput> {
    use FieldKind::{ArrayOf, Bool, Int, String as Text};
    let [kind, key, code, text, unmodified, windows, native, modifiers, repeat, keypad, system, location, commands] =
        super::fields(params, [
            super::required("type", Text), super::required("key", Text), super::optional("code", Text),
            super::optional("text", Text), super::optional("unmodifiedText", Text),
            super::optional("windowsVirtualKeyCode", Int), super::optional("nativeVirtualKeyCode", Int),
            super::optional("modifiers", Int), super::optional("autoRepeat", Bool), super::optional("isKeypad", Bool),
            super::optional("isSystemKey", Bool), super::optional("location", Int), super::optional("commands", ArrayOf(&Text)),
        ])?;
    if location.is_some_and(|v| v != FieldValue::Int(0))
        || [repeat, keypad, system].into_iter().flatten().any(|v| v != FieldValue::Bool(false))
    {
        return Err(Error::Unavailable("Unsupported key options".into()));
    }
    let (Some(FieldValue::String(kind)), Some(FieldValue::String(name))) = (kind, key) else {
        return Err(Error::Invalid("Missing keyboard event fields".into()));
    };
    if modifiers == Some(FieldValue::Int(2))
        && name == "a" && matches!(&code, Some(FieldValue::String(c)) if c == "KeyA")
        && windows == Some(FieldValue::Int(65)) && matches!(native, None | Some(FieldValue::Int(65)))
        && text.is_none() && unmodified.is_none()
    {
        match (kind.as_str(), &commands) {
            ("rawKeyDown", Some(FieldValue::List(items)))
                if matches!(items.as_slice(), [FieldValue::String(command)] if matches!(command.as_str(), "selectAll" | "SelectAll")) =>
                    return Ok(KeyboardInput::SelectAllDown),
            ("keyUp", None) => return Ok(KeyboardInput::SelectAllUp),
            _ => {}
        }
    }
    let shifted = modifiers == Some(FieldValue::Int(8));
    if commands.is_some() || (!shifted && modifiers.is_some_and(|v| v != FieldValue::Int(0))) {
        return Err(Error::Unavailable("Unsupported key options".into()));
    }
    let (key, expected) = match name.as_bytes() {
        b"Backspace" => ('\x08', "Backspace".into()),
        b"Enter" => ('\r', "Enter".into()),
        b" " => (' ', "Space".into()),
        [digit @ b'0'..=b'9'] => (char::from(*digit), format!("Digit{name}")),
        [letter @ b'a'..=b'z'] => (char::from(*letter), format!("Key{}", name.to_ascii_uppercase())),
        [letter @ b'A'..=b'Z'] => (char::from(*letter), format!("Key{name}")),
        _ => return Err(Error::Unavailable("Unsupported key".into())),
    };
    if shifted != key.is_ascii_uppercase() {
        return Err(Error::Unavailable("Unsupported key options".into()));
    }
    let physical = FieldValue::Int(key.to_ascii_uppercase() as i32);
    let split = code.is_some() && windows.as_ref() == Some(&physical)
        && native.as_ref().is_none_or(|value| value == &physical);
    let (input, types_text) = match kind.as_str() {
        "keyDown" if key == '\x08' => (KeyboardInput::Down(key), false),
        "keyUp" if key == '\x08' => (KeyboardInput::Up(key), false),
        _ if key == '\x08' => return Err(Error::Invalid("Invalid Backspace phase".into())),
        "keyDown" if shifted && split && text.is_none() => (KeyboardInput::ShiftRawDown(key), false),
        "char" if shifted && split => (KeyboardInput::ShiftCharacter(key), true),
        "keyUp" if shifted && split => (KeyboardInput::ShiftUp(key), false),
        _ if shifted => return Err(Error::Unavailable("Unsupported shifted key".into())),
        "keyDown" if split && key != '\r' && text.is_none() => (KeyboardInput::RawDown(key), false),
        "rawKeyDown" => (KeyboardInput::RawDown(key), false),
        "keyDown" => (KeyboardInput::Down(key), true),
        "char" => (KeyboardInput::Character(key), true),
        "keyUp" => (KeyboardInput::Up(key), false),
        _ => return Err(Error::Invalid("Invalid key event type".into())),
    };
    let virtual_key = if kind == "char" && !split { key } else { key.to_ascii_uppercase() } as i32;
    let typed = if types_text { key.to_string() } else { String::new() };
    if code.is_some_and(|v| v != FieldValue::String(expected))
        || [windows, native].into_iter().flatten().any(|v| v != FieldValue::Int(virtual_key) && v != FieldValue::Int(0))
        || text.unwrap_or_else(|| FieldValue::String(String::new())) != FieldValue::String(typed.clone())
        || unmodified.is_some_and(|v| v != FieldValue::String(typed))
    {
        return Err(Error::Invalid("Inconsistent keyboard event fields".into()));
    }
    Ok(input)
}
