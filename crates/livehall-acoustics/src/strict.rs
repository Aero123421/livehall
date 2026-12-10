//! Checking hand-written files against what was understood.
//!
//! Serde ignores keys it does not know, and a misspelt key of an optional
//! setting then silently keeps its default: a venue without its stands or a
//! rig without its front fills still "works". For the files people write by
//! hand (venue packs and rig packs) every key of the file is therefore
//! compared with what the parsed value writes back ([`unknown_keys`]).
//!
//! Fields at their default are normally left out when writing. For the
//! comparison the value is written *in full*: the `skip_serializing_if`
//! predicates of this crate are the functions below, and they answer "no"
//! while [`full_value`] runs. Every key a type knows then appears in the
//! written value, at the place where it belongs, and no key has to be
//! excused by its name or because its value is empty.

use serde::Serialize;
use std::cell::Cell;
use std::collections::BTreeMap;

thread_local! {
    static FULL: Cell<bool> = const { Cell::new(false) };
}

/// `value` as JSON with every field, also those normally left out.
pub(crate) fn full_value<T: Serialize>(value: &T) -> Result<serde_json::Value, serde_json::Error> {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            FULL.with(|f| f.set(self.0));
        }
    }
    let _reset = Reset(FULL.with(|f| f.replace(true)));
    serde_json::to_value(value)
}

fn full() -> bool {
    FULL.with(|f| f.get())
}

pub(crate) fn none<T>(v: &Option<T>) -> bool {
    v.is_none() && !full()
}

#[allow(clippy::ptr_arg)]
pub(crate) fn empty_vec<T>(v: &Vec<T>) -> bool {
    v.is_empty() && !full()
}

#[allow(clippy::ptr_arg)]
pub(crate) fn empty_str(v: &String) -> bool {
    v.is_empty() && !full()
}

pub(crate) fn empty_map<K, V>(v: &BTreeMap<K, V>) -> bool {
    v.is_empty() && !full()
}

pub(crate) fn is_false(v: &bool) -> bool {
    !*v && !full()
}

pub(crate) fn zero(v: &f64) -> bool {
    *v == 0.0 && !full()
}

pub(crate) fn zero_count(v: &usize) -> bool {
    *v == 0 && !full()
}

pub(crate) fn one(v: &f64) -> bool {
    *v == 1.0 && !full()
}

pub(crate) fn two(v: &usize) -> bool {
    *v == 2 && !full()
}

/// Keys of `input` that the parsed value does not have at the same place
/// (`written` is its [`full_value`]): misspelt, misplaced or unknown ones.
///
/// Where the file gives an object and the value writes something else (a
/// cabinet given with overrides that is written as its catalogue name, a
/// material given by name) there is nothing to compare; those objects are
/// checked where they are read.
pub(crate) fn unknown_keys(
    input: &serde_json::Value,
    written: &serde_json::Value,
    path: &str,
    out: &mut Vec<String>,
) {
    use serde_json::Value;
    match (input, written) {
        (Value::Object(a), Value::Object(b)) => {
            for (key, v) in a {
                let here = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                match b.get(key) {
                    Some(w) => unknown_keys(v, w, &here, out),
                    None => out.push(here),
                }
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            for (i, (v, w)) in a.iter().zip(b).enumerate() {
                unknown_keys(v, w, &format!("{path}[{i}]"), out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Serialize)]
    struct Sample {
        #[serde(skip_serializing_if = "crate::strict::none")]
        a: Option<u8>,
        #[serde(skip_serializing_if = "crate::strict::is_false")]
        b: bool,
        #[serde(skip_serializing_if = "crate::strict::empty_vec")]
        c: Vec<u8>,
    }

    #[test]
    fn full_value_writes_what_is_normally_left_out() {
        let s = Sample {
            a: None,
            b: false,
            c: Vec::new(),
        };
        assert_eq!(serde_json::to_string(&s).unwrap(), "{}");
        let full = full_value(&s).unwrap();
        assert_eq!(full, serde_json::json!({"a": null, "b": false, "c": []}));
        // … and only while it runs.
        assert_eq!(serde_json::to_string(&s).unwrap(), "{}");
    }

    #[test]
    fn a_key_is_unknown_unless_the_value_has_it_at_that_place() {
        let written = serde_json::json!({"a": {"x": 1, "list": [{"k": 0}]}, "b": null});
        let input = serde_json::json!({
            "a": {"x": 2, "y": {}, "list": [{"k": 1, "q": ""}]},
            "b": {"anything": 1},
            "x": 1,
            "c": []
        });
        let mut out = Vec::new();
        unknown_keys(&input, &written, "", &mut out);
        out.sort();
        assert_eq!(out, ["a.list[0].q", "a.y", "c", "x"]);
    }

    /// Every field this crate leaves out when writing must use one of the
    /// predicates above; with any other, the field's key would be reported
    /// as unknown when a file gives it its default value.
    #[test]
    fn every_skipped_field_is_written_in_full() {
        let sources = [
            ("cabinet.rs", include_str!("cabinet.rs")),
            ("geometry.rs", include_str!("geometry.rs")),
            ("library.rs", include_str!("library.rs")),
            ("material.rs", include_str!("material.rs")),
            ("processing.rs", include_str!("processing.rs")),
            ("receiver.rs", include_str!("receiver.rs")),
            ("rig.rs", include_str!("rig.rs")),
            ("rigs.rs", include_str!("rigs.rs")),
            ("scene.rs", include_str!("scene.rs")),
            ("air.rs", include_str!("air.rs")),
        ];
        for (file, text) in sources {
            for (n, line) in text.lines().enumerate() {
                if let Some(at) = line.find("skip_serializing_if") {
                    assert!(
                        line[at..].contains("\"crate::strict::"),
                        "{file}:{}: {}",
                        n + 1,
                        line.trim()
                    );
                }
            }
        }
    }
}
