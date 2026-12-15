//! PyYAML 대조: `tools/twoway/gen_yaml_cases.py` 가 만든 사례(파이썬 값 → safe_dump 바이트)를 Rust 로
//! 읽어 같은 값인지, 다시 쓰면 같은 바이트인지 본다. 흐름 꼴(`--flow`, `safe_dump_flow`)은 값 표기에서 값을 만들어 쓴 바이트를 본다.

use pm_pycompat::pyyaml::{safe_dump, safe_dump_flow, safe_load, Value};

fn unhex(s: &str) -> String {
    let bytes: Vec<u8> = (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect();
    String::from_utf8(bytes).unwrap()
}

fn hex(s: &str) -> String {
    s.bytes().map(|b| format!("{b:02x}")).collect()
}

fn tag(v: &Value) -> String {
    match v {
        Value::Null => "N".into(),
        Value::Bool(b) => format!("B:{}", if *b { 1 } else { 0 }),
        Value::Int(i) => format!("I:{i}"),
        Value::Float(f) if f.is_nan() => "F:nan".into(),
        Value::Float(f) if f.is_infinite() => (if *f > 0.0 { "F:inf" } else { "F:-inf" }).into(),
        Value::Float(f) => format!("F:{}", pm_pycompat::pyyaml::py_float_repr(*f)),
        Value::Str(s) => format!("S:{}", hex(s)),
        Value::Seq(items) => format!("L[{}]", items.iter().map(tag).collect::<Vec<_>>().join(",")),
        Value::Map(entries) => format!(
            "M{{{}}}",
            entries
                .iter()
                .map(|(k, x)| format!("{}={}", tag(k), tag(x)))
                .collect::<Vec<_>>()
                .join(",")
        ),
        other => panic!("사례에 없는 타입: {other:?}"),
    }
}

#[test]
fn safe_load_and_safe_dump_match_pyyaml_on_generated_cases() {
    let text = include_str!("fixtures/yaml_cases.hex");
    let mut failures = Vec::new();
    let mut total = 0;
    let mut yaml11_breaks = 0;
    for (n, line) in text.lines().enumerate() {
        let (yaml_hex, tag_hex) = line.split_once('\t').unwrap();
        let yaml = unhex(yaml_hex);
        let expected_tag = unhex(tag_hex);
        // 알려진 차이: YAML 1.1 만 줄바꿈으로 보는 글자(NEL·LS·PS)는 yaml-rust2(1.2)가 일반 글자로 읽는다.
        // 실제 board 에는 이 글자가 없다(0건). 이 사례는 따로 세고 비교에서 뺀다.
        if yaml.contains(['\u{85}', '\u{2028}', '\u{2029}']) {
            yaml11_breaks += 1;
            continue;
        }
        total += 1;
        match safe_load(&yaml) {
            Err(e) => failures.push(format!("#{n} load 실패: {e}\n{yaml:?}")),
            Ok(v) => {
                let got_tag = tag(&v);
                if got_tag != expected_tag {
                    failures.push(format!("#{n} 값 불일치\n{yaml:?}\n got {got_tag}\nwant {expected_tag}"));
                    continue;
                }
                let dumped = safe_dump(&v);
                if dumped != yaml {
                    failures.push(format!("#{n} dump 불일치\nwant {yaml:?}\n got {dumped:?}"));
                }
            }
        }
    }
    eprintln!("대조 {total}건, YAML 1.1 줄바꿈 글자 사례 {yaml11_breaks}건 제외");
    assert!(total >= 2500);
    assert!(
        failures.is_empty(),
        "{}/{} 사례 실패:\n{}",
        failures.len(),
        total,
        failures.iter().take(8).cloned().collect::<Vec<_>>().join("\n\n")
    );
}

/// 값 표기(`N`·`B:`·`I:`·`F:`·`S:<hex>`·`L[..]`·`M{k=v,..}`)를 값으로 — 생성기의 `tag` 를 거꾸로 읽는다.
fn parse_tag(text: &str) -> (Value, &str) {
    if let Some(rest) = text.strip_prefix('N') {
        return (Value::Null, rest);
    }
    if let Some(rest) = text.strip_prefix("L[") {
        let mut items = Vec::new();
        let mut rest = rest;
        while !rest.starts_with(']') {
            let (item, after) = parse_tag(rest);
            items.push(item);
            rest = after.strip_prefix(',').unwrap_or(after);
        }
        return (Value::Seq(items), &rest[1..]);
    }
    if let Some(rest) = text.strip_prefix("M{") {
        let mut entries = Vec::new();
        let mut rest = rest;
        while !rest.starts_with('}') {
            let (key, after) = parse_tag(rest);
            let (value, after) = parse_tag(after.strip_prefix('=').expect("키 뒤 ="));
            entries.push((key, value));
            rest = after.strip_prefix(',').unwrap_or(after);
        }
        return (Value::Map(entries), &rest[1..]);
    }
    let end = text.find([',', ']', '}', '=']).unwrap_or(text.len());
    let (atom, rest) = text.split_at(end);
    let value = match atom.split_once(':').expect("형 표기") {
        ("B", flag) => Value::Bool(flag == "1"),
        ("I", number) => Value::Int(number.parse().unwrap()),
        ("F", number) => Value::Float(number.parse().unwrap()),
        ("S", hexed) => Value::Str(unhex(hexed)),
        other => panic!("모르는 값 표기: {other:?}"),
    };
    (value, rest)
}

/// 흐름 꼴 사례(PyYAML 6.0.1 `safe_dump(v, allow_unicode=True, default_flow_style=True)`)와 같은 바이트를 쓴다.
#[test]
fn safe_dump_flow_matches_pyyaml_on_generated_cases() {
    let text = include_str!("fixtures/yaml_flow_cases.hex");
    let mut failures = Vec::new();
    let mut total = 0;
    for (n, line) in text.lines().enumerate() {
        let (yaml_hex, tag_hex) = line.split_once('\t').unwrap();
        let tag_text = unhex(tag_hex);
        let (value, rest) = parse_tag(&tag_text);
        assert!(rest.is_empty(), "#{n} 값 표기 남음: {rest:?}");
        total += 1;
        let want = unhex(yaml_hex);
        let got = safe_dump_flow(&value);
        if got != want {
            failures.push(format!("#{n}\nwant {want:?}\n got {got:?}"));
        }
    }
    assert!(total >= 1000, "{total}");
    assert!(failures.is_empty(), "{}/{} 사례 실패:\n{}", failures.len(), total, failures.iter().take(8).cloned().collect::<Vec<_>>().join("\n\n"));
}

/// 설계 7.3절 대조값(PyYAML 6.0.1 실측) 그대로 — ADR 머리말·초안 covers 가 쓰는 꼴.
#[test]
fn safe_dump_flow_design_reference_values() {
    let s = |text: &str| Value::Str(text.into());
    let list = |items: &[&str]| Value::Seq(items.iter().map(|item| Value::Str(item.to_string())).collect());
    let cases: Vec<(Value, String)> = vec![
        (s("plain"), "plain\n...\n".into()),
        (s("A: B"), "'A: B'\n".into()),
        (s("#x"), "'#x'\n".into()),
        (s(""), "''\n".into()),
        (s("줄\n바꿈"), "'줄\n\n  바꿈'\n".into()),
        (s("it's"), "it's\n...\n".into()),
        (s("\"d\""), "'\"d\"'\n".into()),
        (s("\t탭"), "\"\\t탭\"\n".into()),
        (list(&[]), "[]\n".into()),
        (list(&["a:b"]), "['a:b']\n".into()),
        (list(&["#x"]), "['#x']\n".into()),
        (list(&["ADR-0001", "ADR-0002"]), "[ADR-0001, ADR-0002]\n".into()),
        (list(&["T-0001", "yes", ""]), "[T-0001, 'yes', '']\n".into()),
        (list(&["a b", "c,d"]), "[a b, 'c,d']\n".into()),
    ];
    for (value, want) in cases {
        assert_eq!(safe_dump_flow(&value), want, "{value:?}");
    }
}
