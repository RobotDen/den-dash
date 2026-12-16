//! CEL expressions for `when` conditions and rule matches (D43), held to a cost limit.
//!
//! Packs are data, but a condition or a rule match is a small expression: `settings.show_date`,
//! `calendar.events.exists(e, e.all_day)`, `event.kind == "presence" && event.person == "ada"`.
//! They are [CEL](https://github.com/google/cel-spec): an existing expression language with no
//! I/O, no user-defined functions and no unbounded loops. Every expression here is also held to
//! limits, so a hostile one is refused instead of stalling or crashing the portal:
//!
//! - **Before parsing**, the source is capped in length, bracket nesting and total brackets, runs
//!   of unary operators and conditional (`?:`) chains, counted everywhere (strings included, and
//!   comments refused) so no quoting can hide them. The parser recurses on those, and running out of stack aborts
//!   the process rather than returning an error.
//! - **Parsing** runs on a thread of its own with a large stack, and the parsed expression's depth
//!   is capped, so evaluation recursion stays small on any thread.
//! - **Evaluating** counts every comprehension iteration (`all`, `exists`, `map`, `filter`)
//!   against [`MAX_ITERATIONS`], and stops at a deadline the caller sets, so one card's conditions
//!   share one time budget.
//!
//! Names an expression may use are checked when it is parsed: the roots its caller allows, plus
//! the variables its own comprehensions bind; and so are the functions it calls.

use cel::common::ast::{EntryExpr, Expr as Ast, IdedExpr};
use serde_json::Value as Json;
use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

/// The longest expression, in bytes.
pub const MAX_SOURCE_BYTES: usize = 1000;
/// How deeply brackets (`(`, `[`, `{`) may nest.
pub const MAX_NESTING: usize = 8;
/// How many opening brackets one expression may have in all. Brackets are counted everywhere,
/// strings included, so closing brackets inside a string could make nesting look shallower than
/// it is; this total bounds the real nesting whatever the strings hold.
pub const MAX_BRACKETS: usize = 12;
/// The longest run of unary operators (`!`, `-`).
pub const MAX_UNARY_RUN: usize = 4;
/// The most conditional (`?:`) operators in one expression.
pub const MAX_CONDITIONALS: usize = 8;
/// How deep the parsed expression may be.
pub const MAX_DEPTH: usize = 64;
/// The most comprehension iterations one evaluation may run, nested ones included.
pub const MAX_ITERATIONS: u64 = 10_000;
/// The stack the parser runs on. The parser recurses deeply even on short input, so it gets a
/// generous stack of its own; parsing happens when a pack loads, not per request.
const PARSE_STACK_BYTES: usize = 64 * 1024 * 1024;

static ENV: LazyLock<Arc<cel::Env>> = LazyLock::new(|| {
    let mut env = cel::Env::stdlib();
    env.set_options(cel::RuntimeOptions::default().with_max_iterations(MAX_ITERATIONS));
    Arc::new(env)
});

/// A parsed and checked CEL expression.
#[derive(Clone)]
pub struct Expr {
    source: String,
    program: Arc<cel::Program>,
}

impl std::fmt::Debug for Expr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Expr").field(&self.source).finish()
    }
}

/// Values for an expression's variables, converted once and shared by every evaluation that uses
/// them (CEL values are reference-counted, so adding one to a context is cheap).
#[derive(Clone, Default)]
pub struct Vars(Vec<(String, cel::Value)>);

impl Vars {
    /// Every key of a JSON object becomes a variable.
    pub fn from_object(object: &Json) -> Self {
        let mut v = Vars::default();
        if let Json::Object(map) = object {
            for (k, val) in map {
                v.set(k, val);
            }
        }
        v
    }

    /// Set (or replace) one variable.
    pub fn set(&mut self, name: &str, value: &Json) {
        let value = cel::to_value(value).unwrap_or(cel::Value::Null);
        match self.0.iter_mut().find(|(k, _)| k == name) {
            Some(slot) => slot.1 = value,
            None => self.0.push((name.to_string(), value)),
        }
    }
}

/// When the evaluations sharing it must stop: once the thread that made it has spent `budget` of
/// CPU time from then on. CPU time, not time on the clock: the budget bounds the work the
/// expressions do, so a machine that stalls the thread (a busy little computer, a crowded CI
/// runner) doesn't use it up. A card's conditions once came back false that way, and the card
/// lost its list. Only for the thread that made it (each card renders on one), and every
/// evaluation is synchronous.
#[derive(Clone, Copy, Debug)]
pub struct Deadline(Duration);

impl Deadline {
    pub fn after(budget: Duration) -> Self {
        Deadline(thread_time().saturating_add(budget))
    }

    /// Whether the budget is spent.
    pub fn passed(&self) -> bool {
        thread_time() >= self.0
    }
}

/// The CPU time this thread has used. Linux, where Den Dash ships, has a clock for it; elsewhere
/// the time since the first call stands in.
fn thread_time() -> Duration {
    #[cfg(target_os = "linux")]
    {
        let t = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
        Duration::new(
            u64::try_from(t.tv_sec).unwrap_or(0),
            u32::try_from(t.tv_nsec).unwrap_or(0),
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        static START: LazyLock<std::time::Instant> = LazyLock::new(std::time::Instant::now);
        START.elapsed()
    }
}

impl Expr {
    /// Parse and check `source`. Only the names in `roots` (and variables the expression's own
    /// comprehensions bind) may be used.
    pub fn parse(source: &str, roots: &[&str]) -> Result<Self, String> {
        precheck(source)?;
        let src = source.to_string();
        let roots: Vec<String> = roots.iter().map(|r| r.to_string()).collect();
        let parsed = std::thread::Builder::new()
            .name("cel-parse".into())
            .stack_size(PARSE_STACK_BYTES)
            .spawn(move || -> Result<cel::Program, String> {
                let program = ENV.compile(&src).map_err(|e| first_line(&e.to_string()))?;
                let mut bound = BTreeSet::new();
                let depth = walk(program.expression(), 1, &mut bound);
                if depth > MAX_DEPTH {
                    return Err(format!("too deeply nested (more than {MAX_DEPTH} levels)"));
                }
                for name in program.references().variables() {
                    if !roots.iter().any(|r| r == name) && !bound.contains(name) {
                        return Err(format!("unknown name {name:?}"));
                    }
                }
                // Operators are named with symbols (`_&&_`, `@in`); a function named like an
                // identifier must be one the standard library has, or it would only fail later,
                // when evaluated, and quietly count as false.
                for f in program.references().functions() {
                    let identifier = f
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
                    if identifier && ENV.function(f).is_none() {
                        return Err(format!("unknown function {f:?}"));
                    }
                }
                Ok(program)
            })
            .map_err(|e| format!("could not start the parser: {e}"))?
            .join()
            .map_err(|_| "the expression could not be parsed".to_string())??;
        Ok(Expr {
            source: source.to_string(),
            program: Arc::new(parsed),
        })
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    /// Whether the expression reads the variable `name`.
    pub fn uses(&self, name: &str) -> bool {
        self.program.references().has_variable(name)
    }

    /// Evaluate with `vars`, stopping at `deadline`.
    pub fn eval(&self, vars: &Vars, deadline: Deadline) -> Result<cel::Value, String> {
        if deadline.passed() {
            return Err("out of time".into());
        }
        let stop = move || deadline.passed();
        let mut ctx = cel::Context::with_env(ENV.clone());
        for (k, v) in &vars.0 {
            ctx.add_variable_from_value(k.clone(), v.clone());
        }
        ctx.set_interrupt(&stop);
        self.program.execute(&ctx).map_err(|e| e.to_string())
    }

    /// A rule match (scene rules, D34; ledger rules, D16): true or false, and anything else, an
    /// error included, is an error.
    pub fn matches(&self, vars: &Vars, deadline: Deadline) -> Result<bool, String> {
        match self.eval(vars, deadline)? {
            cel::Value::Bool(b) => Ok(b),
            other => Err(format!(
                "a rule must give true or false, not {}",
                type_name(&other)
            )),
        }
    }

    /// A `when` condition: true when the value is `true`, or, for a value that isn't a boolean,
    /// when it is set, non-zero and non-empty. A missing value, an error or running out of budget
    /// counts as false, so a card leaves the widget out rather than failing.
    pub fn holds(&self, vars: &Vars, deadline: Deadline) -> bool {
        match self.eval(vars, deadline) {
            Ok(v) => truthy(&v),
            Err(_) => false,
        }
    }
}

fn truthy(v: &cel::Value) -> bool {
    match v {
        cel::Value::Bool(b) => *b,
        cel::Value::Null => false,
        cel::Value::Int(i) => *i != 0,
        cel::Value::UInt(u) => *u != 0,
        cel::Value::Float(f) => *f != 0.0,
        cel::Value::String(s) => !s.is_empty(),
        cel::Value::Bytes(b) => !b.is_empty(),
        cel::Value::List(l) => !l.is_empty(),
        cel::Value::Map(m) => !m.map.is_empty(),
        _ => true,
    }
}

fn type_name(v: &cel::Value) -> &'static str {
    match v {
        cel::Value::Null => "null",
        cel::Value::Int(_) | cel::Value::UInt(_) | cel::Value::Float(_) => "a number",
        cel::Value::String(_) => "text",
        cel::Value::List(_) => "a list",
        cel::Value::Map(_) => "a map",
        _ => "another value",
    }
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or(s).chars().take(200).collect()
}

/// Refuse what would make the parser recurse deeply, before it runs.
///
/// This doesn't tokenize: it counts brackets, `?` and unary operators everywhere, string
/// literals included, so no quoting (raw strings, escapes) can hide code from it. Text in a
/// string can only make it count more, never less, except closing brackets, which is why the
/// total of opening brackets is capped too. Comments are refused: one between unary operators
/// would break the run this counts.
fn precheck(src: &str) -> Result<(), String> {
    if src.len() > MAX_SOURCE_BYTES {
        return Err(format!("longer than {MAX_SOURCE_BYTES} bytes"));
    }
    if src.contains("//") {
        return Err("comments (//) are not allowed".into());
    }
    let (mut depth, mut max_depth, mut opened, mut unary, mut max_unary, mut conditionals) =
        (0usize, 0, 0, 0, 0, 0);
    let mut chars = src.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '(' | '[' | '{' => {
                depth += 1;
                opened += 1;
                max_depth = max_depth.max(depth);
                unary = 0;
            }
            ')' | ']' | '}' => {
                depth = depth.saturating_sub(1);
                unary = 0;
            }
            '!' if chars.peek() != Some(&'=') => {
                unary += 1;
                max_unary = max_unary.max(unary);
            }
            '-' => {
                unary += 1;
                max_unary = max_unary.max(unary);
            }
            '?' => {
                conditionals += 1;
                unary = 0;
            }
            c if c.is_whitespace() => {}
            _ => unary = 0,
        }
    }
    if max_depth > MAX_NESTING {
        return Err(format!("brackets nest more than {MAX_NESTING} deep"));
    }
    if opened > MAX_BRACKETS {
        return Err(format!("more than {MAX_BRACKETS} brackets"));
    }
    if max_unary > MAX_UNARY_RUN {
        return Err(format!(
            "more than {MAX_UNARY_RUN} unary operators in a row"
        ));
    }
    if conditionals > MAX_CONDITIONALS {
        return Err(format!(
            "more than {MAX_CONDITIONALS} conditional (?:) operators"
        ));
    }
    Ok(())
}

/// The depth of an expression, collecting the variables its comprehensions bind.
fn walk(e: &IdedExpr, depth: usize, bound: &mut BTreeSet<String>) -> usize {
    if depth > MAX_DEPTH {
        return depth;
    }
    let d = depth + 1;
    let deepest = |es: &mut dyn Iterator<Item = &IdedExpr>, bound: &mut BTreeSet<String>| {
        es.map(|x| walk(x, d, bound)).max().unwrap_or(depth)
    };
    match &e.expr {
        Ast::Call(c) => {
            let mut all = c.target.iter().map(|b| b.as_ref()).chain(c.args.iter());
            deepest(&mut all, bound)
        }
        Ast::Comprehension(c) => {
            bound.insert(c.iter_var.clone());
            if let Some(v) = &c.iter_var2 {
                bound.insert(v.clone());
            }
            bound.insert(c.accu_var.clone());
            let mut all = [
                &c.iter_range,
                &c.accu_init,
                &c.loop_cond,
                &c.loop_step,
                &c.result,
            ]
            .into_iter();
            deepest(&mut all, bound)
        }
        Ast::List(l) => deepest(&mut l.elements.iter(), bound),
        Ast::Map(m) => {
            let mut all = m.entries.iter().flat_map(|en| match &en.expr {
                EntryExpr::MapEntry(me) => vec![&me.key, &me.value],
                EntryExpr::StructField(sf) => vec![&sf.value],
            });
            deepest(&mut all, bound)
        }
        Ast::Struct(s) => {
            let mut all = s.entries.iter().flat_map(|en| match &en.expr {
                EntryExpr::MapEntry(me) => vec![&me.key, &me.value],
                EntryExpr::StructField(sf) => vec![&sf.value],
            });
            deepest(&mut all, bound)
        }
        Ast::Select(s) => walk(&s.operand, d, bound),
        _ => depth,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Instant;

    const ROOTS: &[&str] = &["settings", "event", "calendar", "list"];

    fn vars(v: Json) -> Vars {
        Vars::from_object(&v)
    }

    fn soon() -> Deadline {
        Deadline::after(Duration::from_secs(2))
    }

    #[test]
    fn conditions_and_rules_evaluate() {
        let v = vars(json!({
            "settings": { "show_date": true, "hour_cycle": "12h", "max": 3 },
            "event": { "kind": "presence", "person": "ada", "at_home": true },
            "calendar": { "events": [ { "title": "Swim", "all_day": false }, { "title": "Trip", "all_day": true } ] },
        }));
        let t = |s: &str| Expr::parse(s, ROOTS).unwrap().holds(&v, soon());
        assert!(t("settings.show_date"));
        assert!(t("settings.hour_cycle == \"12h\""));
        assert!(t("settings.max > 2 && size(calendar.events) == 2"));
        assert!(t("calendar.events.exists(e, e.all_day)"));
        assert!(!t("calendar.events.all(e, e.all_day)"));
        assert!(!t("settings.missing"), "a missing value is false");
        assert!(t("!has(settings.missing)"));
        assert!(t("settings.hour_cycle"), "non-empty text counts as set");
        // The standard library the docs list.
        assert!(t(
            "settings.hour_cycle.contains(\"2\") && settings.hour_cycle.startsWith(\"12\") && settings.hour_cycle.endsWith(\"h\")"
        ));
        assert!(t("calendar.events.exists_one(e, e.all_day)"));
        assert!(t("size(calendar.events.filter(e, !e.all_day)) == 1"));
        assert!(t("settings.max > 2 ? true : false"));
        let rule = Expr::parse(
            "event.kind == \"presence\" && event.person == \"ada\" && event.at_home",
            ROOTS,
        )
        .unwrap();
        assert_eq!(rule.matches(&v, soon()), Ok(true));
        let not_bool = Expr::parse("event.person", ROOTS).unwrap();
        assert!(
            not_bool.matches(&v, soon()).is_err(),
            "a rule must be true or false"
        );
    }

    #[test]
    fn unknown_names_and_bad_syntax_are_refused_when_parsed() {
        assert!(
            Expr::parse("weather.now", ROOTS)
                .unwrap_err()
                .contains("unknown name")
        );
        assert!(Expr::parse("settings.x >", ROOTS).is_err());
        assert!(
            Expr::parse("exec(\"x\")", ROOTS)
                .unwrap_err()
                .contains("unknown function")
        );
        // No regular expressions: the library is built without them.
        assert!(
            Expr::parse("settings.x.matches(\"a\")", ROOTS)
                .unwrap_err()
                .contains("unknown function")
        );
        // Names a comprehension binds are fine.
        assert!(
            Expr::parse(
                "calendar.events.map(e, e.title).exists(t, t == \"Swim\")",
                ROOTS
            )
            .is_ok()
        );
    }

    #[test]
    fn hostile_expressions_are_refused_within_the_limits() {
        // Deep nesting: refused before the parser runs (it would otherwise recurse until the stack
        // runs out, which aborts the whole process).
        for src in [
            format!("{}1{}", "(".repeat(200), ")".repeat(200)),
            format!("{}1{}", "[".repeat(200), "]".repeat(200)),
            format!("{}true", "!".repeat(200)),
            format!("{}1", "-".repeat(200)),
            vec!["true ? 1 :"; 50].join(" ") + " 0",
            "x".repeat(MAX_SOURCE_BYTES + 1),
            // Quoting can't hide nesting from the precheck: a raw string has no escapes, a
            // comment's quote opens nothing, and closing brackets inside a string don't make the
            // real nesting shallower.
            format!(r#"r"\" + {}1{} + "x""#, "(".repeat(16), ")".repeat(16)),
            format!("// \"\n{}1{} // \"", "(".repeat(16), ")".repeat(16)),
            format!(
                r#"{}"{}" + {}1{}"#,
                "(".repeat(8),
                ")".repeat(8),
                "(".repeat(8),
                ")".repeat(16)
            ),
            "!!// x\n!!!true".to_string(),
        ] {
            assert!(
                Expr::parse(&src, ROOTS).is_err(),
                "{}",
                &src[..src.len().min(40)]
            );
        }

        // A huge comprehension: five nested ten-item loops is 100 000 iterations; the budget is
        // 10 000. The iteration budget stops it, not the deadline (which is far off here), and well
        // before the whole loop could run. (The time bound is loose: CI machines are slow.)
        let far = || Deadline::after(Duration::from_secs(60));
        let ten = "[0,1,2,3,4,5,6,7,8,9]";
        let src = format!(
            "{ten}.all(a, {ten}.all(b, {ten}.all(c, {ten}.all(d, {ten}.all(e, a + b + c + d + e >= 0)))))"
        );
        let e = Expr::parse(&src, ROOTS).unwrap();
        let started = Instant::now();
        let err = e.matches(&Vars::default(), far()).unwrap_err();
        assert!(err.contains("budget"), "{err}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );

        // String blow-up: long text concatenated inside nested loops; still bounded by the budget.
        let long = "a".repeat(1000);
        let v = vars(json!({ "settings": { "s": long } }));
        let src = format!(
            "{ten}.map(a, {ten}.map(b, {ten}.map(c, {ten}.map(d, settings.s + settings.s + settings.s + settings.s)))).size() > 0"
        );
        let e = Expr::parse(&src, ROOTS).unwrap();
        let started = Instant::now();
        let err = e.matches(&v, far()).unwrap_err();
        assert!(err.contains("budget"), "{err}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{:?}",
            started.elapsed()
        );

        // A spent deadline stops evaluation outright, and a condition is then false.
        let simple = Expr::parse("settings.s == \"a\"", ROOTS).unwrap();
        let spent = Deadline::after(Duration::ZERO);
        assert!(simple.eval(&v, spent).is_err());
        assert!(!simple.holds(&v, spent));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_stalled_thread_keeps_its_budget_and_work_spends_it() {
        // A card's conditions share a budget of CPU time: the thread stalled (a busy machine, a
        // crowded CI runner: a sleep stands in) for longer than the whole budget, the condition
        // still holds. Measured on the clock, it ran out, and a card lost its list.
        let v = vars(json!({ "settings": { "show": true } }));
        let e = Expr::parse("settings.show", ROOTS).unwrap();
        let budget = Deadline::after(Duration::from_millis(20));
        std::thread::sleep(Duration::from_millis(60));
        assert!(e.holds(&v, budget));
        // Work on the thread spends it.
        let started = Instant::now();
        while !budget.passed() {
            assert!(started.elapsed() < Duration::from_secs(10), "never spent");
            std::hint::black_box((0..1000u64).sum::<u64>());
        }
        assert!(!e.holds(&v, budget));
    }

    #[test]
    fn the_deepest_allowed_expression_evaluates_on_a_small_stack() {
        // Evaluation recursion follows the parsed depth, which is capped. An expression just inside
        // the limits must evaluate on a 2 MiB thread (a server worker's stack size), and one past
        // them is refused when parsed, never left to crash at evaluation.
        let near = format!(
            "{}{}{} > 0",
            "(".repeat(MAX_NESTING),
            vec!["1"; 50].join(" + "),
            ")".repeat(MAX_NESTING)
        );
        let e = Expr::parse(&near, ROOTS).expect("inside the limits");
        let outcome = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || e.matches(&Vars::default(), Deadline::after(Duration::from_secs(5))))
            .unwrap()
            .join()
            .expect("no stack overflow");
        assert_eq!(outcome, Ok(true));

        let too_deep = format!("{} > 0", vec!["1"; 120].join(" + "));
        let err = Expr::parse(&too_deep, ROOTS).unwrap_err();
        // Refused either by the depth check here or by the parser's own recursion limit.
        assert!(
            err.contains("too deeply nested") || err.contains("Recursion limit"),
            "{err}"
        );
    }
}
