use serde_json::{Map, Value};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub fn now_ts() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::from_secs(0))
        .as_secs() as i64
}

pub fn drop_nulls(v: Value) -> Value {
    match v {
        Value::Null => Value::Null,
        Value::Array(arr) => {
            let mut out = Vec::new();
            for x in arr {
                let y = drop_nulls(x);
                if !y.is_null() {
                    out.push(y);
                }
            }
            Value::Array(out)
        }
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, val) in map {
                let y = drop_nulls(val);
                if !y.is_null() {
                    out.insert(k, y);
                }
            }
            Value::Object(out)
        }
        other => other,
    }
}

pub fn set_sequence_number(ev: &mut Value, seq: u64) {
    if let Some(obj) = ev.as_object_mut() {
        obj.insert("sequence_number".to_string(), Value::Number(seq.into()));
    }
}
