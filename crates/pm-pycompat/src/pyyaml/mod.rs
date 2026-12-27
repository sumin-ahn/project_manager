//! PyYAML `safe_load` / `safe_dump(sort_keys=False, allow_unicode=True)` 와 같은 결과를 내는 YAML 층.
//!
//! - 구문 분석은 `yaml-rust2` 의 이벤트 파서에 맡긴다.
//! - 평문 스칼라의 타입 판정(YAML 1.1 암묵 규칙)과 값 생성은 PyYAML `resolver.py`·`constructor.py` 를 옮겼다.
//! - 쓰기는 PyYAML `emitter.py` 의 블록 매핑·블록 시퀀스·흐름 컬렉션·평문/작은따옴표/큰따옴표 스칼라 경로를 옮겼다.
//!   비어 있지 않은 흐름 컬렉션은 `safe_dump_flow`(`default_flow_style=True`)만 쓴다. `safe_dump` 가 고르지 않는 경로(리터럴·접힘
//!   블록, 별칭)는 없다.

mod emit;
mod load;
mod resolve;

pub use emit::{py_float_repr, safe_dump, safe_dump_flow};
pub use load::{safe_load, safe_load_with_text, LoadError};
pub use resolve::{resolve_plain, ImplicitTag};

/// PyYAML 이 만드는 파이썬 값 가운데 safe 로더가 내는 것.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Date { year: i32, month: u32, day: u32 },
    DateTime(DateTime),
    Seq(Vec<Value>),
    /// 삽입 순서를 보존하는 매핑(파이썬 dict). 같은 키는 첫 자리에서 값만 바뀐다.
    Map(Vec<(Value, Value)>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct DateTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub microsecond: u32,
    /// UTC 와의 차이(분). None 이면 시간대 없음.
    pub tz_offset_minutes: Option<i32>,
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    /// 파이썬 진리값 (`if value:`).
    pub fn truthy(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Int(i) => *i != 0,
            Value::Float(f) => *f != 0.0,
            Value::Str(s) => !s.is_empty(),
            Value::Date { .. } | Value::DateTime(_) => true,
            Value::Seq(v) => !v.is_empty(),
            Value::Map(m) => !m.is_empty(),
        }
    }

    /// 매핑에서 문자열 키로 값을 찾는다 (`dict.get(key)`). 매핑이 아니면 None.
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Map(entries) => entries
                .iter()
                .find(|(k, _)| matches!(k, Value::Str(s) if s == key))
                .map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(_) => "bool",
            Value::Int(_) => "int",
            Value::Float(_) => "float",
            Value::Str(_) => "str",
            Value::Date { .. } => "date",
            Value::DateTime(_) => "datetime",
            Value::Seq(_) => "list",
            Value::Map(_) => "dict",
        }
    }
}

/// 파이썬 dict 의 키 동등성 — `1 == True`, `1 == 1.0` 처럼 수 타입을 넘나드는 비교를 따른다.
pub(crate) fn py_key_eq(a: &Value, b: &Value) -> bool {
    fn num(v: &Value) -> Option<f64> {
        match v {
            Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            Value::Int(i) => Some(*i as f64),
            Value::Float(f) => Some(*f),
            _ => None,
        }
    }
    match (num(a), num(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}
