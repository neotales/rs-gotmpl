#![allow(missing_docs)]

use std::{collections::BTreeMap, fmt::Debug};

use neotales_gotmpl::{Error, FuncMap, Template, Value};
use neotales_gotmpl_sprig::{
    BridgeError, Context, MAX_CONVERSION_DEPTH, call, call_with, from_sprig_value, register_all,
    register_all_with_context, register_group, register_group_with_context, register_hermetic,
    register_hermetic_with_context, to_sprig_value,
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
    assert_eq!(
        from_sprig_value(to_sprig_value(&value).unwrap()).unwrap(),
        value
    );
}

#[test]
fn conversion_depth_is_checked_in_both_directions() {
    let mut value = Value::Null;
    for _ in 0..MAX_CONVERSION_DEPTH {
        value = Value::List(vec![value]);
    }
    let converted = to_sprig_value(&value).unwrap();
    assert_eq!(from_sprig_value(converted).unwrap(), value);
    value = Value::List(vec![value]);
    assert_eq!(to_sprig_value(&value), Err(BridgeError::DepthLimit));

    let mut value = SprigValue::Null;
    for _ in 0..20_000 {
        value = SprigValue::List(vec![value]);
    }
    assert_eq!(from_sprig_value(value), Err(BridgeError::DepthLimit));
}

#[test]
fn conversion_size_limit_uses_typed_errors_in_both_directions() {
    let wide = "x".repeat(neotales_sprig::Limits::new().max_bytes + 1);
    let value = Value::String(wide);
    assert_eq!(to_sprig_value(&value), Err(BridgeError::SizeLimit));
    let Value::String(wide) = value else {
        unreachable!();
    };
    assert_eq!(
        from_sprig_value(SprigValue::String(wide)),
        Err(BridgeError::SizeLimit)
    );
}

#[test]
fn nested_arguments_and_results_can_use_the_entire_node_budget() {
    let mut limits = neotales_sprig::Limits::new();
    limits.max_items = 3;
    let context = Context::new().with_limits(limits);
    let inner = Value::List(vec![Value::Null]);
    let outer = Value::List(vec![inner.clone()]);
    assert_eq!(
        call_with("first", std::slice::from_ref(&outer), &context).unwrap(),
        inner
    );
    assert_eq!(call_with("list", &[inner], &context).unwrap(), outer);
}

#[test]
fn public_traits_remain_available() {
    fn shared<T: Clone + Debug + Send + Sync>() {}
    shared::<Context>();
    shared::<BridgeError>();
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
    register_group_with_context(&mut functions, FunctionGroup::Os, context.clone()).unwrap();
    assert_eq!(
        functions.group(FunctionGroup::Os.as_str()).unwrap(),
        neotales_sprig::group_names(FunctionGroup::Os)
    );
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
    register_group(&mut functions, FunctionGroup::Os).unwrap();
    assert!(functions.contains("env"));
    let mut functions = FuncMap::new();
    register_all(&mut functions);
    assert!(functions.contains("upper") && functions.contains("env"));
}

#[test]
fn clock_helpers_use_the_captured_snapshot_and_are_absent_from_the_hermetic_set() {
    let source = r#"{{ now | date "2006-01-02 15:04:05" }}|{{ ago 0 }}"#;
    let values = BTreeMap::new();
    let mut hermetic = FuncMap::new();
    register_hermetic(&mut hermetic);
    assert!(!hermetic.contains("now"));
    assert!(!hermetic.contains("ago"));

    let mut full = FuncMap::new();
    register_all(&mut full);
    assert!(matches!(
        Template::parse(source)
            .unwrap()
            .with_funcs(full)
            .render_typed(&values),
        Err(Error::Function { name, .. }) if name == "now"
    ));
    assert!(matches!(
        call("ago", &[Value::Int(0)]),
        Err(Error::Function { name, .. }) if name == "ago"
    ));

    let mut full = FuncMap::new();
    register_all_with_context(&mut full, Context::new().with_utc_timestamp(60, 0));
    let template = Template::parse(source).unwrap().with_funcs(full);
    for _ in 0..2 {
        assert_eq!(
            template.render_typed(&values).unwrap(),
            "1970-01-01 00:01:00|1m0s"
        );
    }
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
