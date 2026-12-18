pub mod dupes;
pub mod garbage;
pub mod links;
pub mod project;
pub mod search;
pub mod style;

use serde::Serialize;
use serde::ser::Error as _;
use serde_json::value::RawValue;

pub fn wire_distance(d: f32) -> f64 {
    ((d as f64) * 10_000.0).round() / 10_000.0
}

/// Serialize a wire envelope through serde, keeping the error instead of degrading to a stub.
pub fn to_json<T: Serialize>(value: &T) -> crate::error::Result<String> {
    Ok(serde_json::to_string(value)?)
}

/// A positional table's rows: one compact JSON array per line inside `[\n…\n]`.
///
/// The row *values* are serialized structurally by serde (never interpolated as strings);
/// only this outer line layout is assembled here so the wire stays scannable and
/// byte-compatible with the old `rows_array`.
pub struct Rows<T>(Vec<T>);

impl<T> Rows<T> {
    pub fn new(rows: Vec<T>) -> Self {
        Self(rows)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl<T: Serialize> Serialize for Rows<T> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut out = String::new();
        if self.0.is_empty() {
            out.push_str("[]");
        } else {
            out.push_str("[\n");
            for (i, row) in self.0.iter().enumerate() {
                if i > 0 {
                    out.push_str(",\n");
                }
                let row = serde_json::to_string(row).map_err(S::Error::custom)?;
                out.push_str(&row);
            }
            out.push_str("\n]");
        }
        let raw = RawValue::from_string(out).map_err(S::Error::custom)?;
        raw.serialize(serializer)
    }
}

/// A named positional table nested in an envelope: `{"cols":[…],"rows":[…]}`.
#[derive(Serialize)]
pub struct Table<T> {
    pub cols: &'static [&'static str],
    pub rows: Rows<T>,
}

impl<T> Table<T> {
    pub fn new(cols: &'static [&'static str], rows: Rows<T>) -> Self {
        Self { cols, rows }
    }
}

/// A bare sequence helper for tests and callers that only need the rows array.
pub fn rows_array<T: Serialize>(rows: Vec<T>) -> crate::error::Result<String> {
    to_json(&Rows::new(rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_is_a_compact_pair() {
        assert_eq!(rows_array(Vec::<serde_json::Value>::new()).unwrap(), "[]");
    }

    #[test]
    fn one_row_per_line_no_indent_and_still_valid_json() {
        let rows = vec![
            serde_json::json!(["a", "A", ["t1"]]),
            serde_json::json!(["b", "B", []]),
        ];
        let out = rows_array(rows.clone()).unwrap();
        assert_eq!(out, "[\n[\"a\",\"A\",[\"t1\"]],\n[\"b\",\"B\",[]]\n]");
        assert_eq!(out.lines().count(), 4, "open, two rows, close: {out}");
        let back: Vec<serde_json::Value> = serde_json::from_str(&out).expect("valid json");
        assert_eq!(back, rows);
    }

    #[test]
    fn an_embedded_newline_is_escaped_not_a_break() {
        let rows = vec![serde_json::json!(["k", "line1\nline2"])];
        let out = rows_array(rows).unwrap();
        assert_eq!(out.lines().count(), 3, "row must stay on one line: {out}");
        let back: Vec<serde_json::Value> = serde_json::from_str(&out).unwrap();
        assert_eq!(back[0][1], serde_json::json!("line1\nline2"));
    }

    #[test]
    fn a_serialize_error_propagates_as_an_error() {
        struct Fails;
        impl Serialize for Fails {
            fn serialize<S: serde::Serializer>(&self, _serializer: S) -> Result<S::Ok, S::Error> {
                Err(S::Error::custom("boom"))
            }
        }
        let err = rows_array(vec![Fails]).unwrap_err().to_string();
        assert!(err.contains("boom"), "{err}");
    }
}
