//! Public API and per-call resource regression tests.

use std::collections::BTreeMap;
use std::fmt::Debug;
use std::time::{Duration, UNIX_EPOCH};

use neotales_sprig::{Context, Error, FunctionGroup, Limits, Value, call, call_with};

const _: fn() = || {
    fn assert_contract<T: Send + Sync + Clone + Debug>() {}
    assert_contract::<Value>();
    assert_contract::<Error>();
    assert_contract::<FunctionGroup>();
    assert_contract::<Context<'static>>();
    assert_contract::<Limits>();
};

fn text(text: &str) -> Value {
    Value::String(text.into())
}

fn deep(depth: usize) -> Value {
    (0..depth).fold(Value::Null, |inner, _| Value::List(vec![inner]))
}

fn is_limit(result: Result<Value, Error>) {
    let error = result.expect_err("expected a configured resource limit");
    assert!(matches!(error, Error::ResourceLimit { .. }), "{error:?}");
}

#[test]
fn integers_keep_the_low_bits_in_math_reflection_and_json() {
    let signed = Value::Int(9_007_199_254_740_993);
    let unsigned = Value::Uint(u64::MAX);
    assert_eq!(signed.as_i64(), Some(9_007_199_254_740_993));
    assert_eq!(unsigned.as_u64(), Some(u64::MAX));
    assert_eq!(unsigned.as_i64(), None);
    assert_eq!(Value::Int(-1).as_u64(), None);
    assert_eq!(Value::Float(1.25).as_i64(), None);
    assert_eq!(
        call("add1", std::slice::from_ref(&signed)),
        Ok(Value::Int(9_007_199_254_740_994))
    );
    assert_eq!(
        call("sub", &[unsigned.clone(), Value::Int(2)]),
        Ok(Value::Uint(u64::MAX - 2))
    );
    assert_eq!(
        call("max", &[unsigned.clone(), Value::Uint(u64::MAX - 1)]),
        Ok(unsigned.clone())
    );
    assert_eq!(
        call("round", &[unsigned.clone(), Value::Int(0)]),
        Ok(unsigned.clone())
    );
    assert_eq!(
        call("int64", &[text("9007199254740993.9")]),
        Ok(signed.clone())
    );
    assert_eq!(Value::Int(1_000_000).render(), "1000000");
    for (number, kind) in [(signed, "int"), (unsigned, "uint")] {
        for helper in ["kindOf", "typeOf"] {
            assert_eq!(call(helper, std::slice::from_ref(&number)), Ok(text(kind)));
        }
        let json = call("toJson", std::slice::from_ref(&number)).unwrap();
        assert_eq!(json.render(), number.render());
        assert_eq!(call("mustFromJson", &[json]), Ok(number));
    }
}

#[test]
fn float_spellings_and_truth_are_separate_from_coercion() {
    let nan = Value::Float(f64::NAN);
    assert_ne!(nan, nan);
    assert!(!nan.is_empty());
    assert_eq!(nan.render(), "NaN");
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
    assert!(!text("false").is_empty());
    assert!(!text("false").as_bool());
    assert!(
        !Value::Object {
            display: String::new(),
            members: BTreeMap::new()
        }
        .is_empty()
    );
    assert!(deep(200).render().contains("[...]"));
    assert_eq!(
        Value::Map(BTreeMap::from([(
            "list".into(),
            Value::List(vec![Value::Int(1), text("fine")])
        )]))
        .render(),
        "map[list:[1 fine]]"
    );
}

#[test]
fn missing_clock_is_typed_and_context_debug_hides_environment_data() {
    assert_eq!(call("now", &[]), Err(Error::MissingClock));
    assert_eq!(
        call("ago", &[text("1970-01-01T00:00:00Z")]),
        Err(Error::MissingClock)
    );
    let environment = BTreeMap::from([("private-name".into(), "private-value".into())]);
    let context = Context::with_environment(&environment)
        .with_system_time(UNIX_EPOCH - Duration::from_millis(250))
        .unwrap();
    assert_eq!(context.unix_timestamp(), Some((-1, 750_000_000)));
    assert!(!format!("{context:?}").contains("private-"));
    assert_eq!(
        call_with("now", &[], &context).unwrap().render(),
        "1969-12-31T23:59:59.7500000+00:00"
    );
}

#[test]
fn integer_overflow_and_zero_division_are_distinct() {
    for (helper, arguments) in [
        ("add", [Value::Int(i64::MAX), Value::Int(1)]),
        ("sub", [Value::Int(i64::MIN), Value::Int(1)]),
        ("mul", [Value::Int(i64::MAX), Value::Int(2)]),
        ("div", [Value::Int(i64::MIN), Value::Int(-1)]),
        ("mod", [Value::Int(i64::MIN), Value::Int(-1)]),
        ("add", [Value::Uint(u64::MAX), Value::Int(1)]),
    ] {
        assert!(
            call(helper, &arguments)
                .unwrap_err()
                .to_string()
                .contains("overflow")
        );
    }
    assert!(
        call("div", &[Value::Int(1), Value::Int(0)])
            .unwrap_err()
            .to_string()
            .contains("divide by zero")
    );
    assert!(call("int64", &[Value::Float(9_223_372_036_854_775_808.0)]).is_err());
    assert!(call("ceil", &[Value::Float(9_223_372_036_854_775_808.0)]).is_err());
    for (helper, bad) in [
        ("maxf", f64::NAN),
        ("minf", f64::NEG_INFINITY),
        ("round", f64::INFINITY),
    ] {
        assert!(call(helper, &[Value::Int(1), Value::Float(bad)]).is_err());
    }
    assert!(
        call(
            "round",
            &[Value::Float(2.1), Value::Int(1), Value::Float(f64::NAN)]
        )
        .is_err()
    );
}

#[test]
fn float_arithmetic_rejects_nonfinite_operands_before_division() {
    for operand in [
        Value::Float(f64::NAN),
        Value::Float(f64::INFINITY),
        Value::Float(f64::NEG_INFINITY),
        text("inf"),
        text("-inf"),
        text("1e999"),
    ] {
        assert!(matches!(
            call("divf", &[Value::Int(1), operand]),
            Err(Error::InvalidArgument { .. })
        ));
    }
    assert_eq!(
        call("divf", &[Value::Int(1), text("2")]),
        Ok(Value::Float(0.5))
    );
}

#[test]
fn regex_match_counts_validate_bounds_before_truncating() {
    for helper in [
        "regexFindAll",
        "mustRegexFindAll",
        "regexSplit",
        "mustRegexSplit",
    ] {
        for count in [
            Value::Float(f64::NAN),
            Value::Float(f64::INFINITY),
            Value::Float(f64::NEG_INFINITY),
            Value::Float(9_223_372_036_854_775_808.0),
            Value::Float(-1e20),
            text("9.223372036854776e18"),
            text("-1e20"),
            text("-9223372036854775809"),
        ] {
            assert!(matches!(
                call(helper, &[text("a"), text("aaa"), count]),
                Err(Error::InvalidArgument { .. })
            ));
        }
    }
    for (count, expected) in [(Value::Float(-1.9), 3), (text("2.9"), 2)] {
        assert_eq!(
            call("regexFindAll", &[text("a"), text("aaa"), count]),
            Ok(Value::List(vec![text("a"); expected]))
        );
    }
}

#[test]
fn sort_alpha_bounds_rendered_keys_and_collection_work() {
    let mut limits = Limits::new();
    limits.max_bytes = 8;
    let context = Context::new().with_limits(limits);
    let values = Value::List(vec![Value::Int(12345), Value::Int(67890)]);
    is_limit(call_with("sortAlpha", &[values], &context));
    is_limit(call_with("sortAlpha", &[Value::Int(123_456_789)], &context));

    limits.max_work = 4;
    let context = Context::new().with_limits(limits);
    is_limit(call_with(
        "sortAlpha",
        &[Value::List(vec![text(""); 5])],
        &context,
    ));
    is_limit(call_with(
        "sortAlpha",
        &[Value::List(vec![Value::Int(12345)])],
        &context,
    ));
}

#[test]
fn dictionary_key_coercions_share_byte_and_work_budgets() {
    let mut limits = Limits::new();
    limits.max_bytes = 8;
    let context = Context::new().with_limits(limits);
    let map = Value::Map(BTreeMap::new());
    let key = Value::List(vec![Value::Int(123_456_789)]);
    for (helper, args) in [
        ("dict", vec![key.clone()]),
        ("get", vec![map.clone(), key.clone()]),
        ("hasKey", vec![key.clone(), map.clone()]),
        ("set", vec![map.clone(), key.clone(), Value::Null]),
        ("unset", vec![map.clone(), key.clone()]),
        ("pluck", vec![key.clone(), map.clone()]),
        ("dig", vec![key.clone(), Value::Null, map.clone()]),
        ("omit", vec![map.clone(), key]),
        (
            "pick",
            vec![map.clone(), Value::Int(12345), Value::Int(67890)],
        ),
    ] {
        is_limit(call_with(helper, &args, &context));
    }

    limits.max_work = 5;
    let context = Context::new().with_limits(limits);
    is_limit(call_with("get", &[map, Value::Int(12345)], &context));
}

#[test]
fn json_is_strict_at_both_boundaries() {
    for helper in ["toJson", "toPrettyJson", "toRawJson"] {
        for nonfinite in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(call(helper, &[Value::Float(nonfinite)]).is_err());
        }
        assert!(
            call(
                helper,
                &[Value::Method {
                    helper: "broken\"".into(),
                    receiver: Box::new(Value::Null)
                }]
            )
            .is_err()
        );
    }
    let number = Value::Float(1.5e21);
    let json = call("toJson", std::slice::from_ref(&number)).unwrap();
    assert!(json.render().contains("e+"));
    assert_eq!(call("mustFromJson", &[json]), Ok(number));
    for input in ["NaN", "1e999", "-1e999", "not a document"] {
        assert!(call("mustFromJson", &[text(input)]).is_err());
        assert_eq!(call("fromJson", &[text(input)]), Ok(text("")));
    }
    assert_eq!(call("mustFromJson", &[text("\"\"")]), Ok(text("")));
}

#[test]
fn text_expansions_obey_the_context_byte_limit() {
    let mut limits = Limits::new();
    limits.max_bytes = 10;
    let env = BTreeMap::from([("P".into(), "0123456789X".into())]);
    let context = Context::with_environment(&env).with_limits(limits);
    let list = Value::List(vec![text("a"), text("b"), text("c")]);
    for (helper, args) in [
        ("repeat", vec![Value::Int(100), text("a")]),
        ("replace", vec![text("a"), text("12345"), text("aaa")]),
        (
            "wrapWith",
            vec![Value::Int(1), text("_____"), text("a b c")],
        ),
        ("indent", vec![Value::Int(4), text("a\nb\nc")]),
        ("nindent", vec![Value::Int(9), text("a")]),
        ("cat", vec![text("12345"), text("67890")]),
        ("join", vec![text("_____"), list]),
        ("quote", vec![text("\0\0\0")]),
        ("squote", vec![text("'''''")]),
        ("expandenv", vec![text("$P")]),
        ("env", vec![text("P")]),
        ("b64enc", vec![text("12345678")]),
        ("b32enc", vec![text("123456")]),
    ] {
        is_limit(call_with(helper, &args, &context));
    }
    assert_eq!(
        call("repeat", &[Value::Int(i64::MAX), text("")]),
        Ok(text(""))
    );
    let unmatched = "${".repeat(25_000);
    assert_eq!(call("expandenv", &[Value::String(unmatched)]), Ok(text("")));
}

#[test]
fn collection_helpers_preflight_depth_length_and_work() {
    let mut limits = Limits::new();
    limits.max_depth = 3;
    limits.max_items = 8;
    limits.max_work = 5;
    let context = Context::new().with_limits(limits);
    is_limit(call_with("deepCopy", &[deep(4)], &context));
    is_limit(call_with("deepEqual", &[deep(4), deep(4)], &context));
    is_limit(call_with(
        "uniq",
        &[Value::List(vec![text("longish"), text("x")])],
        &context,
    ));
    is_limit(call_with(
        "without",
        &[Value::List(vec![text("a")]), text("longish")],
        &context,
    ));
    is_limit(call_with(
        "chunk",
        &[Value::Int(1), Value::List(vec![Value::Null; 5])],
        &context,
    ));
    assert!(call("until", &[Value::Int(i64::MIN)]).is_err());
    for endpoint in [i64::MAX, i64::MIN] {
        assert_eq!(
            call("seq", &[Value::Int(endpoint), Value::Int(endpoint)])
                .unwrap()
                .render(),
            endpoint.to_string()
        );
    }
}

#[test]
fn lexical_helpers_refuse_bad_input_without_echoing_it() {
    for (helper, input) in [
        ("clean", "a/b\0confidential"),
        ("urlParse", "custom://confidential:65536/"),
        ("urlParse", "custom://host/%0Aconfidential"),
        ("semver", "1.2.3-alpha+confidential+bad"),
        ("date", "confidential"),
        ("int", "confidential"),
    ] {
        let error = call(helper, &[text(input)]).unwrap_err();
        assert!(!error.to_string().contains("confidential"));
        assert!(!format!("{error:?}").contains("confidential"));
    }
    let error = call("mustRegexFind", &[text("(confidential"), text("subject")]).unwrap_err();
    assert!(!error.to_string().contains("confidential"));
    for fields in [
        [
            ("scheme", "custom"),
            ("host", "private:65536"),
            ("path", "/"),
        ],
        [
            ("scheme", "custom"),
            ("host", "private"),
            ("path", "/\nsecret"),
        ],
    ] {
        let map = Value::Map(
            fields
                .into_iter()
                .map(|(key, value)| (key.into(), text(value)))
                .collect(),
        );
        assert!(call("urlJoin", &[map]).is_err());
    }
}

#[test]
fn date_layout_fraction_width_and_regex_match_count_have_own_limits() {
    let oversized_layout = format!(".{}", "0".repeat(65));
    is_limit(call(
        "date",
        &[text(&oversized_layout), text("1970-01-01T00:00:00Z")],
    ));

    let mut limits = Limits::new();
    limits.max_depth = 1;
    limits.max_items = 4;
    let context = Context::new().with_limits(limits);
    assert!(matches!(
        call_with("regexMatch", &[text("(?:((a)))"), text("a")], &context),
        Err(Error::ResourceLimit {
            resource: "regex group depth",
            limit: 1,
            ..
        })
    ));
    assert!(matches!(
        call_with(
            "mustRegexReplaceAllLiteral",
            &[text("a"), text("z"), text("aaaaa")],
            &context
        ),
        Err(Error::ResourceLimit {
            resource: "regex matches",
            limit: 4,
            ..
        })
    ));
    is_limit(call_with("splitList", &[text(""), text("abcd")], &context));
}
