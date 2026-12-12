//! Public value, capability, and resource contracts.

use std::{collections::BTreeMap, fmt::Debug};

use neotales_sprig::{Context, Error, FunctionGroup, Limits, Value, call, call_with};

#[test]
fn public_traits_and_number_spelling() {
    fn shared<T: Clone + Debug + Send + Sync>() {}
    fn copied<T: Copy + Debug + Send + Sync>() {}
    shared::<Value>();
    shared::<Error>();
    copied::<Context<'_>>();
    copied::<FunctionGroup>();
    copied::<Limits>();
    assert_eq!(Value::Float(f64::NAN).render(), "NaN");
    assert_eq!(Value::Float(f64::NEG_INFINITY).render(), "-Inf");
    assert_eq!(Value::Float(f64::INFINITY).render(), "+Inf");
    assert_eq!(Value::Float(-0.0).render(), "-0.0");
    assert!(Value::Float(f64::NAN).is_truthy());
    assert_ne!(Value::Float(f64::NAN), Value::Float(f64::NAN));
    for value in [
        Value::Int(0),
        Value::Uint(0),
        Value::Float(0.0),
        Value::Float(-0.0),
    ] {
        assert!(value.is_empty());
    }
    assert_eq!(
        call("kindOf", &[Value::Uint(u64::MAX)]).unwrap().as_str(),
        Some("uint")
    );
    assert_eq!(
        call("typeOf", &[Value::Float(1.0)]).unwrap().as_str(),
        Some("float64")
    );
}

#[test]
fn clock_is_explicit_and_returns_one_repeatable_snapshot() {
    assert_eq!(call("now", &[]), Err(Error::MissingClock));
    assert_eq!(call("ago", &[Value::Int(0)]), Err(Error::MissingClock));
    let clock = Context::new().with_utc_timestamp(5, 0);
    assert_eq!(
        call_with("now", &[], &clock).unwrap().render(),
        "1970-01-01T00:00:05.0000000+00:00"
    );
    assert_eq!(
        call_with("ago", &[Value::Int(0)], &clock).unwrap().render(),
        "5s"
    );
    let invalid = Context::new().with_utc_timestamp(0, 1_000_000_000);
    assert!(matches!(
        call_with("now", &[], &invalid),
        Err(Error::InvalidArgument { .. })
    ));
}

#[test]
fn output_budgets_apply_before_large_environment_expansions() {
    let env = BTreeMap::from([("KEY".into(), "private-value".into())]);
    let mut limits = Limits::new();
    limits.max_bytes = 5;
    let context = Context::with_environment(&env).with_limits(limits);
    for (name, value) in [("env", "KEY"), ("expandenv", "$KEY")] {
        assert!(matches!(
            call_with(name, &[Value::String(value.into())], &context),
            Err(Error::ResourceLimit { .. })
        ));
    }
    let text = format!("{}—$KEY", "${".repeat(16_384));
    assert_eq!(
        call_with(
            "expandenv",
            &[Value::String(text)],
            &Context::with_environment(&env)
        )
        .unwrap()
        .as_str(),
        Some("—private-value"),
    );
    assert!(!format!("{context:?}").contains("private-value"));
    let error = call("fail", &[Value::String("private-value".into())]).unwrap_err();
    assert!(!format!("{error:?}").contains("private-value"));
}

#[test]
fn json_checks_limits_in_both_directions_and_round_trips_numeric_kinds() {
    for value in [
        Value::Int(i64::MIN),
        Value::Uint(u64::MAX),
        Value::Float(1e20),
        Value::Float(1e21),
    ] {
        let encoded = call("toJson", std::slice::from_ref(&value)).unwrap();
        assert_eq!(call("mustFromJson", &[encoded]).unwrap(), value);
    }
    let encoded = call("toJson", &[Value::Float(-0.0)]).unwrap();
    let Value::Float(value) = call("mustFromJson", &[encoded]).unwrap() else {
        panic!("negative zero lost its numeric kind");
    };
    assert!(value.is_sign_negative());
    let mut limits = Limits::new();
    limits.max_depth = 1;
    let context = Context::new().with_limits(limits);
    let nested = Value::List(vec![Value::List(vec![Value::Int(1)])]);
    assert!(matches!(
        call_with("toJson", &[nested], &context),
        Err(Error::ResourceLimit { .. })
    ));
    assert!(matches!(
        call_with("fromJson", &[Value::String("[[1]]".into())], &context),
        Err(Error::ResourceLimit { .. })
    ));
    for invalid in ["1e999", r#""\u+123""#, "[1,]"] {
        assert!(matches!(
            call("mustFromJson", &[Value::String(invalid.into())]),
            Err(Error::InvalidArgument { .. })
        ));
    }
}
