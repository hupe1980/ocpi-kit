//! From a JSON body to an object, or to the place in it that did not fit.
//!
//! Every body the client, the server and the version bridge read goes through here, so a refusal
//! names the value the same way wherever it was refused: by its RFC 6901 JSON Pointer.

use serde::de::DeserializeOwned;
use serde_json::Value;
use serde_path_to_error::{Path, Segment};

/// The most characters of a peer's text one part of a refusal repeats.
const SHOWN: usize = 200;

/// A document that is not the object it was read as.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Undecodable {
    /// RFC 6901 pointer to the value that did not fit; empty for the whole document.
    pub(crate) pointer: String,
    /// What `serde` said about it.
    pub(crate) message: String,
    /// Whether the text was not JSON at all.
    pub(crate) malformed: bool,
}

/// Reads the bytes of a body.
#[cfg(any(feature = "client", feature = "server"))]
pub(crate) fn from_slice<T: DeserializeOwned>(body: &[u8]) -> Result<T, Undecodable> {
    let error = match serde_json::from_slice(body) {
        Ok(object) => return Ok(object),
        Err(error) => error,
    };
    if error.classify() != serde_json::error::Category::Data {
        return Err(Undecodable {
            pointer: String::new(),
            message: shown(&error.to_string()),
            malformed: true,
        });
    }
    // Only a document that failed is read again to find where: tracking the path costs every
    // member of every document, and nearly all of them decode.
    Err(locate::<T, _>(&mut serde_json::Deserializer::from_slice(body), &error))
}

/// Reads a document that is already parsed.
pub(crate) fn from_value<T: DeserializeOwned>(document: &Value) -> Result<T, Undecodable> {
    T::deserialize(document).map_err(|error| locate::<T, _>(document, &error))
}

fn locate<'de, T, D>(document: D, error: &serde_json::Error) -> Undecodable
where
    T: DeserializeOwned,
    D: serde::Deserializer<'de>,
{
    let pointer = serde_path_to_error::deserialize::<D, T>(document)
        .err()
        .map_or_else(String::new, |located| pointer(located.path()));
    Undecodable { pointer, message: shown(&error.to_string()), malformed: false }
}

/// The RFC 6901 form of a path: `/evses/0/uid`.
fn pointer(path: &Path) -> String {
    let mut out = String::new();
    for segment in path {
        let key = match segment {
            Segment::Seq { index } => index.to_string(),
            Segment::Map { key } => key.replace('~', "~0").replace('/', "~1"),
            Segment::Enum { variant } => variant.clone(),
            // Below here the decoder did not say; the closest value it named is the answer.
            Segment::Unknown => break,
        };
        out.push('/');
        out.push_str(&shown(&key));
    }
    out
}

/// A peer's text as it may appear in a log line and an answer: bounded, control characters escaped.
fn shown(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(SHOWN));
    for (count, c) in text.chars().enumerate() {
        if count == SHOWN {
            out.push('…');
            break;
        }
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(all(test, any(feature = "client", feature = "server")))]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::*;
    use crate::v2_3_0::locations::Location;

    fn location(uid: Value) -> Value {
        let text = include_str!("../fixtures/2.3.0/location_example.json");
        let mut location: Value = serde_json::from_str(text).unwrap();
        location["evses"][0]["uid"] = uid;
        location
    }

    #[test]
    fn text_and_value_name_the_same_place() {
        let broken = location(json!(7));
        let from_text = from_slice::<Location>(broken.to_string().as_bytes()).unwrap_err();
        let from_value = from_value::<Location>(&broken).unwrap_err();
        assert_eq!(from_text.pointer, "/evses/0/uid");
        assert_eq!(from_value.pointer, "/evses/0/uid");
        assert!(from_value.message.contains("invalid type"), "{}", from_value.message);
        assert!(!from_text.malformed);
    }

    #[test]
    fn the_whole_document_is_the_empty_pointer() {
        let error = from_value::<Location>(&json!([])).unwrap_err();
        assert_eq!(error.pointer, "");
        let error = from_slice::<Location>(b"{\"id\": ").unwrap_err();
        assert!(error.malformed && error.pointer.is_empty(), "{error:?}");
        assert!(from_slice::<Value>(b"{} garbage").unwrap_err().malformed);
    }

    #[test]
    fn a_member_name_is_escaped_and_bounded() {
        let long = "k".repeat(10_000);
        let name = format!("a/b~c\n\u{1b}[31m{long}");
        let error = from_value::<BTreeMap<String, u8>>(&json!({ name: "x" })).unwrap_err();
        assert!(error.pointer.starts_with("/a~1b~0c\\n\\u{1b}[31mkkk"), "{}", error.pointer);
        assert!(error.pointer.chars().count() < 250 && !error.pointer.contains(char::is_control));
        let error = from_value::<BTreeMap<String, u8>>(&json!({ "a": long })).unwrap_err();
        assert!(error.message.chars().count() <= SHOWN + 1, "{}", error.message);
    }
}
