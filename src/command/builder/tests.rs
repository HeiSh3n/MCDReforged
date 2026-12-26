//! Port of `tests/test_command.py`.

use std::any::Any;
use std::collections::HashSet;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::common::{ArgValue, CommandContext, ExecuteError};
use super::exception::CommandErrorKind::{self, *};
use super::nodes::*;
use super::tools::{Requirements, SimpleCommandBuilder};
use crate::command::command_source::{CommandSource, ReplyOptions};
use crate::minecraft::rtext::{FmtArg, MessageText};

pub(crate) struct TestCommandSource;

impl fmt::Display for TestCommandSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Test")
    }
}

impl CommandSource for TestCommandSource {
    fn get_permission_level(&self) -> i32 {
        panic!("not for the tests")
    }

    fn reply_with(&self, _message: MessageText, _options: ReplyOptions) {
        panic!("not for the tests")
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

type TestCallback = Box<dyn Fn(&dyn CommandSource, &CommandContext) + Send + Sync>;

/// What the callbacks of a test case report to
#[derive(Clone, Default)]
struct Case {
    has_hit: Arc<AtomicBool>,
    result: Arc<Mutex<Option<ArgValue>>>,
}

impl Case {
    fn hit(&self) {
        self.has_hit.store(true, Ordering::Relaxed);
    }

    fn callback_hit(&self) -> TestCallback {
        let case = self.clone();
        Box::new(move |_, _| case.hit())
    }

    fn callback_dummy(&self) -> TestCallback {
        Box::new(|_, _| {})
    }

    fn set_result(&self, result: impl Into<ArgValue>) {
        *self.result.lock().unwrap() = Some(result.into());
    }

    fn set_result_from_ctx(&self, key: &'static str) -> TestCallback {
        let case = self.clone();
        Box::new(move |_, ctx| case.set_result(ctx[key].clone()))
    }

    fn set_result_to(&self, result: &'static str) -> TestCallback {
        let case = self.clone();
        Box::new(move |_, _| case.set_result(result))
    }

    fn run_command(&self, executor: &Node, command: &str) -> Result<(), ExecuteError> {
        self.has_hit.store(false, Ordering::Relaxed);
        *self.result.lock().unwrap() = None;
        for execution in executor.entry_execute(Arc::new(TestCommandSource), command)? {
            execution.invoke()?;
        }
        Ok(())
    }

    fn check_hit(&self, value: bool) {
        assert_eq!(self.has_hit.load(Ordering::Relaxed), value);
    }

    fn check_result(&self, result: impl Into<ArgValue>) {
        assert_eq!(self.result.lock().unwrap().clone(), Some(result.into()));
    }

    fn run_command_and_check_result(&self, executor: &Node, command: &str, result: impl Into<ArgValue>) {
        self.run_command(executor, command).unwrap_or_else(|e| panic!("{command:?} failed: {e}"));
        self.check_result(result);
    }

    fn run_command_and_check_hit(&self, executor: &Node, command: &str, value: bool) {
        self.run_command(executor, command).unwrap_or_else(|e| panic!("{command:?} failed: {e}"));
        self.check_hit(value);
    }

    #[track_caller]
    fn assert_raises(&self, error: CommandErrorKind, executor: &Node, command: &str) {
        match self.run_command(executor, command) {
            Err(ExecuteError::Command(e)) if e.is_a(error) => {}
            other => panic!("{command:?} should raise {error:?}, but got {other:?}"),
        }
    }

    #[track_caller]
    fn assert_raises_and_check_hit(&self, value: bool, error: CommandErrorKind, executor: &Node, command: &str) {
        self.assert_raises(error, executor, command);
        self.check_hit(value);
    }
}

fn tuple<const N: usize>(values: [ArgValue; N]) -> ArgValue {
    ArgValue::List(values.to_vec())
}

// ------------------------
//   CommandTreeTestCase
// ------------------------

#[test]
fn test_1_tree() {
    let executor =
        Literal::new("test").then(Text::new("a")).then(Number::new("b")).then(Literal::new("c")).then(Literal::new("d"));
    let children = executor.get_children();

    // Literal nodes goes first, then argument nodes
    assert_eq!(children.len(), 4);
    assert_eq!(children.iter().map(Node::type_name).collect::<Vec<_>>(), ["Literal", "Literal", "Text", "Number"]);
    assert_eq!(children[0].literals(), ["c"]);
    assert_eq!(children[1].literals(), ["d"]);
    assert_eq!(children[2].get_name(), Some("a"));
    assert_eq!(children[3].get_name(), Some("b"));
}

#[test]
fn test_2_literal() {
    let t = Case::default();
    let executor = Literal::new("test").runs(t.callback_hit());
    t.assert_raises(UnknownArgument, &executor, "awa");
    t.check_hit(false);
    t.run_command_and_check_hit(&executor, "test", true);
    t.assert_raises(UnknownArgument, &executor, "another");

    let executor = Literal::new("test")
        .then(Literal::new("ping").runs(t.callback_dummy()))
        .then(Literal::new("pong").runs(t.callback_hit()));
    t.run_command_and_check_hit(&executor, "test ping", false);
    t.run_command_and_check_hit(&executor, "test pong", true);
    t.run_command_and_check_hit(&executor, "test    pong", true);

    t.assert_raises(UnknownCommand, &executor, "test");
    t.assert_raises(UnknownArgument, &executor, "test pingpong");
    t.assert_raises(UnknownArgument, &executor, "test ping extra");

    let executor = Literal::new("test").then(Literal::of(["ping1", "ping2"]).runs(t.callback_hit()));
    t.run_command_and_check_hit(&executor, "test ping1", true);
    t.run_command_and_check_hit(&executor, "test ping2", true);

    assert!(Literal::try_of(["ab cd"]).is_err());
    assert!(Literal::try_of(["ab", "c "]).is_err());

    let executor =
        Literal::new("test").then(Literal::new("a")).then(Literal::new("a").then(Literal::new("b").runs(t.callback_hit())));
    t.run_command_and_check_hit(&executor, "test a b", true);
}

#[test]
fn test_3_int() {
    let t = Case::default();
    let executor = Literal::new("int").then(Integer::new("i").runs(t.set_result_from_ctx("i")));
    t.run_command_and_check_result(&executor, "int 10", 10);
    t.run_command_and_check_result(&executor, "int -121", -121);
    t.assert_raises(InvalidInteger, &executor, "int 1.0");
    t.assert_raises(InvalidInteger, &executor, "int xxx");
    t.assert_raises(InvalidInteger, &executor, "int 123abc");
}

#[test]
fn test_4_int_range() {
    let t = Case::default();
    let executor = Literal::new("int2").then(Integer::new("i").in_range(10, 20).runs(t.set_result_from_ctx("i")));
    t.run_command_and_check_result(&executor, "int2 10", 10);
    t.run_command_and_check_result(&executor, "int2 20", 20);
    t.assert_raises(NumberOutOfRange, &executor, "int2 9");
    t.assert_raises(NumberOutOfRange, &executor, "int2 21");
}

#[test]
fn test_5_float() {
    let t = Case::default();
    let executor = Literal::new("float").then(Float::new("f").in_range(-10, 20).runs(t.set_result_from_ctx("f")));
    t.run_command_and_check_result(&executor, "float 12.34", 12.34);
    t.run_command_and_check_result(&executor, "float -10.0", -10.0);
    t.run_command_and_check_result(&executor, "float 1e1", 1e1);
    t.run_command_and_check_result(&executor, "float -1.56e-9", -1.56e-9);
    t.run_command_and_check_result(&executor, "float .8", 0.8);
    t.assert_raises(NumberOutOfRange, &executor, "float 1.2e9");
    t.assert_raises(InvalidFloat, &executor, "float 1.2.3");
}

#[test]
fn test_6_number() {
    let t = Case::default();
    let executor = Literal::new("number").then(Number::new("n").in_range(-10, 20).runs(t.set_result_from_ctx("n")));
    t.run_command_and_check_result(&executor, "number 8", 8);
    t.run_command_and_check_result(&executor, "number 8.0", 8.0);
    t.run_command_and_check_result(&executor, "number -1.56e-9", -1.56e-9);
    t.assert_raises(NumberOutOfRange, &executor, "number 48595");
    t.assert_raises(InvalidNumber, &executor, "number xxx");
}

#[test]
fn test_7_text() {
    let t = Case::default();
    let executor = Literal::new("text").then(Text::new("t").runs(t.set_result_from_ctx("t")));
    t.run_command_and_check_result(&executor, "text awa", "awa");
    t.run_command_and_check_result(&executor, "text 123123", "123123");
    t.run_command_and_check_result(&executor, "text \"quote\"", "\"quote\"");
    t.assert_raises(UnknownCommand, &executor, "text ");
    t.assert_raises(UnknownArgument, &executor, "text awa awa");
    t.assert_raises(UnknownArgument, &executor, "text \"try to quote\"");

    let executor = Literal::new("text").then(Text::new("t").in_length_range(5, 10).runs(t.set_result_from_ctx("t")));
    t.run_command_and_check_result(&executor, "text 12345", "12345");
    t.run_command_and_check_result(&executor, "text 1234567890", "1234567890");
    t.assert_raises(TextLengthOutOfRange, &executor, "text 1234");
    t.assert_raises(TextLengthOutOfRange, &executor, "text 12345678901");
}

#[test]
fn test_8_quote_text() {
    let t = Case::default();
    let executor = Literal::new("text").then(QuotableText::new("t").runs(t.set_result_from_ctx("t")));
    t.run_command_and_check_result(&executor, "text awa", "awa");
    t.run_command_and_check_result(&executor, "text 123123", "123123");
    t.run_command_and_check_result(&executor, "text \"quote\"", "quote");
    t.run_command_and_check_result(&executor, "text \"try to quote\"", "try to quote");
    t.run_command_and_check_result(&executor, r#"text "aa\"bb\\cc""#, r#"aa"bb\cc"#);
    t.run_command_and_check_result(&executor, r#"text "\\\\\"ww""#, r#"\\"ww"#);
    t.assert_raises(UnclosedQuotedString, &executor, "text \"un quote");
    t.assert_raises(IllegalEscapesUsage, &executor, r#"text "random escaping \w""#);
    t.assert_raises(UnknownArgument, &executor, "text awa awa");
    t.assert_raises(UnknownArgument, &executor, "text \"a b c\" awa");

    let executor2 = Literal::new("text").then(QuotableText::new("t").allow_empty().runs(t.set_result_from_ctx("t")));
    t.assert_raises(EmptyText, &executor, "text \"\"");
    t.run_command_and_check_result(&executor2, "text \"\"", "");

    let executor = Literal::new("text").then(QuotableText::new("t").in_length_range(5, 10).runs(t.set_result_from_ctx("t")));
    t.run_command_and_check_result(&executor, "text \"1234567890\"", "1234567890");
    t.assert_raises(TextLengthOutOfRange, &executor, "text 12345678901");
    t.assert_raises(TextLengthOutOfRange, &executor, "text \"12345678901\"");

    // not in upstream: the text is not ascii only
    let executor = Literal::new("text").then(QuotableText::new("t").at_max_length(5).runs(t.set_result_from_ctx("t")));
    t.run_command_and_check_result(&executor, "text \"你好 世界\"", "你好 世界");
    t.assert_raises(TextLengthOutOfRange, &executor, "text 你好世界啊啊");
    match t.run_command(&executor, "text \"你\\好\"") {
        Err(ExecuteError::Command(e)) => assert_eq!((e.kind(), e.get_error_segment()), (IllegalEscapesUsage, "\"你\\好")),
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_9_greedy_text() {
    let t = Case::default();
    let executor = Literal::new("text").then(GreedyText::new("t").runs(t.set_result_from_ctx("t")));
    t.run_command_and_check_result(&executor, "text awa", "awa");
    t.run_command_and_check_result(&executor, "text 123123", "123123");
    t.run_command_and_check_result(&executor, "text abc de f", "abc de f");
    t.run_command_and_check_result(&executor, "text \"abc \"de f", "\"abc \"de f");
    t.run_command_and_check_result(&executor, r"text d(&sg^\bnSA", r"d(&sg^\bnSA");
}

#[test]
fn test_10_arg_multi() {
    let t = Case::default();
    let case = t.clone();
    let executor = Literal::new("test")
        .then(Integer::new("a").then(Float::new("b").in_range(10, 20).then(
            Text::new("t").runs(move |_, ctx| case.set_result(tuple([ctx["a"].clone(), ctx["b"].clone(), ctx["t"].clone()]))),
        )))
        .then(
            Literal::new("literal")
                .then(Number::new("n").runs(t.set_result_from_ctx("n")))
                .runs(t.callback_hit())
                .then(Literal::new("dead")),
        );
    t.run_command_and_check_result(&executor, "test 9 12.3 awa", tuple([9.into(), 12.3.into(), "awa".into()]));
    t.assert_raises(NumberOutOfRange, &executor, "test 9 58 awa");
    t.assert_raises(NumberOutOfRange, &executor, "test 81 -.01 awa");
    t.assert_raises(InvalidFloat, &executor, "test 81 --.01 awa");
    t.assert_raises(InvalidFloat, &executor, "test -5 xxx awa");
    t.assert_raises(UnknownArgument, &executor, "test -5 20 xxx yyy");
    t.assert_raises(InvalidInteger, &executor, "test not_literal"); // literal node all fails, try integer node

    t.run_command_and_check_hit(&executor, "test literal", true);
    t.run_command_and_check_result(&executor, "test literal 100", 100);
    t.assert_raises(InvalidNumber, &executor, "test literal 100x");
    t.assert_raises(UnknownArgument, &executor, "test literal 100 x");

    t.assert_raises(UnknownCommand, &executor, "test literal dead");
}

#[test]
fn test_11_permission() {
    let t = Case::default();
    let assert_requirement_not_met_message = |root: &Node, command: &str, message: &str| match t.run_command(root, command) {
        Err(ExecuteError::Command(e)) if e.is_a(RequirementNotMet) => {
            assert_eq!(e.get_error_data(), [FmtArg::Str(message.to_string())]);
            assert!(e.has_custom_reason());
        }
        other => panic!("RequirementNotMet doesn't raise: {other:?}"),
    };

    let executor = Literal::new("permission")
        .then(Literal::new("cannot").requires(|_, _| false).runs(t.callback_hit()))
        .then(Literal::new("pass").requires(|_, _| true).runs(t.callback_hit()).then(Literal::new("fail").requires(|_, _| false)))
        .then(Literal::new("fail").requires_with(|_, _| false, |_, _| "FAIL MESSAGE").runs(t.callback_hit()));
    t.run_command_and_check_hit(&executor, "permission pass", true);
    t.assert_raises(RequirementNotMet, &executor, "permission cannot");
    t.assert_raises(RequirementNotMet, &executor, "permission fail");
    t.assert_raises(RequirementNotMet, &executor, "permission pass fail");
    assert_requirement_not_met_message(&executor, "permission fail", "FAIL MESSAGE");
    match t.run_command(&executor, "permission cannot") {
        Err(ExecuteError::Command(e)) => {
            assert!(!e.has_custom_reason() && e.to_string() == "Requirement not met: permission cannot<--")
        }
        other => panic!("{other:?}"),
    }

    // chained requires
    let flags = Arc::new((AtomicBool::new(true), AtomicBool::new(true)));
    let (flags_1, flags_2) = (flags.clone(), flags.clone());
    let executor = Literal::new("permission")
        .requires_with(move |_, _| flags_1.0.load(Ordering::Relaxed), |_, _| "err1")
        .requires_with(move |_, _| flags_2.1.load(Ordering::Relaxed), |_, _| "err2")
        .runs(t.callback_hit());
    let set_flags = |flag_1: bool, flag_2: bool| {
        flags.0.store(flag_1, Ordering::Relaxed);
        flags.1.store(flag_2, Ordering::Relaxed);
    };
    set_flags(true, true);
    t.run_command_and_check_hit(&executor, "permission", true);
    set_flags(false, true);
    assert_requirement_not_met_message(&executor, "permission", "err1");
    set_flags(true, false);
    assert_requirement_not_met_message(&executor, "permission", "err2");
    set_flags(false, false);
    assert_requirement_not_met_message(&executor, "permission", "err1");
}

#[test]
fn test_12_redirect() {
    let t = Case::default();
    let allow = Arc::new((AtomicBool::new(true), AtomicBool::new(true))); // (allow_tp, allow_teleport)
    let (allow_1, allow_2) = (allow.clone(), allow.clone());

    let executor1 = Literal::new("tp")
        .requires(move |_, _| allow_1.0.load(Ordering::Relaxed))
        .then(Literal::new("here").then(Literal::new("there").runs(t.callback_hit())));
    let executor2 = Literal::new("teleport").requires(move |_, _| allow_2.1.load(Ordering::Relaxed)).redirects(executor1.clone());
    t.run_command_and_check_hit(&executor1, "tp here there", true);
    t.run_command_and_check_hit(&executor2, "teleport here there", true);
    t.assert_raises(UnknownCommand, &executor2, "teleport here");

    allow.1.store(false, Ordering::Relaxed);
    t.run_command_and_check_hit(&executor1, "tp here there", true);
    t.assert_raises(RequirementNotMet, &executor2, "teleport here there");

    allow.0.store(false, Ordering::Relaxed);
    allow.1.store(true, Ordering::Relaxed);
    t.assert_raises(RequirementNotMet, &executor1, "tp here there");
    t.run_command_and_check_hit(&executor2, "teleport here there", true);

    allow.1.store(false, Ordering::Relaxed);
    t.assert_raises(RequirementNotMet, &executor1, "tp here there");
    t.assert_raises(RequirementNotMet, &executor2, "teleport here there");

    // not in upstream: the illegal operations
    assert!(executor2.clone().try_then(Literal::new("x")).is_err());
    assert!(executor1.clone().try_redirects(executor2.clone()).is_err());
}

#[test]
fn test_13_error_listener() {
    let t = Case::default();
    let hit = |case: &Case| {
        let case = case.clone();
        move |_: &dyn CommandSource, _: &super::exception::CommandError, _: &CommandContext| case.hit()
    };
    let executor = Literal::new("error")
        .then(Literal::new("ping").on_error(UnknownCommand, |_, e, _| assert_eq!(e.kind(), UnknownCommand), false).on_error(
            UnknownArgument,
            |_, e, _| assert_eq!(e.kind(), UnknownArgument),
            false,
        ))
        .then(Literal::new("text").then(QuotableText::new("t").in_length_range(5, 10)).on_child_error(
            IllegalEscapesUsage,
            hit(&t),
            false,
        ))
        .then(Integer::new("w").on_error(InvalidInteger, hit(&t), false))
        .on_error(UnknownCommand, hit(&t), false)
        .on_child_error(TextLengthOutOfRange, hit(&t), false);
    t.assert_raises(UnknownCommand, &executor, "error ping");
    t.assert_raises(UnknownArgument, &executor, "error ping awa");
    t.assert_raises_and_check_hit(true, UnknownCommand, &executor, "error");
    t.assert_raises_and_check_hit(true, UnknownCommand, &executor, "error");
    t.assert_raises_and_check_hit(true, InvalidInteger, &executor, "error 10x");
    t.assert_raises_and_check_hit(true, CommandError, &executor, "error 10x"); // using parent error class

    t.assert_raises_and_check_hit(false, UnknownCommand, &executor, "error text");
    t.assert_raises_and_check_hit(true, TextLengthOutOfRange, &executor, "error text abc");
    t.assert_raises_and_check_hit(true, IllegalEscapesUsage, &executor, r#"error text "ab\c""#);
    t.assert_raises_and_check_hit(false, UnclosedQuotedString, &executor, "error text \"abc");

    // not in upstream: the handled flag, and a handler for a parent error type
    let executor = Literal::new("handled").on_error(CommandError, |_, _, _| {}, true);
    match t.run_command(&executor, "handled x") {
        Err(ExecuteError::Command(e)) => assert!(e.is_handled() && e.kind() == UnknownArgument),
        other => panic!("{other:?}"),
    }
}

#[test]
fn test_14_error_listener_only_1_catch() {
    // https://github.com/MCDReforged/MCDReforged/issues/109
    let t = Case::default();
    let counter = Arc::new(AtomicUsize::new(0));
    let (counter_1, counter_2) = (counter.clone(), counter.clone());
    let executor = Literal::new("test")
        .runs(|_, _| {})
        .on_error(UnknownArgument, move |_, _, _| _ = counter_1.fetch_add(1, Ordering::Relaxed), false)
        .on_child_error(UnknownArgument, move |_, _, _| _ = counter_2.fetch_add(1, Ordering::Relaxed), false);

    t.assert_raises(UnknownArgument, &executor, "test bang");
    assert_eq!(counter.load(Ordering::Relaxed), 1);

    let executor = executor.then(Literal::new("next").runs(|_, _| {}));
    counter.store(0, Ordering::Relaxed);
    t.assert_raises(UnknownArgument, &executor, "test bang");
    assert_eq!(counter.load(Ordering::Relaxed), 1);
}

/// Upstream tests the callbacks with 0 to 3 parameters here. A rust callback always has 2 of them, and what is left is how it fails
#[test]
fn test_15_callback() {
    let t = Case::default();
    let case = t.clone();
    let ok = Literal::new("test").runs(move |_, _| -> Result<(), String> {
        case.hit();
        Ok(())
    });
    t.run_command_and_check_hit(&ok, "test", true);

    let failing = Literal::new("test").then(Text::new("arg").runs(|_, _| Err::<(), _>("bang")));
    match t.run_command(&failing, "test value") {
        Err(ExecuteError::Callback(e)) => {
            assert_eq!((e.error.to_string().as_str(), e.action), ("bang", "command callback"));
            assert_eq!(e.context.get_str("arg"), Some("value"));
            assert_eq!(e.context.node_path().iter().map(Node::to_string).collect::<Vec<_>>(), ["Literal 'test'", "Text <arg>"]);
        }
        other => panic!("Expected CallbackError but got {other:?}"),
    }
    t.check_hit(false);

    let failing = Literal::new("test").requires(|_, _| Err::<bool, _>("bang"));
    assert!(matches!(t.run_command(&failing, "test"), Err(ExecuteError::Callback(e)) if e.action == "requirements check"));
}

#[test]
fn test_16_boolean() {
    let t = Case::default();
    let root = Literal::new("test").then(Boolean::new("bl").runs(t.set_result_from_ctx("bl")));
    t.run_command_and_check_result(&root, "test true", true);
    t.run_command_and_check_result(&root, "test tRue", true);
    t.run_command_and_check_result(&root, "test FALSE", false);
    t.assert_raises(InvalidBoolean, &root, "test T");
}

#[test]
fn test_17_enumeration() {
    let t = Case::default();
    let efg = ArgValue::object(());
    let my_enum = [("a", ArgValue::Int(1)), ("bb", ArgValue::Int(2)), ("c", ArgValue::from("c")), ("efg", efg.clone())];

    let case = t.clone();
    let node = Enumeration::new("e", "MyEnum", my_enum.clone());
    let root = Literal::new("test").then(node.runs(move |_, ctx| {
        case.set_result(ctx["e"].clone());
        case.hit();
    }));
    t.run_command_and_check_result(&root, "test a", 1);
    t.run_command_and_check_result(&root, "test efg", efg);
    t.assert_raises(InvalidEnumeration, &root, "test nope");
    t.assert_raises(InvalidEnumeration, &root, "test A");

    let suggestions = root.entry_generate_suggestions(Arc::new(TestCommandSource), "test ").unwrap();
    assert_eq!(suggestions.len(), my_enum.len());
    for suggestion in suggestions.iter() {
        t.run_command_and_check_hit(&root, &format!("test {}", suggestion.suggest_input()), true);
    }
    assert_eq!(root.get_children()[0].to_string(), "Enumeration <e> (MyEnum)");
}

#[test]
fn test_17_counting_literal() {
    let t = Case::default();
    let case = t.clone();
    let get = |ctx: &CommandContext, key: &str| ctx.get(key).cloned().unwrap_or(ArgValue::None);
    let root = Literal::new("test").runs(move |_, ctx| case.set_result(tuple([get(ctx, "foo"), get(ctx, "bar")])));
    let root = root.clone().then(CountingLiteral::new("ping", "foo").redirects(root.clone()));
    let root = root.clone().then(CountingLiteral::new("pong", "bar").redirects(root.clone()));

    t.run_command_and_check_result(&root, "test", tuple([ArgValue::None, ArgValue::None]));
    t.run_command_and_check_result(&root, "test ping", tuple([1.into(), ArgValue::None]));
    t.run_command_and_check_result(&root, "test ping pong ping", tuple([2.into(), 1.into()]));
    t.run_command_and_check_result(&root, "test pong pong pong", tuple([ArgValue::None, 3.into()]));
    assert_eq!(root.get_children()[0].to_string(), "CountingLiteral 'ping' <foo>");
}

#[test]
fn test_18_precondition() {
    let t = Case::default();
    let whitelist: Arc<Mutex<HashSet<&str>>> = Arc::default();
    let (whitelist_a, whitelist_b) = (whitelist.clone(), whitelist.clone());

    let root = Literal::new("a")
        .precondition(move |_, _| whitelist_a.lock().unwrap().contains("a"))
        .then(Text::new("b").precondition(move |_, _| whitelist_b.lock().unwrap().contains("b")).runs(t.callback_hit()));

    // Notes: precondition has no effect on root node for now
    t.assert_raises(UnknownCommand, &root, "a");
    t.assert_raises(UnknownArgument, &root, "a b");

    whitelist.lock().unwrap().insert("b");
    t.assert_raises(UnknownCommand, &root, "a");
    t.run_command_and_check_hit(&root, "a b", true);
}

// --------------------------------
//   Not in upstream: suggestions
// --------------------------------

#[test]
fn suggestions() {
    let source = || -> Arc<dyn CommandSource> { Arc::new(TestCommandSource) };
    let root = Literal::new("!!plg")
        .then(
            Literal::new("load")
                .then(QuotableText::new("file_name").suggests(|_, _| vec!["a.py".to_string(), "b c.py".to_string()])),
        )
        .then(Literal::new("list"))
        .then(Literal::new("secret").requires(|_, _| false).then(Literal::new("x")))
        .then(Integer::new("count").metavar("n").then(Boolean::new("flag")));
    let suggest = |command: &str| {
        let suggestions = root.entry_generate_suggestions(source(), command).unwrap();
        let mut commands: Vec<String> = suggestions.iter().map(|suggestion| suggestion.command()).collect();
        commands.sort();
        (commands, suggestions.complete_hint)
    };
    let commands = |items: &[&str]| items.iter().map(|item| item.to_string()).collect::<Vec<_>>();

    assert_eq!(suggest("!!p"), (commands(&["!!plg"]), None));
    assert_eq!(suggest("!!plg"), (commands(&["!!plg"]), None));
    assert_eq!(suggest("!!plg "), (commands(&["!!plg list", "!!plg load", "!!plg secret"]), Some("<n>".to_string())));
    assert_eq!(suggest("!!plg l"), (commands(&["!!plg list", "!!plg load", "!!plg secret"]), None));
    assert_eq!(
        suggest("!!plg load "),
        (commands(&["!!plg load \"b c.py\"", "!!plg load a.py"]), Some("<file_name>".to_string()))
    );
    assert_eq!(suggest("!!plg load \"a"), (commands(&["!!plg load \"a.py\"", "!!plg load \"b c.py\""]), None));
    assert_eq!(suggest("!!plg secret "), (commands(&[]), None));
    // the literal nodes that do not match are suggested as well, like upstream does. Who shows the suggestions filters them
    assert_eq!(suggest("!!plg 3"), (commands(&["!!plg list", "!!plg load", "!!plg secret"]), None));
    assert_eq!(
        suggest("!!plg 3 "),
        (commands(&["!!plg 3 false", "!!plg 3 true", "!!plg list", "!!plg load", "!!plg secret"]), Some("<flag>".to_string()))
    );
    assert_eq!(suggest("nope"), (commands(&["!!plg"]), None));

    let mut lines = Vec::new();
    root.print_tree(|line| lines.push(line.to_string()));
    assert_eq!(
        lines,
        [
            "Literal '!!plg'",
            "├── Literal 'load'",
            "│   └── QuotableText <file_name>",
            "├── Literal 'list'",
            "├── Literal 'secret'",
            "│   └── Literal 'x'",
            "└── Integer <count>",
            "    └── Boolean <flag>",
        ]
    );
    let accumulating = Literal::new("sum").then(Integer::new("n").accumulate().in_range(0, 9));
    let accumulating = accumulating.clone().then(Literal::new("more").redirects(accumulating.clone()));
    assert_eq!(accumulating.get_children()[1].to_string(), "Integer <n> within [0, 9]");
}

#[test]
fn accumulate() {
    let t = Case::default();
    let root = Literal::new("sum");
    let number = Integer::new("n").accumulate().runs(t.set_result_from_ctx("n"));
    let root = root.clone().then(number.then(Literal::new("and").redirects(root.clone())));
    t.run_command_and_check_result(&root, "sum 1", tuple([1.into()]));
    t.run_command_and_check_result(&root, "sum 1 and 2 and 3", tuple([1.into(), 2.into(), 3.into()]));
}

// --------------------------------
//   SimpleCommandBuilderTestCase
// --------------------------------

#[test]
fn builder_1_basic() {
    let t = Case::default();
    let mut builder = SimpleCommandBuilder::new();
    builder.command("foo bar", t.callback_hit());
    let nodes = builder.build().unwrap();

    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].get_children().len(), 1);
    let child = &nodes[0].get_children()[0];
    assert!(child.is_literal());
    assert_eq!(child.literals(), ["bar"]);
    t.run_command_and_check_hit(&nodes[0], "foo bar", true);
}

#[test]
fn builder_2_node_order() {
    let mut builder = SimpleCommandBuilder::new();
    builder.command("a z", |_, _| {});
    builder.command("b b", |_, _| {});
    builder.command("c y", |_, _| {});
    let nodes = builder.build().unwrap();

    assert_eq!(nodes.len(), 3);
    assert!(nodes.iter().all(Node::is_literal));
    assert_eq!(nodes.iter().map(|node| node.literals()[0].as_str()).collect::<Vec<_>>(), ["a", "b", "c"]);
}

#[test]
fn builder_3_node_merge() {
    let mut builder = SimpleCommandBuilder::new();
    builder.command("foo bar", |_, _| {});
    builder.command("foo rab", |_, _| {});
    builder.command("oof bar", |_, _| {});
    builder.command("oof bar www", |_, _| {});
    let nodes = builder.build().unwrap();

    assert_eq!(nodes.len(), 2);
    assert_eq!(nodes[1].get_children().len(), 1);
}

#[test]
fn builder_4_defined_arg() {
    let cnt = Arc::new(AtomicUsize::new(0));
    let mut builder = SimpleCommandBuilder::new();
    builder.command("test another <arg>", |_, _| {});
    builder.command("test <word>", |_, _| {});
    builder.command("test <arg>", |_, _| {});
    let counter = cnt.clone();
    builder.arg("word", move |n| {
        assert_eq!(n, "word");
        counter.fetch_add(1, Ordering::Relaxed);
        Text::new(n)
    });
    let counter = cnt.clone();
    builder.arg("arg", move |n| {
        assert_eq!(n, "arg");
        counter.fetch_add(1, Ordering::Relaxed);
        Number::new(n)
    });
    let nodes = builder.build().unwrap();

    assert_eq!(cnt.load(Ordering::Relaxed), 3); // <word>*1, <arg>*2, 1 + 2 = 3
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].get_children().len(), 3);
    assert_eq!(nodes[0].get_children()[1].get_name(), Some("word"));
    assert_eq!(nodes[0].get_children()[2].get_name(), Some("arg"));
}

#[test]
fn builder_5_undefined_arg() {
    let mut builder = SimpleCommandBuilder::new();
    builder.command("test <arg>", |_, _| {});
    assert_eq!(builder.build().unwrap_err().to_string(), "Undefined arg <arg>");
}

#[test]
fn builder_6_defined_literal() {
    let mut builder = SimpleCommandBuilder::new();
    builder.command("test l1", |_, _| {});
    builder.command("test l1 l2", |_, _| {});
    builder.command("abc test", |_, _| {});

    let node: Node = Literal::new("test").into();
    let shared = node.clone();
    builder.literal_with("test", move |_| shared.clone());

    let nodes = builder.build().unwrap();

    assert_eq!(nodes.len(), 2);
    assert_eq!(node, nodes[0]);
    assert_eq!(nodes[1].get_children().len(), 1);
    assert_eq!(node, nodes[1].get_children()[0]);
}

#[test]
fn builder_6_undefined_literal() {
    let mut builder = SimpleCommandBuilder::new();
    builder.command("a a", |_, _| {});

    let nodes = builder.build().unwrap();

    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].get_children().len(), 1);
    assert_ne!(nodes[0], nodes[0].get_children()[0]);
}

#[test]
fn builder_7_node_def_using() {
    for i in 0..2 {
        let t = Case::default();
        let mut builder = SimpleCommandBuilder::new();
        builder.command("a <b>", |_, _| {});

        let mut def = builder.arg("b", Integer::new);
        if i == 1 {
            def = builder.literal("a");
        }
        let case = t.clone();
        def.requires(|_, _| false);
        def.on_error(RequirementNotMet, move |_, _, _| case.hit(), false);

        let nodes = builder.build().unwrap();
        assert_eq!(nodes.len(), 1);
        t.assert_raises(RequirementNotMet, &nodes[0], "a 1");
        t.check_hit(true);
    }
}

#[test]
fn builder_8_node_def_process_amount() {
    let cnt = Arc::new(AtomicUsize::new(0));
    let counter = cnt.clone();

    let mut builder = SimpleCommandBuilder::new();
    builder.command("a <arg>", |_, _| {});
    builder.command("b <arg>", |_, _| {});
    builder.command("c <arg> <arg>", |_, _| {});
    builder.arg("arg", Integer::new).post_process(move |_| _ = counter.fetch_add(1, Ordering::Relaxed));

    builder.build().unwrap();
    assert_eq!(cnt.load(Ordering::Relaxed), 4);
    // the build result is cached
    builder.build().unwrap();
    assert_eq!(cnt.load(Ordering::Relaxed), 4);
    builder.build_with(false).unwrap();
    assert_eq!(cnt.load(Ordering::Relaxed), 8);
}

/// Upstream uses `builder.command()` as a decorator here, which is the same as calling it with the callback
#[test]
fn builder_9_command_method_as_decorator() {
    let t = Case::default();
    let mut builder = SimpleCommandBuilder::new();
    builder.command("foo a", t.set_result_to("foobar_a"));
    builder.command("foo b", t.set_result_to("foobar_bc"));
    builder.command("foo c <arg>", t.set_result_to("foobar_bc"));
    builder.arg("arg", Integer::new);
    let nodes = builder.build().unwrap();
    assert_eq!(nodes.len(), 1);

    t.run_command_and_check_result(&nodes[0], "foo a", "foobar_a");
    t.run_command_and_check_result(&nodes[0], "foo b", "foobar_bc");
    t.run_command_and_check_result(&nodes[0], "foo c 123", "foobar_bc");
}

// ------------------------
//   CommandToolsTestCase
// ------------------------

#[test]
fn tools_1_requirements() {
    let t = Case::default();
    let mut builder = SimpleCommandBuilder::new();
    builder.command("r a test", t.callback_hit());
    builder.command("r b <arg> test", t.callback_hit());
    builder.arg("arg", Integer::new);
    builder.literal("test").requires(Requirements::argument_exists("arg"));

    let nodes = builder.build().unwrap();
    assert_eq!(nodes.len(), 1);
    t.assert_raises(RequirementNotMet, &nodes[0], "r a test");
    t.check_hit(false);
    t.run_command_and_check_hit(&nodes[0], "r b 123 test", true);
}
