#![allow(missing_docs)]

use std::{collections::BTreeMap, fmt::Debug};

use neotales_gotmpl::{Error, FuncMap, Template, Value};
use neotales_gotmpl_sprig::{
    Context, ConversionError, MAX_CONVERSION_DEPTH, call, call_with, from_sprig, register_all,
    register_all_with_context, register_group, register_group_with_context, register_hermetic,
    register_hermetic_with_context, to_sprig,
};
use neotales_sprig::{FunctionGroup, Value as SprigValue};

#[test]
fn values_round_trip_without_losing_types() {
    let value = Value::Object {
        display: "object".into(),
        members: BTreeMap::from([
            ("integer".into(), Value::Int(i64::MIN)),
            ("unsigned".into(), Value::Uint(u64::MAX)),
            ("float".into(), Value::Float(1.5)),
            ("boolean".into(), Value::Bool(true)),
            ("null".into(), Value::Null),
            ("text".into(), Value::String("hello".into())),
            (
                "list".into(),
                Value::List(vec![Value::Map(BTreeMap::new())]),
            ),
            (
                "method".into(),
                Value::Method {
                    helper: "name".into(),
                    receiver: Box::new(Value::Int(42)),
                },
            ),
        ]),
    };
    assert_eq!(from_sprig(to_sprig(&value).unwrap()).unwrap(), value);
}

#[test]
fn conversion_depth_is_checked_in_both_directions() {
    let mut value = Value::Null;
    for _ in 0..MAX_CONVERSION_DEPTH {
        value = Value::List(vec![value]);
    }
    let converted = to_sprig(&value).unwrap();
    assert_eq!(from_sprig(converted).unwrap(), value);
    value = Value::List(vec![value]);
    assert_eq!(to_sprig(&value), Err(ConversionError::DepthLimit));

    let mut value = SprigValue::Null;
    for _ in 0..20_000 {
        value = SprigValue::List(vec![value]);
    }
    assert_eq!(from_sprig(value), Err(ConversionError::DepthLimit));
}

#[test]
fn conversion_size_limit_uses_typed_errors_in_both_directions() {
    let wide = "x".repeat(neotales_sprig::Limits::new().max_bytes + 1);
    let value = Value::String(wide);
    assert_eq!(to_sprig(&value), Err(ConversionError::SizeLimit));
    let Value::String(wide) = value else {
        unreachable!();
    };
    assert_eq!(
        from_sprig(SprigValue::String(wide)),
        Err(ConversionError::SizeLimit)
    );
}

#[test]
fn public_traits_remain_available() {
    fn shared<T: Clone + Debug + Send + Sync>() {}
    shared::<Context>();
    shared::<ConversionError>();
}

#[test]
fn direct_calls_and_owned_context() {
    assert_eq!(
        call("upper", &[Value::String("hello".into())]).unwrap(),
        Value::String("HELLO".into())
    );
    assert!(matches!(
        call("not_a_helper", &[]),
        Err(Error::UnknownFunction(_))
    ));
    let context = Context::new().with_env(BTreeMap::from([("KEY".into(), "secret".into())]));
    assert!(!format!("{context:?}").contains("secret"));
    assert_eq!(
        call_with("env", &[Value::String("KEY".into())], &context).unwrap(),
        Value::String("secret".into())
    );
    assert!(matches!(call("trim", &[]), Err(Error::Function { name, .. }) if name == "trim"));
}

#[test]
fn registration_variants_capture_context_and_select_helpers() {
    let context = Context::new().with_env(BTreeMap::from([("KEY".into(), "value".into())]));
    let mut functions = FuncMap::new();
    register_all_with_context(&mut functions, context.clone());
    let template = Template::parse(r#"{{ env "KEY" }}"#)
        .unwrap()
        .with_funcs(functions);
    assert_eq!(template.render_typed(&BTreeMap::new()).unwrap(), "value");

    let mut functions = FuncMap::new();
    register_group_with_context(&mut functions, "os", FunctionGroup::Os, context.clone()).unwrap();
    let template = Template::parse(r#"{{ env "KEY" }}"#)
        .unwrap()
        .with_funcs(functions);
    assert_eq!(template.render_typed(&BTreeMap::new()).unwrap(), "value");

    let mut functions = FuncMap::new();
    register_hermetic_with_context(&mut functions, context);
    assert!(functions.contains("upper"));
    assert!(!functions.contains("env"));
    let mut functions = FuncMap::new();
    register_hermetic(&mut functions);
    assert!(!functions.contains("env"));
    register_group(&mut functions, "os", FunctionGroup::Os).unwrap();
    assert!(functions.contains("env"));
    let mut functions = FuncMap::new();
    register_all(&mut functions);
    assert!(functions.contains("upper") && functions.contains("env"));
}

#[test]
fn applies_helper_limits_and_numeric_and_method_calls_through_templates() {
    let mut limits = neotales_sprig::Limits::new();
    limits.max_bytes = 4;
    let limited = Context::new().with_limits(limits);
    assert!(
        call_with(
            "repeat",
            &[Value::Int(5), Value::String("x".into())],
            &limited
        )
        .is_err()
    );
    assert_eq!(
        call("cat", &[Value::Null, Value::Int(42)]).unwrap(),
        Value::String("42".into())
    );
    let exact = call("add", &[Value::Uint(u64::MAX), Value::Int(0)]).unwrap();
    assert_eq!(exact, Value::Uint(u64::MAX));

    let mut functions = FuncMap::new();
    register_all(&mut functions);
    let template = Template::parse(
        r#"{{ (semver "2.0.0").Compare (semver "1.9.0") }}|{{ semver "1.9.0" | (semver "2.0.0").Compare }}"#,
    ).unwrap().with_funcs(functions);
    assert_eq!(template.render_typed(&BTreeMap::new()).unwrap(), "1|1");
}
