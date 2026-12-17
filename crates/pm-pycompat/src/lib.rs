//! Python 라이브러리 동작을 따라 하는 코드 (PyYAML 읽기·쓰기, CPython JSON, 문자열 표기). 파일·프로세스를 건드리지 않는다.

pub mod pyfmt;
pub mod pydate;
pub mod pydifflib;
pub mod pyfnmatch;
pub mod pyjson;
pub mod pytomllib;
pub mod pyyaml;
pub mod width;
mod width_table;
