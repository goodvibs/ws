//! Direct `serde` → Nushell `Value` serializer: struct fields visit
//! in declaration order, so records render in source order (a
//! `serde_json` round-trip would alphabetize keys via its BTreeMap).
//!
//! `skip_serializing_if`, `rename_all`, and `flatten` are honored by
//! serde's derive before values reach this serializer.

use nu_protocol::{Record, Span, Value};
use serde::ser::{
    Serialize, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple,
    SerializeTupleStruct, SerializeTupleVariant, Serializer,
};

#[derive(Debug)]
pub struct SerError(String);

impl std::fmt::Display for SerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SerError {}

impl serde::ser::Error for SerError {
    fn custom<T: std::fmt::Display>(msg: T) -> Self {
        SerError(msg.to_string())
    }
}

pub fn to_value<T: Serialize>(v: &T, span: Span) -> Result<Value, SerError> {
    v.serialize(ValueSerializer { span })
}

#[derive(Clone, Copy)]
struct ValueSerializer {
    span: Span,
}

impl Serializer for ValueSerializer {
    type Ok = Value;
    type Error = SerError;
    type SerializeSeq = SeqCollector;
    type SerializeTuple = SeqCollector;
    type SerializeTupleStruct = SeqCollector;
    type SerializeTupleVariant = TupleVariantCollector;
    type SerializeMap = MapCollector;
    type SerializeStruct = MapCollector;
    type SerializeStructVariant = StructVariantCollector;

    fn serialize_bool(self, v: bool) -> Result<Value, SerError> {
        Ok(Value::bool(v, self.span))
    }
    fn serialize_i8(self, v: i8) -> Result<Value, SerError> {
        Ok(Value::int(i64::from(v), self.span))
    }
    fn serialize_i16(self, v: i16) -> Result<Value, SerError> {
        Ok(Value::int(i64::from(v), self.span))
    }
    fn serialize_i32(self, v: i32) -> Result<Value, SerError> {
        Ok(Value::int(i64::from(v), self.span))
    }
    fn serialize_i64(self, v: i64) -> Result<Value, SerError> {
        Ok(Value::int(v, self.span))
    }
    fn serialize_u8(self, v: u8) -> Result<Value, SerError> {
        Ok(Value::int(i64::from(v), self.span))
    }
    fn serialize_u16(self, v: u16) -> Result<Value, SerError> {
        Ok(Value::int(i64::from(v), self.span))
    }
    fn serialize_u32(self, v: u32) -> Result<Value, SerError> {
        Ok(Value::int(i64::from(v), self.span))
    }
    fn serialize_u64(self, v: u64) -> Result<Value, SerError> {
        Ok(Value::int(i64::try_from(v).unwrap_or(i64::MAX), self.span))
    }
    fn serialize_f32(self, v: f32) -> Result<Value, SerError> {
        Ok(Value::float(f64::from(v), self.span))
    }
    fn serialize_f64(self, v: f64) -> Result<Value, SerError> {
        Ok(Value::float(v, self.span))
    }
    fn serialize_char(self, v: char) -> Result<Value, SerError> {
        Ok(Value::string(v.to_string(), self.span))
    }
    fn serialize_str(self, v: &str) -> Result<Value, SerError> {
        Ok(Value::string(v.to_string(), self.span))
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<Value, SerError> {
        Ok(Value::list(
            v.iter()
                .map(|b| Value::int(i64::from(*b), self.span))
                .collect(),
            self.span,
        ))
    }
    fn serialize_none(self) -> Result<Value, SerError> {
        Ok(Value::nothing(self.span))
    }
    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<Value, SerError> {
        value.serialize(self)
    }
    fn serialize_unit(self) -> Result<Value, SerError> {
        Ok(Value::nothing(self.span))
    }
    fn serialize_unit_struct(self, name: &'static str) -> Result<Value, SerError> {
        Ok(Value::string(name.to_string(), self.span))
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
    ) -> Result<Value, SerError> {
        Ok(Value::string(variant.to_string(), self.span))
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        name: &'static str,
        value: &T,
    ) -> Result<Value, SerError> {
        // Timestamp marker: the inner value is the RFC3339 string;
        // emit a native Nu date instead of a string. (JSON
        // serializers see through the newtype to the same string.)
        if name == ws_core::types::TIMESTAMP_SER_NAME {
            let text = value.serialize(KeySerializer)?;
            return Ok(match chrono::DateTime::parse_from_rfc3339(&text) {
                Ok(dt) => Value::date(dt.fixed_offset(), self.span),
                Err(_) => Value::string(text, self.span),
            });
        }
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _variant_index: u32,
        _variant: &'static str,
        value: &T,
    ) -> Result<Value, SerError> {
        value.serialize(self)
    }
    fn serialize_seq(self, _len: Option<usize>) -> Result<SeqCollector, SerError> {
        Ok(SeqCollector {
            span: self.span,
            items: Vec::new(),
        })
    }
    fn serialize_tuple(self, _len: usize) -> Result<SeqCollector, SerError> {
        self.serialize_seq(None)
    }
    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<SeqCollector, SerError> {
        self.serialize_seq(None)
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<TupleVariantCollector, SerError> {
        Ok(TupleVariantCollector {
            span: self.span,
            variant: variant.to_string(),
            items: Vec::new(),
        })
    }
    fn serialize_map(self, _len: Option<usize>) -> Result<MapCollector, SerError> {
        Ok(MapCollector {
            span: self.span,
            rec: Record::new(),
            pending_key: None,
        })
    }
    fn serialize_struct(self, _name: &'static str, _len: usize) -> Result<MapCollector, SerError> {
        self.serialize_map(None)
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<StructVariantCollector, SerError> {
        Ok(StructVariantCollector {
            span: self.span,
            variant: variant.to_string(),
            rec: Record::new(),
        })
    }
    fn collect_str<T: ?Sized + std::fmt::Display>(self, value: &T) -> Result<Value, SerError> {
        Ok(Value::string(value.to_string(), self.span))
    }
    fn is_human_readable(&self) -> bool {
        true
    }
}

struct SeqCollector {
    span: Span,
    items: Vec<Value>,
}

impl SerializeSeq for SeqCollector {
    type Ok = Value;
    type Error = SerError;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), SerError> {
        self.items
            .push(value.serialize(ValueSerializer { span: self.span })?);
        Ok(())
    }
    fn end(self) -> Result<Value, SerError> {
        Ok(Value::list(self.items, self.span))
    }
}

impl SerializeTuple for SeqCollector {
    type Ok = Value;
    type Error = SerError;
    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), SerError> {
        SerializeSeq::serialize_element(self, value)
    }
    fn end(self) -> Result<Value, SerError> {
        SerializeSeq::end(self)
    }
}

impl SerializeTupleStruct for SeqCollector {
    type Ok = Value;
    type Error = SerError;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), SerError> {
        SerializeSeq::serialize_element(self, value)
    }
    fn end(self) -> Result<Value, SerError> {
        SerializeSeq::end(self)
    }
}

struct TupleVariantCollector {
    span: Span,
    variant: String,
    items: Vec<Value>,
}

impl SerializeTupleVariant for TupleVariantCollector {
    type Ok = Value;
    type Error = SerError;
    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), SerError> {
        self.items
            .push(value.serialize(ValueSerializer { span: self.span })?);
        Ok(())
    }
    fn end(self) -> Result<Value, SerError> {
        let mut rec = Record::new();
        rec.push(self.variant, Value::list(self.items, self.span));
        Ok(Value::record(rec, self.span))
    }
}

struct MapCollector {
    span: Span,
    rec: Record,
    pending_key: Option<String>,
}

impl SerializeMap for MapCollector {
    type Ok = Value;
    type Error = SerError;
    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<(), SerError> {
        self.pending_key = Some(key.serialize(KeySerializer)?);
        Ok(())
    }
    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<(), SerError> {
        let key = self.pending_key.take().expect("serialize_key called first");
        let value = value.serialize(ValueSerializer { span: self.span })?;
        self.rec.push(key, value);
        Ok(())
    }
    fn end(self) -> Result<Value, SerError> {
        Ok(Value::record(self.rec, self.span))
    }
}

impl SerializeStruct for MapCollector {
    type Ok = Value;
    type Error = SerError;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), SerError> {
        let value = value.serialize(ValueSerializer { span: self.span })?;
        self.rec.push(key.to_string(), value);
        Ok(())
    }
    fn end(self) -> Result<Value, SerError> {
        Ok(Value::record(self.rec, self.span))
    }
}

struct StructVariantCollector {
    span: Span,
    variant: String,
    rec: Record,
}

impl SerializeStructVariant for StructVariantCollector {
    type Ok = Value;
    type Error = SerError;
    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), SerError> {
        let value = value.serialize(ValueSerializer { span: self.span })?;
        self.rec.push(key.to_string(), value);
        Ok(())
    }
    fn end(self) -> Result<Value, SerError> {
        let mut rec = Record::new();
        rec.push(self.variant, Value::record(self.rec, self.span));
        Ok(Value::record(rec, self.span))
    }
}

/// Map keys are strings; numbers/bools render via `Display`.
struct KeySerializer;

macro_rules! key_forward {
    ($name:ident, $ty:ty) => {
        fn $name(self, v: $ty) -> Result<String, SerError> {
            Ok(v.to_string())
        }
    };
}

impl Serializer for KeySerializer {
    type Ok = String;
    type Error = SerError;
    type SerializeSeq = serde::ser::Impossible<String, SerError>;
    type SerializeTuple = serde::ser::Impossible<String, SerError>;
    type SerializeTupleStruct = serde::ser::Impossible<String, SerError>;
    type SerializeTupleVariant = serde::ser::Impossible<String, SerError>;
    type SerializeMap = serde::ser::Impossible<String, SerError>;
    type SerializeStruct = serde::ser::Impossible<String, SerError>;
    type SerializeStructVariant = serde::ser::Impossible<String, SerError>;

    key_forward!(serialize_bool, bool);
    key_forward!(serialize_i8, i8);
    key_forward!(serialize_i16, i16);
    key_forward!(serialize_i32, i32);
    key_forward!(serialize_i64, i64);
    key_forward!(serialize_u8, u8);
    key_forward!(serialize_u16, u16);
    key_forward!(serialize_u32, u32);
    key_forward!(serialize_u64, u64);
    key_forward!(serialize_f32, f32);
    key_forward!(serialize_f64, f64);
    key_forward!(serialize_char, char);

    fn serialize_str(self, v: &str) -> Result<String, SerError> {
        Ok(v.to_string())
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
    ) -> Result<String, SerError> {
        Ok(variant.to_string())
    }
    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<String, SerError> {
        value.serialize(self)
    }
    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<String, SerError> {
        value.serialize(self)
    }
    fn collect_str<T: ?Sized + std::fmt::Display>(self, value: &T) -> Result<String, SerError> {
        Ok(value.to_string())
    }
    fn serialize_none(self) -> Result<String, SerError> {
        Err(SerError("record key must be a string".to_string()))
    }
    fn serialize_unit(self) -> Result<String, SerError> {
        Err(SerError("record key must be a string".to_string()))
    }
    fn serialize_bytes(self, _v: &[u8]) -> Result<String, SerError> {
        Err(SerError("record key must be a string".to_string()))
    }
    fn serialize_unit_struct(self, _name: &'static str) -> Result<String, SerError> {
        Err(SerError("record key must be a string".to_string()))
    }
    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _variant_index: u32,
        _variant: &'static str,
        _value: &T,
    ) -> Result<String, SerError> {
        Err(SerError("record key must be a string".to_string()))
    }
    fn serialize_seq(self, _len: Option<usize>) -> Result<Self::SerializeSeq, SerError> {
        Err(SerError("record key must be a string".to_string()))
    }
    fn serialize_tuple(self, _len: usize) -> Result<Self::SerializeTuple, SerError> {
        Err(SerError("record key must be a string".to_string()))
    }
    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleStruct, SerError> {
        Err(SerError("record key must be a string".to_string()))
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleVariant, SerError> {
        Err(SerError("record key must be a string".to_string()))
    }
    fn serialize_map(self, _len: Option<usize>) -> Result<Self::SerializeMap, SerError> {
        Err(SerError("record key must be a string".to_string()))
    }
    fn serialize_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStruct, SerError> {
        Err(SerError("record key must be a string".to_string()))
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStructVariant, SerError> {
        Err(SerError("record key must be a string".to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ws_core::types::{
        Check, Effect, EffectKind, Kind, MoveResult, Preview, StatusRole, StatusRow, Workspace,
    };

    fn span() -> Span {
        Span { start: 0, end: 0 }
    }

    fn keys(v: &Value) -> Vec<String> {
        match v {
            Value::Record { val, .. } => val.iter().map(|(k, _)| k.clone()).collect(),
            other => panic!("expected record, got {other:?}"),
        }
    }

    #[test]
    fn check_keys_in_declaration_order() {
        let check = Check {
            check: "config".to_string(),
            target: "t".to_string(),
            ok: true,
            message: "m".to_string(),
        };
        let v = to_value(&check, span()).unwrap();
        assert_eq!(keys(&v), ["check", "target", "ok", "message"]);
    }

    #[test]
    fn status_row_keys_in_declaration_order() {
        let row = StatusRow {
            role: StatusRole::Workspace,
            name: "w".to_string(),
            path: "/p".to_string(),
            kind: Kind::Repo,
            missing: false,
            branch: Some("main".to_string()),
            dirty: Some(true),
            changes: Some(2),
            ahead: None,
            behind: None,
            error: None,
            group: Some("g".to_string()),
        };
        let v = to_value(&row, span()).unwrap();
        assert_eq!(
            keys(&v),
            [
                "role", "name", "path", "kind", "missing", "branch", "dirty", "changes", "ahead",
                "behind", "error", "group"
            ]
        );
        // Unit variant serializes via its serde rename; None is present as nothing.
        let rec = match &v {
            Value::Record { val, .. } => val,
            _ => unreachable!(),
        };
        assert_eq!(rec.get("kind"), Some(&Value::string("repo", span())));
        assert_eq!(rec.get("role"), Some(&Value::string("self", span())));
        assert_eq!(rec.get("error"), Some(&Value::nothing(span())));
        // The other role serializes to its own wire spelling.
        let child_row = StatusRow {
            role: StatusRole::Child,
            ..row
        };
        let v = to_value(&child_row, span()).unwrap();
        let rec = match &v {
            Value::Record { val, .. } => val,
            _ => unreachable!(),
        };
        assert_eq!(rec.get("role"), Some(&Value::string("child", span())));
    }

    #[test]
    fn move_result_flatten_merges_in_place() {
        let result = MoveResult {
            workspace: Workspace {
                name: "api".to_string(),
                entry: "/p/api".to_string(),
                path: "/p/api".to_string(),
                group: Some("work".to_string()),
                kind: Kind::Default,
                modified: None,
                children: Some(vec![]),
                manifest_error: None,
            },
            source: "work:api".to_string(),
        };
        let v = to_value(&result, span()).unwrap();
        assert_eq!(
            keys(&v),
            [
                "name",
                "entry",
                "path",
                "group",
                "kind",
                "modified",
                "children",
                "manifest_error",
                "source"
            ]
        );
    }

    #[test]
    fn timestamp_marker_emits_native_date() {
        let dt = time::OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap();
        let ts = ws_core::types::Timestamp(dt);
        let v = to_value(&ts, span()).unwrap();
        assert!(
            matches!(v, Value::Date { .. }),
            "Timestamp must emit a native date, got {v:?}"
        );
        // The same value in JSON stays the scalar RFC3339 string.
        assert_eq!(
            serde_json::to_string(&ts).unwrap(),
            "\"2023-11-14T22:13:20Z\""
        );
    }

    #[test]
    fn preview_and_effect_skip_absent_fields() {
        let p = Preview {
            target: "work/x".to_string(),
            actions: vec![Effect::new(EffectKind::RemoveDir, "/p".to_string())],
            consumes_contents: true,
        };
        let v = to_value(&p, span()).unwrap();
        assert_eq!(keys(&v), ["target", "actions", "consumes_contents"]);
        let actions = match &v {
            Value::Record { val, .. } => match val.get("actions") {
                Some(Value::List { vals, .. }) => vals.clone(),
                other => panic!("expected list, got {other:?}"),
            },
            _ => unreachable!(),
        };
        // Effect.parent/raw_path are skip-if-none: absent, not nothing.
        assert_eq!(keys(&actions[0]), ["kind", "path"]);
    }
}
