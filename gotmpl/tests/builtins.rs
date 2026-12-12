//! Core built-ins, numeric values, and method dispatch through public APIs.

use std::{collections::BTreeMap, fmt::Debug};

use neotales_gotmpl::{
    Error, FuncMap, MissingValueBehavior, ParseOptions, RenderOptions, Template, Value,
};

fn render(source: &str) -> Result<String, Error> {
    Template::parse(source)?.render_typed(&BTreeMap::new())
}

#[test]
fn logical_calls_skip_only_unevaluated_operands() {
    assert_eq!(
        render(r#"{{ and false (index "x" 2) }}|{{ or "ok" (index "x" 2) }}"#).unwrap(),
        "false|ok"
    );
    assert_eq!(
        render(
            r#"{{ and "first" "last" }}|{{ or "" "last" }}|{{ "piped" | or "" }}|{{ not "false" }}"#
        )
        .unwrap(),
        "last|last|piped|false"
    );
    assert!(render(r#"{{ (index "x" 2) | or "ok" }}"#).is_err());
    assert!(render(r#"{{ and true (index "x" 2) }}"#).is_err());
    assert!(render(r"{{ or }}").is_err());
}

#[test]
fn first_argument_is_compared_with_every_candidate_until_one_matches() {
    assert_eq!(
        render(r#"{{ eq 3 1 2 3 }}|{{ eq 3 1 2 }}|{{ eq 3 3 "not compared" }}|{{ "x" | eq "x" }}"#)
            .unwrap(),
        "true|false|true|true"
    );
    assert!(render(r#"{{ eq 3 3 (index "x" 2) }}"#).is_err());
    assert!(render(r"{{ eq 1 }}").is_err());
    assert!(render(r"{{ ne 1 2 3 }}").is_err());
}

#[test]
fn signed_unsigned_and_float_comparison_is_exact_and_nan_unordered() {
    let data = BTreeMap::from([
        ("uint".into(), Value::Uint(9_007_199_254_740_993)),
        ("int".into(), Value::Int(9_007_199_254_740_993)),
        ("float".into(), Value::Float(9_007_199_254_740_992.0)),
        ("nan".into(), Value::Float(f64::NAN)),
        ("max".into(), Value::Uint(u64::MAX)),
    ]);
    let source = concat!(
        "{{ eq .int .uint }}|{{ eq .int .float }}|{{ lt .float .uint }}|{{ ge .int .float }}|",
        "{{ ne .nan .nan }}|{{ le .nan .max }}|{{ gt .nan .nan }}|{{ if .nan }}y{{ end }}|",
        "{{ lt .max 18446744073709551616.0 }}|{{ lt -1 .max }}|{{ lt -0.5 0 }}|{{ gt 1.25 1 }}",
    );
    assert_eq!(
        Template::parse(source)
            .unwrap()
            .render_typed(&data)
            .unwrap(),
        "true|false|true|true|true|false|false|y|true|true|true|true"
    );
}

#[test]
fn numeric_literals_and_printing_preserve_their_kind_and_bits() {
    assert_eq!(
        render(r"{{-3}}|{{- 3}}|{{ 1000000 }}|{{ 9007199254740993 }}|{{ -9223372036854775808 }}|{{ 0xffff_ffff_ffff_ffff }}").unwrap(),
        "-3|3|1000000|9007199254740993|-9223372036854775808|18446744073709551615"
    );
    assert!(Template::parse("{{ 18446744073709551616 }}").is_err());
    assert_eq!(Value::Float(f64::NAN).render(), "NaN");
    assert_eq!(Value::Float(f64::INFINITY).render(), "+Inf");
    assert_eq!(Value::Float(f64::NEG_INFINITY).render(), "-Inf");
    assert_eq!(Value::Float(-0.0).render(), "-0.0");
    for zero in [
        Value::Int(0),
        Value::Uint(0),
        Value::Float(0.0),
        Value::Float(-0.0),
    ] {
        assert!(zero.is_empty());
    }
    assert_eq!(Value::Uint(u64::MAX).as_i64(), None);
    assert_eq!(Value::Int(-1).as_u64(), None);
    assert_eq!(Value::Float(42.0).as_i64(), Some(42));
    assert_eq!(Value::Float(42.5).as_i64(), None);
    assert!(!Value::String("false".into()).as_bool());
    assert!(Value::String("false".into()).is_truthy());
    assert!(
        !Value::Object {
            display: String::new(),
            members: BTreeMap::new()
        }
        .is_empty()
    );
}

#[test]
fn index_walks_nested_data_and_checks_position_before_converting_to_usize() {
    let items = Value::List(vec![Value::Map(BTreeMap::from([(
        "key".into(),
        Value::Int(7),
    )]))]);
    let root = BTreeMap::from([("items".into(), items)]);
    let indexed = Template::parse(r#"{{ index .items 0.0 "key" }}|{{ index "café" 3 }}|{{ len "日本語" }}|{{ len .items }}|{{ len . }}"#)
        .unwrap().render_typed(&root).unwrap();
    assert_eq!(indexed, "7|195|9|1|1");
    for key in [
        "-1",
        "1.5",
        "true",
        "4294967296",
        "18446744073709551615",
        r#""a""#,
    ] {
        assert!(
            render(&format!(r#"{{{{ index "x" {key} }}}}"#)).is_err(),
            "{key}"
        );
    }
    for source in [
        r"{{ len }}",
        r"{{ len 1 2 }}",
        r"{{ len true }}",
        r"{{ len nil }}",
        r"{{ index }}",
    ] {
        assert!(render(source).is_err(), "{source}");
    }
}

#[test]
fn groups_are_parsed_with_quotes_and_nil_is_only_an_argument() {
    assert_eq!(
        render(r#"{{ ((len "quoted ) | (")) }}|{{ eq nil nil }}|{{ not nil }}"#).unwrap(),
        "12|true|true"
    );
    for source in [
        r"{{ nil }}",
        r"{{ (nil) }}",
        r#"{{ .a | "x" }}"#,
        r"{{ .a | 3 }}",
        r"{{ (() }}",
        r"{{ (len (|)) }}",
    ] {
        assert!(Template::parse(source).is_err(), "{source}");
    }
}

#[test]
fn a_method_receives_the_receiver_then_explicit_and_piped_arguments() {
    let functions = FuncMap::new()
        .with("make", |_| {
            Ok(Value::Object {
                display: String::new(),
                members: BTreeMap::from([(
                    "M".into(),
                    Value::Method {
                        helper: "method".into(),
                        receiver: Box::new(Value::Int(1)),
                    },
                )]),
            })
        })
        .with("method", |values| Ok(Value::List(values.to_vec())));
    let output = Template::parse("{{ (make).M 2 }}|{{ 3 | (make).M 2 }}")
        .unwrap()
        .with_funcs(functions)
        .render_typed(&BTreeMap::new())
        .unwrap();
    assert_eq!(output, "[1 2]|[1 2 3]");
}

#[test]
fn registered_names_override_builtins_and_use_eager_calling_convention() {
    let functions = FuncMap::new()
        .with("len", |_| Ok(Value::Int(42)))
        .with("and", |_| Ok(Value::Bool(true)));
    let template = Template::parse(r#"{{ len "x" }}|{{ and false 7 }}"#)
        .unwrap()
        .with_funcs(functions.clone());
    assert_eq!(template.render_typed(&BTreeMap::new()).unwrap(), "42|true");
    let template = Template::parse(r#"{{ and false (index "x" 2) }}"#)
        .unwrap()
        .with_funcs(functions.clone());
    assert!(template.render_typed(&BTreeMap::new()).is_err());
    assert_eq!(
        template
            .with_funcs(FuncMap::new())
            .render_typed(&BTreeMap::new())
            .unwrap(),
        "false"
    );
}

#[test]
fn public_traits_are_stable() {
    fn shared<T: Clone + Debug + Send + Sync>() {}
    fn copied<T: Copy + Debug>() {}
    shared::<Template>();
    shared::<FuncMap>();
    shared::<Value>();
    shared::<Error>();
    shared::<ParseOptions>();
    shared::<MissingValueBehavior>();
    copied::<ParseOptions>();
    copied::<RenderOptions<'_>>();
}
