// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! D-Bus, over which a Linux desktop offers its services. Only what SIECode needs of it: calls to
//! the user's own bus, their answers and signals.
use std::collections::VecDeque;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

/// How long a service may take to answer. Questions to the user are answered with signals.
const ANSWER: Duration = Duration::from_secs(30);
/// More than any answer that SIECode asks for.
const LARGEST: usize = 16 * 1024 * 1024;
/// How deep values may lie in each other, as the protocol itself says.
const DEEPEST: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Byte(u8),
    Bool(bool),
    Number(u32),
    /// A number of a kind that SIECode reads past.
    Other(u64),
    Text(String),
    Path(String),
    Signature(String),
    /// The signature of what it holds, and that.
    Array(String, Vec<Value>),
    Struct(Vec<Value>),
    Entry(Box<(Value, Value)>),
    Variant(Box<Value>),
}

impl Value {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(text.into())
    }

    pub fn path(path: impl Into<String>) -> Self {
        Self::Path(path.into())
    }

    pub fn paths(paths: Vec<Value>) -> Self {
        Self::Array("o".into(), paths)
    }

    /// Named values of any kind, as services take their options.
    pub fn options<const N: usize>(options: [(&str, Value); N]) -> Self {
        let entry = |(name, value)| {
            Self::Entry(Box::new((Self::text(name), Self::Variant(Box::new(value)))))
        };
        Self::Array("{sv}".into(), options.map(entry).into())
    }

    /// Named texts.
    pub fn texts<const N: usize>(texts: [(&str, &str); N]) -> Self {
        let entry = |(name, text)| Self::Entry(Box::new((Self::text(name), Self::text(text))));
        Self::Array("{ss}".into(), texts.map(entry).into())
    }

    pub fn bytes(bytes: &[u8]) -> Self {
        Self::Array(
            "y".into(),
            bytes.iter().map(|byte| Self::Byte(*byte)).collect(),
        )
    }

    /// The text of a text or a path.
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(text) | Self::Path(text) => Some(text),
            _ => None,
        }
    }

    /// What an array or a structure holds.
    pub fn items(&self) -> &[Value] {
        match self {
            Self::Array(_, items) | Self::Struct(items) => items,
            _ => &[],
        }
    }

    /// The value of this name among named ones, out of its variant.
    pub fn named(&self, wanted: &str) -> Option<&Value> {
        self.items().iter().find_map(|item| match item {
            Self::Entry(entry) if entry.0.as_text() == Some(wanted) => match &entry.1 {
                Self::Variant(inside) => Some(&**inside),
                value => Some(value),
            },
            _ => None,
        })
    }

    fn signature(&self) -> String {
        match self {
            Self::Byte(_) => "y".into(),
            Self::Bool(_) => "b".into(),
            Self::Number(_) => "u".into(),
            Self::Other(_) => "t".into(),
            Self::Text(_) => "s".into(),
            Self::Path(_) => "o".into(),
            Self::Signature(_) => "g".into(),
            Self::Array(of, _) => format!("a{of}"),
            Self::Struct(items) => format!("({})", signature(items)),
            Self::Entry(entry) => format!("{{{}{}}}", entry.0.signature(), entry.1.signature()),
            Self::Variant(_) => "v".into(),
        }
    }

    fn write(&self, to: &mut Vec<u8>) {
        match self {
            Self::Byte(byte) => to.push(*byte),
            Self::Bool(on) => number(to, u32::from(*on)),
            Self::Number(value) => number(to, *value),
            Self::Other(value) => {
                pad(to, 8);
                to.extend(value.to_le_bytes());
            }
            Self::Text(text) | Self::Path(text) => {
                number(to, text.len() as u32);
                to.extend(text.as_bytes());
                to.push(0);
            }
            Self::Signature(text) => {
                to.push(text.len() as u8);
                to.extend(text.as_bytes());
                to.push(0);
            }
            Self::Array(of, items) => {
                number(to, 0);
                let length = to.len() - 4;
                pad(to, alignment(of.as_bytes()[0]));
                let start = to.len();
                items.iter().for_each(|item| item.write(to));
                let count = (to.len() - start) as u32;
                to[length..length + 4].copy_from_slice(&count.to_le_bytes());
            }
            Self::Struct(items) => {
                pad(to, 8);
                items.iter().for_each(|item| item.write(to));
            }
            Self::Entry(entry) => {
                pad(to, 8);
                entry.0.write(to);
                entry.1.write(to);
            }
            Self::Variant(value) => {
                Self::Signature(value.signature()).write(to);
                value.write(to);
            }
        }
    }
}

fn signature(values: &[Value]) -> String {
    values.iter().map(Value::signature).collect()
}

fn pad(to: &mut Vec<u8>, side: usize) {
    to.resize(to.len().next_multiple_of(side), 0);
}

fn number(to: &mut Vec<u8>, value: u32) {
    pad(to, 4);
    to.extend(value.to_le_bytes());
}

fn alignment(kind: u8) -> usize {
    match kind {
        b'y' | b'g' | b'v' => 1,
        b'n' | b'q' => 2,
        b'x' | b't' | b'd' | b'(' | b'{' => 8,
        _ => 4,
    }
}

fn broken() -> Error {
    Error::new(ErrorKind::InvalidData, "D-Bus: a message is not readable")
}

/// Reads values from a message. What another program sent is never trusted to be whole.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8]> {
        let end = self.at.checked_add(count).ok_or_else(broken)?;
        let taken = self.bytes.get(self.at..end).ok_or_else(broken)?;
        self.at = end;
        Ok(taken)
    }

    fn align(&mut self, side: usize) -> Result<()> {
        self.take(self.at.next_multiple_of(side) - self.at)
            .map(|_| ())
    }

    fn unsigned(&mut self, size: usize) -> Result<u64> {
        self.align(size)?;
        let bytes = self.take(size)?.iter().rev();
        Ok(bytes.fold(0, |value, byte| value << 8 | u64::from(*byte)))
    }

    fn text(&mut self, length: usize) -> Result<String> {
        let text = std::str::from_utf8(self.take(length)?).map_err(|_| broken())?;
        self.take(1)?;
        Ok(text.to_owned())
    }

    /// The values of a signature.
    fn all(&mut self, mut kinds: &str, depth: usize) -> Result<Vec<Value>> {
        let mut values = Vec::new();
        while !kinds.is_empty() {
            let (kind, rest) = kinds.split_at(one(kinds.as_bytes(), depth)?);
            values.push(self.value(kind, depth)?);
            kinds = rest;
        }
        Ok(values)
    }

    fn value(&mut self, kind: &str, depth: usize) -> Result<Value> {
        let depth = depth.checked_sub(1).ok_or_else(broken)?;
        Ok(match kind.as_bytes()[0] {
            b'y' => Value::Byte(self.take(1)?[0]),
            b'b' => Value::Bool(self.unsigned(4)? != 0),
            b'u' => Value::Number(self.unsigned(4)? as u32),
            b'i' | b'h' => Value::Other(self.unsigned(4)?),
            b'n' | b'q' => Value::Other(self.unsigned(2)?),
            b'x' | b't' | b'd' => Value::Other(self.unsigned(8)?),
            b's' | b'o' => {
                let length = self.unsigned(4)? as usize;
                let text = self.text(length)?;
                match kind {
                    "o" => Value::Path(text),
                    _ => Value::Text(text),
                }
            }
            b'g' => {
                let length = self.take(1)?[0].into();
                Value::Signature(self.text(length)?)
            }
            b'v' => {
                let length = self.take(1)?[0].into();
                let kind = self.text(length)?;
                if kind.is_empty() || one(kind.as_bytes(), depth)? != kind.len() {
                    return Err(broken());
                }
                Value::Variant(Box::new(self.value(&kind, depth)?))
            }
            b'a' => {
                let length = self.unsigned(4)? as usize;
                let of = &kind[1..];
                self.align(alignment(of.as_bytes()[0]))?;
                let end = self.at.checked_add(length).ok_or_else(broken)?;
                let mut items = Vec::new();
                while self.at < end {
                    items.push(self.value(of, depth)?);
                }
                if self.at != end {
                    return Err(broken());
                }
                Value::Array(of.to_owned(), items)
            }
            b'(' => {
                self.align(8)?;
                Value::Struct(self.all(&kind[1..kind.len() - 1], depth)?)
            }
            b'{' => {
                self.align(8)?;
                let pair = self.all(&kind[1..kind.len() - 1], depth)?;
                let [name, value] = <[Value; 2]>::try_from(pair).map_err(|_| broken())?;
                Value::Entry(Box::new((name, value)))
            }
            _ => return Err(broken()),
        })
    }
}

/// How long the first whole kind of a signature is.
fn one(kinds: &[u8], depth: usize) -> Result<usize> {
    let depth = depth.checked_sub(1).ok_or_else(broken)?;
    match kinds.first() {
        Some(b'a') => Ok(1 + one(&kinds[1..], depth)?),
        Some(open @ (b'(' | b'{')) => {
            let close = if *open == b'(' { b')' } else { b'}' };
            let mut at = 1;
            while *kinds.get(at).ok_or_else(broken)? != close {
                at += one(&kinds[at..], depth)?;
            }
            Ok(at + 1)
        }
        Some(kind) if b"ybnqiuxtdsoghv".contains(kind) => Ok(1),
        _ => Err(broken()),
    }
}

/// A message that came in.
struct Message {
    kind: u8,
    path: String,
    interface: String,
    member: String,
    error: String,
    answers: u32,
    body: Vec<Value>,
}

/// A connection to the user's bus.
pub struct Bus {
    stream: UnixStream,
    serial: u32,
    /// The name that the bus gave this connection.
    pub name: String,
    /// Signals that came while an answer was awaited.
    signals: VecDeque<Message>,
}

impl Bus {
    pub fn open() -> Result<Self> {
        let mut stream = UnixStream::connect(address()?)?;
        stream.set_read_timeout(Some(ANSWER))?;
        stream.set_write_timeout(Some(ANSWER))?;
        // The system itself tells the bus who the user is. The number only has to be the same.
        // SAFETY: the call only returns a number.
        let user = unsafe { libc::getuid() }.to_string();
        let user: String = user.bytes().map(|digit| format!("{digit:02x}")).collect();
        stream.write_all(format!("\0AUTH EXTERNAL {user}\r\n").as_bytes())?;
        let mut answer = Vec::new();
        while !answer.ends_with(b"\r\n") && answer.len() < 512 {
            let mut byte = [0];
            stream.read_exact(&mut byte)?;
            answer.push(byte[0]);
        }
        if !answer.starts_with(b"OK ") {
            return Err(Error::other("D-Bus did not accept the connection"));
        }
        stream.write_all(b"BEGIN\r\n")?;
        let mut bus = Self {
            stream,
            serial: 0,
            name: String::new(),
            signals: VecDeque::new(),
        };
        let named = bus.ask_bus("Hello", &[])?;
        bus.name = named
            .first()
            .and_then(Value::as_text)
            .ok_or_else(broken)?
            .to_owned();
        Ok(bus)
    }

    /// Call a method and wait for its answer. `method` is its interface and name.
    pub fn call(
        &mut self,
        service: &str,
        path: &str,
        method: &str,
        body: &[Value],
    ) -> Result<Vec<Value>> {
        let (interface, member) = method.rsplit_once('.').ok_or_else(broken)?;
        self.serial += 1;
        let serial = self.serial;
        let mut content = Vec::new();
        body.iter().for_each(|value| value.write(&mut content));
        // Little-endian, a call, no flags, version 1.
        let mut message = vec![b'l', 1, 0, 1];
        number(&mut message, content.len() as u32);
        number(&mut message, serial);
        let mut fields = vec![
            (1, Value::path(path)),
            (2, Value::text(interface)),
            (3, Value::text(member)),
            (6, Value::text(service)),
        ];
        if !body.is_empty() {
            fields.push((8, Value::Signature(signature(body))));
        }
        let field =
            |(code, value)| Value::Struct(vec![Value::Byte(code), Value::Variant(Box::new(value))]);
        let fields = fields.into_iter().map(field).collect();
        Value::Array("(yv)".into(), fields).write(&mut message);
        pad(&mut message, 8);
        message.extend(content);
        self.stream.write_all(&message)?;
        loop {
            let answer = self.receive()?;
            match answer.kind {
                2 if answer.answers == serial => return Ok(answer.body),
                3 if answer.answers == serial => {
                    let why = answer.body.first().and_then(Value::as_text);
                    let why = why.unwrap_or("no reason given").to_owned();
                    let kind = match answer.error.rsplit('.').next() {
                        Some("ServiceUnknown" | "NameHasNoOwner") => ErrorKind::NotFound,
                        _ => ErrorKind::Other,
                    };
                    return Err(Error::new(kind, why));
                }
                4 => self.signals.push_back(answer),
                _ => {}
            }
        }
    }

    fn ask_bus(&mut self, method: &str, body: &[Value]) -> Result<Vec<Value>> {
        let (service, path) = ("org.freedesktop.DBus", "/org/freedesktop/DBus");
        self.call(service, path, &format!("{service}.{method}"), body)
    }

    /// Have the bus pass on a signal, from this service only. Ask before what causes it.
    pub fn listen(&mut self, service: &str, signal: &str) -> Result<()> {
        let (interface, member) = signal.rsplit_once('.').ok_or_else(broken)?;
        let rule =
            format!("type='signal',sender='{service}',interface='{interface}',member='{member}'");
        self.ask_bus("AddMatch", &[Value::text(rule)]).map(|_| ())
    }

    /// Wait for a signal of an object, for as long as the user takes.
    pub fn signal(&mut self, path: &str, signal: &str) -> Result<Vec<Value>> {
        self.stream.set_read_timeout(None)?;
        let found = loop {
            let message = match self.signals.pop_front() {
                Some(message) => message,
                None => self.receive()?,
            };
            let is = signal.strip_suffix(message.member.as_str());
            if message.kind == 4
                && message.path == path
                && is.and_then(|is| is.strip_suffix('.')) == Some(message.interface.as_str())
            {
                break message.body;
            }
        };
        self.stream.set_read_timeout(Some(ANSWER))?;
        Ok(found)
    }

    fn receive(&mut self) -> Result<Message> {
        let mut bytes = vec![0; 16];
        self.stream.read_exact(&mut bytes)?;
        if bytes[0] != b'l' {
            return Err(broken());
        }
        let kind = bytes[1];
        let long = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        let (body, fields) = (long(4), long(12));
        if body > LARGEST || fields > LARGEST {
            return Err(broken());
        }
        let start = (16 + fields).next_multiple_of(8);
        bytes.resize(start + body, 0);
        self.stream.read_exact(&mut bytes[16..])?;
        let mut header = Reader {
            bytes: &bytes[..start],
            at: 12,
        };
        let fields = header.value("a(yv)", DEEPEST)?;
        let mut message = Message {
            kind,
            path: String::new(),
            interface: String::new(),
            member: String::new(),
            error: String::new(),
            answers: 0,
            body: Vec::new(),
        };
        let mut kinds = String::new();
        for field in fields.items() {
            let [Value::Byte(code), Value::Variant(value)] = field.items() else {
                return Err(broken());
            };
            match (code, &**value) {
                (1, Value::Path(path)) => message.path.clone_from(path),
                (2, Value::Text(text)) => message.interface.clone_from(text),
                (3, Value::Text(text)) => message.member.clone_from(text),
                (4, Value::Text(text)) => message.error.clone_from(text),
                (5, Value::Number(serial)) => message.answers = *serial,
                (8, Value::Signature(text)) => kinds.clone_from(text),
                _ => {}
            }
        }
        // Values are aligned from the start of the body.
        let mut content = Reader {
            bytes: &bytes[start..],
            at: 0,
        };
        message.body = content.all(&kinds, DEEPEST)?;
        Ok(message)
    }
}

/// The socket of the user's bus.
fn address() -> Result<PathBuf> {
    let missing = || Error::new(ErrorKind::NotFound, "This session has no D-Bus");
    if let Ok(addresses) = std::env::var("DBUS_SESSION_BUS_ADDRESS") {
        let path = addresses.split(';').find_map(|address| {
            let parts = address.strip_prefix("unix:")?;
            parts.split(',').find_map(|part| part.strip_prefix("path="))
        });
        return path.map(unescaped).ok_or_else(missing);
    }
    let folder = std::env::var_os("XDG_RUNTIME_DIR").ok_or_else(missing)?;
    Ok(PathBuf::from(folder).join("bus"))
}

/// A path out of an address or a URL, with its percent escapes read.
pub fn unescaped(text: &str) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, after @ ..] = rest {
        let escape = after.get(..2).filter(|_| *first == b'%');
        let escape = escape.and_then(|hex| std::str::from_utf8(hex).ok());
        match escape.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
            Some(byte) => {
                bytes.push(byte);
                rest = &after[2..];
            }
            None => {
                bytes.push(*first);
                rest = after;
            }
        }
    }
    std::ffi::OsString::from_vec(bytes).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_read_back_as_they_were_written() {
        let values = [
            Value::Byte(7),
            Value::options([
                ("several", Value::Bool(true)),
                (
                    "kinds",
                    Value::Array(
                        "(sa(us))".into(),
                        vec![Value::Struct(vec![
                            Value::text("Kuvat ä"),
                            Value::Array(
                                "(us)".into(),
                                vec![Value::Struct(vec![Value::Number(0), Value::text("*.png")])],
                            ),
                        ])],
                    ),
                ),
            ]),
            Value::Other(1 << 40),
            Value::paths(Vec::new()),
            Value::texts([("a", "b"), ("server", "http://x")]),
            Value::Struct(vec![
                Value::path("/a"),
                Value::bytes(b"key"),
                Value::text(""),
            ]),
        ];
        let mut bytes = Vec::new();
        values.iter().for_each(|value| value.write(&mut bytes));
        let kinds = signature(&values);
        assert_eq!(kinds, "ya{sv}taoa{ss}(oays)");
        let read = |bytes: &[u8]| Reader { bytes, at: 0 }.all(&kinds, DEEPEST);
        assert_eq!(read(&bytes).unwrap(), values);
        assert_eq!(values[1].named("several"), Some(&Value::Bool(true)));
        // One that was cut short is an error at every length, and so is one with other bytes.
        for length in 0..bytes.len() {
            assert!(read(&bytes[..length]).is_err(), "{length}");
        }
        for place in 0..bytes.len() {
            let mut bytes = bytes.clone();
            bytes[place] = 0xFF;
            let _ = read(&bytes);
        }
        let deep = "a".repeat(200) + "y";
        for kinds in ["a", "(", "(s", "{s", "z", ")", &deep] {
            assert!(
                Reader {
                    bytes: &[0; 64],
                    at: 0
                }
                .all(kinds, DEEPEST)
                .is_err(),
                "{kinds}"
            );
        }
    }

    #[test]
    fn escapes_in_an_address_are_read() {
        assert_eq!(unescaped("/a%20b/%C3%A4%2"), PathBuf::from("/a b/ä%2"));
    }
}
