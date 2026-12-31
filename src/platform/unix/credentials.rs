// Copyright (C) 2026 Pursi Media Oy
// SPDX-License-Identifier: AGPL-3.0-only

//! The API keys of model servers, in the desktop's keyring: the Secret Service, which GNOME
//! Keyring, KWallet and KeePassXC offer. A key is saved for one server address, so changing the
//! address never sends it to another server. It is never written to a file instead.
use super::dbus::{Bus, Value};
use std::collections::HashMap;
use std::io::{Error, ErrorKind, Result as Answer};
use std::sync::Mutex;

const SERVICE: &str = "org.freedesktop.secrets";
const ROOT: &str = "/org/freedesktop/secrets";
const COMPLETED: &str = "org.freedesktop.Secret.Prompt.Completed";

/// What was read or saved, by the server. A server is asked again and again whether it is there,
/// and a locked keyring would ask for its password each time.
static KNOWN: Mutex<Option<HashMap<String, Found>>> = Mutex::new(None);

type Found = Result<Option<String>, String>;

/// The key saved for the server, if there is one.
pub fn read(server: &str) -> Found {
    let mut known = KNOWN.lock().expect("key lock");
    let known = known.get_or_insert_default();
    if let Some(found) = known.get(server) {
        return found.clone();
    }
    let found = match Keyring::open().and_then(|mut keyring| keyring.read(server)) {
        // Without a keyring no key can have been saved, and many servers want none.
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        found => found.map_err(|error| failed("read", &error)),
    };
    known.insert(server.to_owned(), found.clone());
    found
}

pub fn write(server: &str, key: &str) -> Result<(), String> {
    let mut known = KNOWN.lock().expect("key lock");
    Keyring::open()
        .and_then(|mut keyring| keyring.write(server, key))
        .map_err(|error| failed("save", &error))?;
    let known = known.get_or_insert_default();
    known.insert(server.to_owned(), Ok(Some(key.to_owned())));
    Ok(())
}

/// Remove the server's key. One that was never saved is no error.
pub fn delete(server: &str) -> Result<(), String> {
    let mut known = KNOWN.lock().expect("key lock");
    match Keyring::open().and_then(|mut keyring| keyring.delete(server)) {
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(failed("remove", &error)),
        _ => {}
    }
    known
        .get_or_insert_default()
        .insert(server.to_owned(), Ok(None));
    Ok(())
}

fn failed(what: &str, error: &Error) -> String {
    if error.kind() == ErrorKind::NotFound {
        return "This desktop has no keyring to keep the API key in. Start one, such as GNOME Keyring, KWallet or KeePassXC, or set SIECODE_LLAMA_API_KEY.".into();
    }
    format!("Could not {what} the API key in the keyring: {error}")
}

/// A connection to the keyring.
struct Keyring {
    bus: Bus,
    session: Value,
}

impl Keyring {
    fn open() -> Answer<Self> {
        let mut bus = Bus::open()?;
        // Only this user's programs can reach the bus, so the key needs no cover on its way.
        let plain = [
            Value::text("plain"),
            Value::Variant(Box::new(Value::text(""))),
        ];
        let method = "org.freedesktop.Secret.Service.OpenSession";
        let opened = bus.call(SERVICE, ROOT, method, &plain)?;
        let session = opened.into_iter().nth(1).ok_or_else(unclear)?;
        bus.listen(SERVICE, COMPLETED)?;
        Ok(Self { bus, session })
    }

    fn ask(&mut self, method: &str, body: &[Value]) -> Answer<Vec<Value>> {
        let method = format!("org.freedesktop.Secret.Service.{method}");
        self.bus.call(SERVICE, ROOT, &method, body)
    }

    /// Have the user answer the keyring's own question, if it has one.
    fn confirm(&mut self, prompt: Option<&Value>) -> Answer<Value> {
        let prompt = prompt.and_then(Value::as_text).ok_or_else(unclear)?;
        if prompt == "/" {
            return Ok(Value::text(""));
        }
        let window = super::window::shown().map_or_else(String::new, |window| window.to_string());
        let method = "org.freedesktop.Secret.Prompt.Prompt";
        self.bus
            .call(SERVICE, prompt, method, &[Value::text(window)])?;
        match <[Value; 2]>::try_from(self.bus.signal(prompt, COMPLETED)?) {
            Ok([Value::Bool(false), Value::Variant(result)]) => Ok(*result),
            Ok([Value::Bool(true), _]) => Err(Error::other("it stayed locked")),
            _ => Err(unclear()),
        }
    }

    fn unlock(&mut self, what: Vec<Value>) -> Answer<()> {
        let answer = self.ask("Unlock", &[Value::paths(what)])?;
        self.confirm(answer.get(1)).map(|_| ())
    }

    /// The server's keys: one, unless another program made more.
    fn find(&mut self, server: &str) -> Answer<Vec<Value>> {
        let found = self.ask("SearchItems", &[attributes(server)])?;
        let [open, locked] = found.as_slice() else {
            return Err(unclear());
        };
        let mut items = open.items().to_vec();
        if items.is_empty() && !locked.items().is_empty() {
            self.unlock(locked.items().to_vec())?;
            items.extend_from_slice(locked.items());
        }
        Ok(items)
    }

    fn read(&mut self, server: &str) -> Answer<Option<String>> {
        let Some(item) = self.find(server)?.into_iter().next() else {
            return Ok(None);
        };
        let secrets = [Value::paths(vec![item]), self.session.clone()];
        let secrets = self.ask("GetSecrets", &secrets)?;
        let secret = secrets.first().and_then(|secrets| match secrets.items() {
            [Value::Entry(entry), ..] => entry.1.items().get(2),
            _ => None,
        });
        let bytes = secret.ok_or_else(unclear)?.items().iter();
        let bytes = bytes.filter_map(|value| match value {
            Value::Byte(byte) => Some(*byte),
            _ => None,
        });
        String::from_utf8(bytes.collect())
            .map(Some)
            .map_err(|_| Error::other("it is not readable. Enter it again in Settings"))
    }

    fn write(&mut self, server: &str, key: &str) -> Answer<()> {
        let default = self.ask("ReadAlias", &[Value::text("default")])?;
        let mut collection = default.into_iter().next().ok_or_else(unclear)?;
        if collection.as_text() == Some("/") {
            // A keyring that was never used.
            let label = [(
                "org.freedesktop.Secret.Collection.Label",
                Value::text("Default"),
            )];
            let body = [Value::options(label), Value::text("default")];
            let made = self.ask("CreateCollection", &body)?;
            let confirmed = self.confirm(made.get(1))?;
            collection = match made.into_iter().next() {
                Some(made) if made.as_text() != Some("/") => made,
                _ => confirmed,
            };
        }
        self.unlock(vec![collection.clone()])?;
        let label = format!("SIECode model server {server}");
        let about = Value::options([
            ("org.freedesktop.Secret.Item.Label", Value::text(label)),
            ("org.freedesktop.Secret.Item.Attributes", attributes(server)),
        ]);
        let secret = Value::Struct(vec![
            self.session.clone(),
            Value::bytes(b""),
            Value::bytes(key.as_bytes()),
            Value::text("text/plain; charset=utf8"),
        ]);
        let path = collection.as_text().ok_or_else(unclear)?;
        let method = "org.freedesktop.Secret.Collection.CreateItem";
        // The last one replaces an earlier key of the same server.
        let body = [about, secret, Value::Bool(true)];
        let made = self.bus.call(SERVICE, path, method, &body)?;
        self.confirm(made.get(1)).map(|_| ())
    }

    fn delete(&mut self, server: &str) -> Answer<()> {
        for item in self.find(server)? {
            let path = item.as_text().ok_or_else(unclear)?;
            let method = "org.freedesktop.Secret.Item.Delete";
            let gone = self.bus.call(SERVICE, path, method, &[])?;
            self.confirm(gone.first())?;
        }
        Ok(())
    }
}

/// By what a key is found again.
fn attributes(server: &str) -> Value {
    Value::texts([("application", "siecode"), ("server", server)])
}

fn unclear() -> Error {
    Error::other("it gave an answer that SIECode does not know")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With the keyring that `tests/keyring_smoke.py` plays, which starts locked and unused.
    #[test]
    #[ignore = "run by tests/keyring_smoke.py"]
    fn a_key_belongs_to_one_server_until_it_is_removed() {
        // Each time as if SIECode had just started.
        let fresh = |server| {
            *KNOWN.lock().unwrap() = None;
            read(server)
        };
        let (server, other) = ("http://test.invalid/v1", "http://test.invalid/v1/other");
        assert_eq!(fresh(server), Ok(None));
        // The user closes the first question of the keyring.
        let refused = write(server, "never").unwrap_err();
        assert!(refused.contains("stayed locked"), "{refused}");
        assert_eq!(fresh(server), Ok(None));
        write(server, "first").unwrap();
        write(server, "sécond").unwrap();
        assert_eq!(read(server), Ok(Some("sécond".into())));
        // The keyring was locked meanwhile.
        let locked = std::env::var("SIECODE_TEST_LOCK").unwrap();
        std::fs::write(&locked, "").unwrap();
        assert_eq!(fresh(server), Ok(Some("sécond".into())));
        assert_eq!(fresh(other), Ok(None));
        delete(server).unwrap();
        delete(server).unwrap();
        assert_eq!(fresh(server), Ok(None));
    }
}
