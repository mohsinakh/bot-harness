//! Reads a script before it ever runs. Every message goes back to an LLM, so it says what to write instead.
//! This is the wall that teaches; the walls that hold are in sandbox.rs and web.rs.

use std::collections::{BTreeSet, HashMap, HashSet};

use oxc_allocator::Allocator;
use oxc_ast::ast::*;
use oxc_ast_visit::{walk, Visit};
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::{GetSpan, SourceType, Span};

use crate::models::{Effect, NeedKind, Plan};
use crate::net::{clean_host, host_ok};

const MAX_SOURCE: usize = 30_000;

/// What ctx has: (name, its functions). No functions: the name itself is a function or a value.
const CTX: &[(&str, &[&str])] = &[
    ("http", &["get", "getMany", "post", "put", "patch", "delete"]), ("rss", &["fetch"]), ("files", &["list", "read", "write"]),
    ("state", &["get", "set"]), ("mcp", &["call"]),
    ("secret", &[]), ("log", &[]), ("date", &[]), ("plain", &[]), ("settings", &[]), ("today", &[]), ("dry_run", &[]),
];
const FUNCTIONS: &[&str] = &["secret", "log", "date", "plain"];
const WRITES: &[&str] = &["http.post", "http.put", "http.patch", "http.delete", "files.write", "mcp.call"];

/// Said for Intl and for the functions that need it. Without it they give a wrong text and no error.
const NO_LOCALE: &str = "take the names of days and months from a list, such as [\"Sunday\", \"Monday\", ...][date.getUTCDay()], and use toFixed for numbers";

/// Everything QuickJS has that a script may use.
const GLOBALS: &[&str] = &[
    "Object", "Array", "String", "Number", "Boolean", "Symbol", "BigInt", "Math", "Date", "JSON", "RegExp", "Map", "Set", "WeakMap", "WeakSet",
    "Promise", "Error", "TypeError", "RangeError", "SyntaxError", "ReferenceError", "EvalError", "URIError", "AggregateError", "Reflect", "Proxy",
    "parseInt", "parseFloat", "isNaN", "isFinite", "NaN", "Infinity", "undefined", "encodeURIComponent", "decodeURIComponent",
    "encodeURI", "decodeURI", "escape", "unescape", "console", "Uint8Array", "Int8Array", "Uint16Array", "Int16Array", "Uint32Array",
    "Int32Array", "Float32Array", "Float64Array", "ArrayBuffer", "DataView", "arguments",
];
const INSTEAD: &[(&str, &str)] = &[
    ("Intl", NO_LOCALE),
    ("fetch", "use ctx.http.get / ctx.http.post"), ("XMLHttpRequest", "use ctx.http.get"), ("axios", "use ctx.http.get / ctx.http.post"),
    ("require", "nothing can be loaded; use ctx and plain JavaScript"), ("process", "use ctx.settings and ctx.secret"), ("Buffer", "use plain text"),
    ("fs", "use ctx.files"), ("setTimeout", "leave the waiting out; ctx.http retries by itself"), ("setInterval", "a schedule of the bot repeats a script"),
    ("URL", "build the address with ctx.http.get(url, {params: {...}})"), ("URLSearchParams", "use the option params of ctx.http.get"),
    ("DOMParser", "use r.plain() for the text of a web page, or regular expressions on r.text"), ("document", "use r.plain() or regular expressions on r.text"),
    ("window", "there is no browser; use ctx"), ("globalThis", "pass values as parameters"), ("cheerio", "use r.plain() or regular expressions on r.text"),
    ("eval", "write the code directly"), ("Function", "write the code directly"), ("module", "only define functions; nothing is exported"),
    ("exports", "only define functions; nothing is exported"), ("TextEncoder", "use plain text"), ("atob", "use plain text"),
    ("btoa", "use the option auth: [user, password] of ctx.http"), ("crypto", "build ids from the data so they stay the same on every run"),
];

/// Small slips that are not worth another LLM call: Markdown fences and `export`.
pub fn tidy(source: &str) -> String {
    let text = source.replace("\r\n", "\n");
    crate::rx!(r"(?m)^export\s+(?:default\s+)?((?:async\s+)?function|const|let)\b").replace_all(&text, "$1").into_owned()
}

/// Problems in plain words; empty means fine.
pub fn check(source: &str, file: &str, effect: Effect, plan: &Plan) -> Vec<String> {
    check_file(source, file, &["run"], Some((effect, plan)))
}

/// `functions`: what the file must define. Without a plan only the language and the use of ctx are checked.
pub fn check_file(source: &str, file: &str, functions: &[&str], bot: Option<(Effect, &Plan)>) -> Vec<String> {
    if source.len() > MAX_SOURCE {
        return vec![format!("The script has {} characters, the limit is {MAX_SOURCE}. Write a short script that only puts ctx helpers together.", source.len())];
    }
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::mjs()).parse();
    let mut c = Check { source, bot, problems: vec![], used: BTreeSet::new(), texts: HashMap::new(), called: HashSet::new() };
    if let Some(e) = parsed.diagnostics.first() {
        let at = e.labels.first().map(|l| c.line(l.offset() as u32));
        let at = at.map(|n| format!("line {n}: ")).unwrap_or_default();
        return vec![format!("{at}JavaScript cannot read {file}: {}. Return only valid JavaScript, without Markdown fences.", e.message)];
    }
    let program = &parsed.program;
    c.top_level(program, functions);
    c.visit_program(program);
    let semantic = SemanticBuilder::new().with_build_nodes(true).build(program).semantic;
    for (name, uses) in semantic.scoping().root_unresolved_references() {
        let name = name.as_str();
        if GLOBALS.contains(&name) {
            continue;
        }
        let span = uses.first().map(|r| semantic.reference_span(semantic.scoping().get_reference(*r)));
        let hint = INSTEAD.iter().find(|(n, _)| *n == name).map(|(_, h)| h.to_string()).unwrap_or(match name {
            "ctx" | "args" | "data" => "pass it to this function as a parameter".into(),
            _ => "define it, or remove it".into(),
        });
        c.add(span, format!("{name} is not known here: {hint}."));
    }
    if let Some((Effect::Write, _)) = bot {
        if !c.used.iter().any(|u| WRITES.contains(&u.as_str())) {
            c.add(None, format!("This script is declared effect=\"write\" but writes nothing. It must call {} directly on ctx.",
                WRITES.iter().map(|w| format!("ctx.{w}")).collect::<Vec<_>>().join(" or ")));
        }
    }
    c.problems
}

/// Does it change what the bot remembers? A script that keeps ctx.state under another name counts as well.
pub fn sets_state(source: &str) -> bool {
    crate::rx!(r"\bstate\s*(?:\.\s*set\b|\[|:\s*\w+\s*[,}])|=\s*ctx\s*\.\s*state\s*(?:[;,)\r\n]|$)").is_match(source)
}

/// Does it get anything from outside: a website, a feed, a file or a tool?
pub fn reads_outside(source: &str) -> bool {
    crate::rx!(r"\bctx\s*\.\s*(?:http|rss|files|mcp)\b").is_match(source)
}

/// The user's own things: what a key opens, files, notes the bot keeps, and tools on this computer.
pub fn reads_private(source: &str) -> bool {
    crate::rx!(r"\bctx\s*\.\s*(?:secret|files|mcp)\b").is_match(source) || sets_state(source) && !crate::rx!(r"\bctx\s*\.\s*(?:http|rss)\b").is_match(source)
}

/// The script with every error let through that a `catch` would swallow, such as a wrong field name. Network errors stay
/// caught. None when it hides nothing.
pub fn without_hiding(source: &str) -> Option<String> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::mjs()).parse();
    let mut found = Catches(vec![]);
    found.visit_program(&parsed.program);
    let mut out = source.to_string();
    for (at, name) in found.0.iter().rev() {
        match name {
            Some(name) => out.insert_str(*at as usize, &format!(" if (!{name}?.network) throw {name};")),
            None => {
                let brace = *at as usize - 1;
                out.replace_range(brace..=brace, "(hidden) { if (!hidden?.network) throw hidden;");
            }
        }
    }
    (!found.0.is_empty()).then_some(out)
}

/// Where the body of each `catch` without a `throw` begins, and the name of its error.
struct Catches(Vec<(u32, Option<String>)>);

impl<'a> Visit<'a> for Catches {
    fn visit_catch_clause(&mut self, c: &CatchClause<'a>) {
        let mut throws = Throws(false);
        throws.visit_block_statement(&c.body);
        let name = c.param.as_ref().map(|p| p.pattern.get_identifier_name().map(|n| n.to_string()));
        match name {
            Some(None) => {} // catch ({message}): there is no name for the whole error
            _ if throws.0 => {}
            name => self.0.push((c.body.span.start + 1, name.flatten())),
        }
        walk::walk_catch_clause(self, c);
    }
}

struct Throws(bool);

impl<'a> Visit<'a> for Throws {
    fn visit_throw_statement(&mut self, _: &ThrowStatement<'a>) {
        self.0 = true;
    }
}

struct Check<'s> {
    source: &'s str,
    bot: Option<(Effect, &'s Plan)>,
    problems: Vec<String>,
    /// The ctx functions it calls, such as "http.post".
    used: BTreeSet<String>,
    /// Text constants of the file.
    texts: HashMap<String, String>,
    /// Where the function of a call starts and ends.
    called: HashSet<(u32, u32)>,
}

impl<'s> Check<'s> {
    fn line(&self, offset: u32) -> usize {
        self.source.as_bytes()[..(offset as usize).min(self.source.len())].iter().filter(|b| **b == b'\n').count() + 1
    }

    fn add(&mut self, span: Option<Span>, message: String) {
        let text = span.map(|s| format!("line {}: {message}", self.line(s.start))).unwrap_or(message);
        if !self.problems.contains(&text) {
            self.problems.push(text);
        }
    }

    // ---------- the shape of the file ----------
    fn top_level(&mut self, program: &Program, wanted: &[&str]) {
        let mut found: Vec<&str> = vec![];
        for s in &program.body {
            match s {
                Statement::FunctionDeclaration(f) => {
                    let name = f.id.as_ref().map_or("", |i| i.name.as_str());
                    found.push(name);
                    if wanted.contains(&name) {
                        self.signature(f);
                    }
                }
                Statement::VariableDeclaration(d) => {
                    for v in &d.declarations {
                        let name = v.id.get_identifier_name();
                        match &v.init {
                            Some(Expression::StringLiteral(t)) => {
                                if let Some(n) = name {
                                    self.texts.insert(n.to_string(), t.value.as_str().unwrap_or("").to_string());
                                }
                            }
                            Some(Expression::ArrowFunctionExpression(_) | Expression::FunctionExpression(_)) => {
                                if name.is_some_and(|n| wanted.contains(&n.as_str())) {
                                    self.add(Some(v.span), format!("Write it as a function: function {}(ctx, args, data) {{ ... }}", name.unwrap()));
                                    found.push(wanted.iter().find(|w| name.is_some_and(|n| n.as_str() == **w)).unwrap());
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Statement::EmptyStatement(_) => {}
                Statement::ImportDeclaration(d) => self.add(Some(d.span), "Nothing can be imported. Use ctx and plain JavaScript.".into()),
                Statement::ExportNamedDeclaration(d) => self.add(Some(d.span), "Leave export out; only define the function.".into()),
                Statement::ExportDefaultDeclaration(d) => self.add(Some(d.span), "Leave export out; only define the function.".into()),
                other => self.add(Some(other.span()), "Only constants and functions are allowed outside of functions. Move this into run().".into()),
            }
        }
        for w in wanted {
            if !found.contains(w) {
                self.add(None, format!("The file must define function {w}(ctx, args, data) and return an object from it."));
            }
        }
    }

    fn signature(&mut self, f: &Function) {
        let names: Vec<Option<String>> = f.params.items.iter().map(|p| p.pattern.get_identifier_name().map(|n| n.to_string())).collect();
        let right = names.iter().zip(["ctx", "args", "data"]).all(|(n, w)| n.as_deref() == Some(w)) && names.len() <= 3 && f.params.rest.is_none();
        let name = f.id.as_ref().map_or("run", |i| i.name.as_str());
        if !right {
            self.add(Some(f.span), format!("The parameters must be exactly: function {name}(ctx, args, data)"));
        }
        if f.generator {
            self.add(Some(f.span), format!("{name} must return an object, not yield. Collect the items in a list and return {{items}}."));
            return;
        }
        let mut own = Returns(false);
        if let Some(body) = &f.body {
            own.visit_function_body(body);
        }
        if !own.0 {
            self.add(Some(f.span), format!("{name} never returns a value. End it with return {{items}} or another object."));
        }
    }

    // ---------- ctx ----------
    fn ctx_use(&mut self, span: Span, chain: &[String]) {
        let Some(name) = chain.get(1) else { return };
        let Some((_, parts)) = CTX.iter().find(|(n, _)| n == name) else {
            let all: Vec<&str> = CTX.iter().map(|(n, _)| *n).collect();
            let hint = if name == "now" { " For the time now write new Date()." } else { "" };
            return self.add(Some(span), format!("ctx.{name} does not exist. ctx has: {}.{hint}", all.join(", ")));
        };
        let called = self.called.contains(&(span.start, span.end));
        match chain.len() {
            2 if FUNCTIONS.contains(&name.as_str()) && !called => self.add(Some(span), format!("ctx.{name} is a function. Write ctx.{name}(...).")),
            3 if !parts.is_empty() => {
                let part = &chain[2];
                if !parts.contains(&part.as_str()) {
                    self.add(Some(span), format!("ctx.{name}.{part} does not exist. ctx.{name} has: {}.", parts.join(", ")));
                } else if !called {
                    self.add(Some(span), format!("ctx.{name}.{part} is a function. Call it."));
                }
            }
            3 if name == "settings" => self.setting(span, &chain[2]),
            _ => {}
        }
    }

    fn ctx_call(&mut self, call: &CallExpression, chain: &[String]) {
        let path = chain[1..].join(".");
        self.used.insert(path.clone());
        let span = call.span;
        let Some((effect, plan)) = self.bot else { return };
        if WRITES.contains(&path.as_str()) && path != "mcp.call" && effect != Effect::Write {
            self.add(Some(span), format!("This script is declared effect=\"read\", so it must not call ctx.{path}. Return the data instead; a later step with effect=\"write\" does the writing."));
        }
        let first = call.arguments.first().and_then(|a| a.as_expression());
        let literal = first.and_then(|e| self.literal(e));
        if matches!(path.as_str(), "http.get" | "http.post" | "http.put" | "http.patch" | "http.delete" | "rss.fetch" | "http.getMany") {
            let mut starts: Vec<(Span, String)> = vec![];
            match first {
                Some(Expression::ArrayExpression(list)) => {
                    starts.extend(list.elements.iter().filter_map(|e| e.as_expression()).map(|e| (e.span(), self.starts_with(e, true))));
                }
                Some(e) => starts.push((e.span(), self.starts_with(e, true))),
                None => {}
            }
            for (at, text) in starts {
                if let Some(m) = crate::rx!(r"^https?://([^/?#]+)[/?#]").captures(&text) {
                    if !host_ok(&m[1], &plan.hosts) {
                        let hosts = if plan.hosts.is_empty() { "none".into() } else { plan.hosts.join(", ") };
                        self.add(Some(at), format!("The host {} is not in the approved plan. Approved hosts: {hosts}.", clean_host(&m[1])));
                    }
                }
            }
        }
        let Some(value) = literal else { return };
        let keys = |kind: NeedKind| -> Vec<&str> { plan.needs_of(kind).map(|n| n.key.as_str()).collect() };
        let list = |names: Vec<&str>| if names.is_empty() { "none".to_string() } else { names.join(", ") };
        match path.as_str() {
            "secret" if !keys(NeedKind::Secret).contains(&value.as_str()) => {
                self.add(Some(span), format!("The key {value:?} is not in the approved plan. Approved: {}.", list(keys(NeedKind::Secret))));
            }
            "files.list" | "files.read" | "files.write" => match plan.needs_of(NeedKind::Folder).find(|n| n.key == value) {
                None => self.add(Some(span), format!("The folder {value:?} is not in the approved plan. Approved folder keys: {}.", list(keys(NeedKind::Folder)))),
                Some(n) if path == "files.write" && n.access != Effect::Write => self.add(Some(span), format!("The folder {value:?} was approved for reading only.")),
                _ => {}
            },
            "mcp.call" if !plan.tools.contains(&value) => {
                self.add(Some(span), format!("The tool {value:?} is not in the approved plan. Approved: {}.", list(plan.tools.iter().map(String::as_str).collect())));
            }
            _ => {}
        }
    }

    fn setting(&mut self, span: Span, key: &str) {
        let Some((_, plan)) = self.bot else { return };
        let names: Vec<&str> = plan.needs_of(NeedKind::Setting).map(|n| n.key.as_str()).collect();
        if let Some(n) = plan.needs.iter().find(|n| n.key == key && n.kind == NeedKind::Folder) {
            let call = if n.access == Effect::Write { "ctx.files.write(\"KEY\", \"name.txt\", text)" } else { "ctx.files.list(\"KEY\")" };
            self.add(Some(span), format!("{key} is a folder, not a setting. Give its key as a text: {}.", call.replace("KEY", key)));
        } else if plan.needs_of(NeedKind::Secret).any(|n| n.key == key) {
            self.add(Some(span), format!("{key} is a key, not a setting: ctx.secret({key:?})."));
        } else if !names.contains(&key) {
            let names = if names.is_empty() { "none".into() } else { names.join(", ") };
            self.add(Some(span), format!("The setting {key:?} is not in the approved plan. Settings: {names}. Values of this one request come in args."));
        }
    }

    fn literal(&self, e: &Expression) -> Option<String> {
        match e {
            Expression::StringLiteral(t) => Some(t.value.as_str().unwrap_or("").to_string()),
            Expression::Identifier(i) => self.texts.get(i.name.as_str()).cloned(),
            _ => None,
        }
    }

    /// The text an address begins with, as far as it can be read here. Every real address is checked when it is used.
    fn starts_with(&self, e: &Expression, whole: bool) -> String {
        let end = if whole { "/" } else { "" }; // a whole address may end right after the host
        match e {
            Expression::StringLiteral(_) | Expression::Identifier(_) => self.literal(e).map(|t| t + end).unwrap_or_default(),
            Expression::BinaryExpression(b) => self.starts_with(&b.left, false),
            Expression::ParenthesizedExpression(p) => self.starts_with(&p.expression, whole),
            Expression::TemplateLiteral(t) => {
                let mut out = String::new();
                for (i, q) in t.quasis.iter().enumerate() {
                    out += q.value.cooked.as_ref().and_then(|c| c.as_str()).unwrap_or("");
                    if let Some(e) = t.expressions.get(i) {
                        let known = self.starts_with(e, false);
                        if known.is_empty() {
                            return out;
                        }
                        out += &known;
                    }
                }
                out + end
            }
            Expression::CallExpression(c) => match &c.callee {
                // list.map(id => `https://...`)
                Expression::StaticMemberExpression(m) if m.property.name == "map" => match c.arguments.first() {
                    Some(Argument::ArrowFunctionExpression(f)) => f.body.as_expression().map(|e| self.starts_with(e, true)).unwrap_or_default(),
                    _ => String::new(),
                },
                _ => String::new(),
            },
            _ => String::new(),
        }
    }
}

/// ctx.http.get as ["ctx", "http", "get"]. Text in brackets counts as well. None when it does not start with ctx.
fn chain(e: &Expression) -> Option<Vec<String>> {
    match e {
        Expression::Identifier(i) if i.name == "ctx" => Some(vec!["ctx".into()]),
        Expression::StaticMemberExpression(m) => grow(chain(&m.object)?, m.property.name.as_str()),
        Expression::ComputedMemberExpression(m) => match &m.expression {
            Expression::StringLiteral(t) => grow(chain(&m.object)?, t.value.as_str()?),
            _ => None,
        },
        _ => None,
    }
}

fn grow(mut parts: Vec<String>, name: &str) -> Option<Vec<String>> {
    parts.push(name.into());
    Some(parts)
}

impl<'a, 's> Visit<'a> for Check<'s> {
    fn visit_call_expression(&mut self, call: &CallExpression<'a>) {
        let s = call.callee.span();
        self.called.insert((s.start, s.end));
        if let Expression::StaticMemberExpression(m) = &call.callee {
            let name = m.property.name.as_str();
            if matches!(name, "toLocaleDateString" | "toLocaleTimeString" | "toLocaleString") && !call.arguments.is_empty() {
                self.add(Some(call.span), format!("{name} ignores the language and the options here: {NO_LOCALE}."));
            }
        }
        if let Some(c) = chain(&call.callee).filter(|c| c.len() >= 2) {
            self.ctx_call(call, &c);
        }
        walk::walk_call_expression(self, call);
    }
    fn visit_static_member_expression(&mut self, m: &StaticMemberExpression<'a>) {
        if let Some(c) = chain(&m.object) {
            self.ctx_use(m.span, &grow(c, m.property.name.as_str()).unwrap_or_default());
        }
        walk::walk_static_member_expression(self, m);
    }
    fn visit_computed_member_expression(&mut self, m: &ComputedMemberExpression<'a>) {
        if let (Some(c), Expression::StringLiteral(t)) = (chain(&m.object), &m.expression) {
            self.ctx_use(m.span, &grow(c, t.value.as_str().unwrap_or("")).unwrap_or_default());
        }
        walk::walk_computed_member_expression(self, m);
    }
    fn visit_variable_declarator(&mut self, d: &VariableDeclarator<'a>) {
        if let (Some(e), BindingPattern::ObjectPattern(_)) = (&d.init, &d.id) {
            if chain(e).is_some_and(|c| c.len() <= 2 && c.get(1).is_none_or(|n| n != "settings")) {
                self.add(Some(d.span), "Write ctx.http.get(...) and the others in full instead of taking ctx apart.".into());
            }
        }
        walk::walk_variable_declarator(self, d);
    }
    fn visit_class(&mut self, c: &Class<'a>) {
        self.add(Some(c.span), "Do not define classes. Use objects and functions.".into());
    }
    fn visit_import_expression(&mut self, e: &ImportExpression<'a>) {
        self.add(Some(e.span), "Nothing can be imported. Use ctx and plain JavaScript.".into());
    }
}

/// Does a function return something itself, not only a function inside it?
struct Returns(bool);

impl<'a> Visit<'a> for Returns {
    fn visit_return_statement(&mut self, r: &ReturnStatement<'a>) {
        self.0 |= r.argument.is_some();
    }
    fn visit_function(&mut self, _: &Function<'a>, _: oxc_semantic::ScopeFlags) {}
    fn visit_arrow_function_expression(&mut self, _: &ArrowFunctionExpression<'a>) {}
}
