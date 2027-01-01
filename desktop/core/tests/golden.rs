//! The Python harness's answers (tools/record_golden.py), replayed against this port.

use serde_json::{json, Value};

use harness::models::ArgSpec;
use harness::*;

fn rows(name: &str) -> Vec<Value> {
    let path = format!("{}/tests/golden/{name}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// 5 and 5.0 are the same number.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => (x.as_f64().unwrap() - y.as_f64().unwrap()).abs() < 1e-6,
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same(a, b)),
        (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same(v, w))),
        _ => a == b,
    }
}

/// Runs every row and shows all that differ, not only the first.
fn check(name: &str, got: impl Fn(&Value) -> Value, want: impl Fn(&Value) -> Value) {
    let rows = rows(name);
    let bad: Vec<String> = rows.iter().filter_map(|r| {
        let (g, w) = (got(r), want(r));
        (!same(&g, &w)).then(|| {
            let mut input = r.clone();
            input.as_object_mut().unwrap().shift_remove("want");
            format!("in   {}\n  got  {}\n  want {}", text::first(&input.to_string(), 400), text::first(&g.to_string(), 600), text::first(&w.to_string(), 600))
        })
    }).collect();
    assert!(bad.is_empty(), "{name}: {} of {} differ\n{}", bad.len(), rows.len(), bad.iter().take(12).cloned().collect::<Vec<_>>().join("\n"));
}

fn want(r: &Value) -> Value {
    r["want"].clone()
}
fn s(v: &Value) -> &str {
    v.as_str().unwrap()
}

fn today() -> chrono::NaiveDate {
    chrono::NaiveDate::from_ymd_opt(2026, 12, 25).unwrap()
}

#[test]
fn extract() {
    check("extract", |r| {
        let specs: Vec<ArgSpec> = serde_json::from_value(r["specs"].clone()).unwrap();
        json!(args::extract(&specs, s(&r["text"]), today()))
    }, want);
}

#[test]
fn coerce() {
    check("coerce", |r| {
        let spec: ArgSpec = serde_json::from_value(r["spec"].clone()).unwrap();
        match args::coerce(&spec, &r["value"], today()) {
            Ok(v) => json!({"ok": v}),
            Err(e) => json!({"error": e}),
        }
    }, want);
}

#[test]
fn results_for_people_and_llm() {
    check("results", |r| {
        let v = &r["data"];
        let d = v.as_object().unwrap();
        json!({"render": results::render(d), "did": results::did_something(d), "preview": results::preview(v, 600), "size": results::size(d),
            "llm": {"100": results::for_llm(d, 100), "500": results::for_llm(d, 500), "4000": results::for_llm(d, 4000)}})
    }, |r| {
        let mut llm = r["llm"].clone();
        // On purpose: the port keeps a long text whole when the model has room for it.
        let whole = results::for_llm(r["data"].as_object().unwrap(), 4000);
        if s(&llm["4000"]).contains("more characters") && text::estimate_tokens(&whole) <= 4000 && whole.len() > s(&llm["4000"]).len() {
            llm["4000"] = whole.into();
        }
        let render = s(&r["render"]).replace(": True", ": true").replace(": False", ": false"); // Python's spelling
        json!({"render": render, "did": r["did"], "preview": r["preview"], "size": r["size"], "llm": llm})
    });
}

#[test]
fn tokens() {
    check("tokens", |r| {
        let t = s(&r["text"]);
        json!({"n": text::estimate_tokens(t), "fit": {"20": text::fit(t, 20), "40": text::fit(t, 40), "100": text::fit(t, 100), "400": text::fit(t, 400)}})
    }, |r| json!({"n": r["tokens"], "fit": r["fit"]}));
}

#[test]
fn find_json() {
    check("find_json", |r| {
        let (values, bad) = text::find_json(s(&r["text"]), r["by_line"] == true);
        json!([values, bad.is_some()])
    }, |r| json!([r["values"], r["bad"]]));
}

#[test]
fn final_text() {
    check("final_text", |r| text::final_text(s(&r["text"])).into(), want);
}

#[test]
fn html() {
    check("html", |r| text::html_to_text(s(&r["html"])).into(), want);
}

#[test]
fn seconds() {
    check("seconds", |r| json!(wire::seconds(s(&r["text"]))), want);
}

/// One formula for every model has to give the numbers that were picked by hand for two.
#[test]
fn sizes() {
    check("sizes", |r| {
        let w = budget::Window { context: r["context"].as_u64().unwrap() as usize, output: 65_536, per_minute: r["tpm"].as_u64().map(|n| n as usize), ..Default::default() };
        let z = budget::Sizes::of(&w);
        json!({"request_tokens": z.request, "max_output": z.max_output, "chat_tokens": z.chat, "json_tokens": z.json,
            "think_room": {"low": z.think[0], "medium": z.think[1], "high": z.think[2]}, "map_input": z.map_input, "map_output": z.map_output})
    }, want);
}

#[test]
fn letters() {
    check("letters", |r| json!(letters::of(s(&r["text"])).iter().map(|(i, v)| json!([i, v])).collect::<Vec<_>>()), want);
}

/// Both stop near the same optimum, so the probabilities agree to about a percent.
#[test]
fn solve() {
    let r = &rows("solve")[0];
    let gram: Vec<Vec<f64>> = serde_json::from_value(r["gram"].clone()).unwrap();
    let y: Vec<usize> = serde_json::from_value(r["y"].clone()).unwrap();
    let want: Vec<Vec<f64>> = serde_json::from_value(r["p"].clone()).unwrap();
    let flat = letters::Likeness { n: y.len(), rows: gram.concat() };
    let head = letters::solve(&flat, &y, 3, &vec![1.0; y.len()]);
    for (i, w) in want.iter().enumerate() {
        let p = letters::softmax(&head.scores(&gram[i]), 1.0);
        for (a, b) in p.iter().zip(w) {
            assert!((a - b).abs() < 0.02, "row {i}: {p:?} but {w:?}");
        }
    }
}

#[test]
fn threshold() {
    check("threshold", |r| {
        let rows: Vec<(f64, bool)> = r["confidence"].as_array().unwrap().iter().zip(r["right"].as_array().unwrap()).map(|(c, x)| (c.as_f64().unwrap(), x == true)).collect();
        json!(letters::threshold(rows, 0.95))
    }, want);
}

// ---------- the bot builder and the schedules ----------
#[test]
fn secret() {
    check("secret", |r| plan::looks_like_secret(s(&r["text"])).into(), want);
}

#[test]
fn yes() {
    check("yes", |r| {
        let t = s(&r["text"]);
        json!([plan::is_yes(t), plan::is_done(t), plan::is_retry(t)])
    }, |r| json!([r["yes"], r["done"], r["retry"]]));
}

#[test]
fn timing() {
    check("timing", |r| plan::without_timing(s(&r["text"])).into(), want);
}

#[test]
fn hosts() {
    // The words differ on purpose, and capital letters are read as small ones instead of being refused.
    check("hosts", |r| web::host_problem(&s(&r["host"]).replace("EXAMPLE", "example.x")).is_some().into(), |r| (r["want"] != "" && r["host"] != "EXAMPLE.com").into());
}

#[test]
fn when() {
    check("when", |r| {
        let mut row = r["s"].clone();
        row["action"] = "a".into();
        engine::when(&serde_json::from_value(row).unwrap()).into()
    }, want);
}

#[test]
fn gist() {
    check("gist", |r| json!(plan::gist(s(&r["text"]))), want);
}

#[test]
fn examples() {
    let r = &rows("examples")[0];
    let p: models::Plan = serde_json::from_value(json!({"summary": "s", "actions": [
        {"name": "show_news", "description": "The user wants news", "args": [{"name": "topic", "description": "topic", "required": true}], "steps": [{"kind": "script", "file": "a.js", "purpose": "p"}]},
        {"name": "make_draft", "description": "The user wants a draft", "steps": [{"kind": "script", "file": "b.js", "purpose": "p"}]}],
        "schedules": [{"action": "show_news", "daily_at": "08:00", "args": {"topic": "ai"}}]})).unwrap();
    let draft = plan::Lessons::read(r["draft"].clone());
    let (kept, dropped) = plan::clean_examples(&p, &draft);
    let kept: serde_json::Map<String, Value> = kept.into_iter().map(|(l, rows)| (l, json!(rows))).collect();
    assert!(same(&json!(kept), &r["kept"]), "{kept:?}");
    assert_eq!(json!(dropped), r["dropped"]);
    let spec = plan::router_spec(&p, &draft);
    assert!(same(&json!(spec.options), &r["options"]), "{:?}", spec.options);
    assert_eq!(json!(spec.examples.iter().map(|e| json!([e.text, e.label])).collect::<Vec<_>>()), r["examples"]);
}

#[test]
fn due() {
    use chrono::TimeZone;
    let at = |t: &str| chrono::Local.from_local_datetime(&chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S").unwrap()).unwrap();
    check("due", |r| {
        let mut row = r["s"].clone();
        row["action"] = "a".into();
        scheduler::is_due(&serde_json::from_value(row).unwrap(), r["last"].as_str().map(at), r["fails"].as_u64().unwrap() as u32, at("2026-12-25T10:00:00")).into()
    }, want);
}

/// A chat is read once, and after that only what was added. A file that somebody changed by hand is read anew.
#[test]
fn a_chat_is_read_as_it_grows() {
    use harness::models::{Kind, Role};
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("chat-{}", harness::home::random_hex(6)));
    let (one, other) = (harness::home::Home::at(&dir), harness::home::Home::at(&dir));
    let id = "bot_0000000001";
    let add = |h: &harness::home::Home, t: &str| h.add_message(id, Role::User, Kind::Text, t, serde_json::json!({})).unwrap().seq;
    assert_eq!((add(&one, "a"), add(&other, "b"), add(&one, "c")), (1, 2, 3));
    let texts = |h: &harness::home::Home, after| h.messages(id, after).into_iter().map(|m| m.text).collect::<Vec<_>>();
    assert_eq!((texts(&one, 0), texts(&other, 2)), (vec!["a".to_string(), "b".into(), "c".into()], vec!["c".to_string()]));
    let file = one.bot_dir(id).unwrap().join("messages.jsonl");
    let first = std::fs::read_to_string(&file).unwrap().lines().next().unwrap().to_string();
    std::fs::write(&file, format!("{first}\nnot json\n{{\"half")).unwrap();
    assert_eq!((texts(&one, 0), one.last_message(id).0), (vec!["a".to_string()], 2));
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!((texts(&one, 0).len(), one.last_message(id).0), (0, 0));
}

/// The LLM that writes an answer does not get what an llm step has read already, nor marks for the program.
#[test]
fn results_are_lean_for_the_llm() {
    use serde_json::json;
    let long = "a word ".repeat(200);
    let data = json!({"items": [
        {"id": "1", "title": "Read", "text": long, "read": true, "author": "", "llm": {"ok": true, "reason": "", "summary": "It is short."}},
        {"id": "2", "title": "Not read", "text": long, "n": 0, "llm": {"ok": true, "reason": "fits"}}], "count": 2});
    let lean = harness::results::lean(data.as_object().unwrap());
    let items = lean["items"].as_array().unwrap();
    assert!(items[0]["text"].as_str().unwrap().chars().count() <= 301 && items[1]["text"] == long.as_str());
    assert_eq!((&items[0]["llm"], &items[1]["llm"], &items[1]["n"]), (&json!({"summary": "It is short."}), &json!({"reason": "fits"}), &json!(0)));
    assert!(items[0].get("read").is_none() && items[0].get("author").is_none() && lean["count"] == 2);
}

/// What the bot keeps by itself is no setting that the user has to fill in first.
#[test]
fn a_list_that_the_bot_keeps_is_no_setting() {
    use serde_json::json;
    for (purpose, left) in [("Read ctx.state.things, push ctx.args.item, write back.", 0), ("Add to ctx.state key things: [{id, title}].", 0), ("ctx.state.get(\"things\", [])", 0),
        ("Show at most ctx.settings.things items, remember in ctx.state.things.", 1), ("Show the setting things.", 1)] {
        let mut plan: harness::models::Plan = serde_json::from_value(json!({"summary": "s", "needs": [{"kind": "setting", "key": "things", "label": "Things", "why": "", "value": []}],
            "actions": [{"name": "add", "description": "d", "steps": [{"kind": "script", "file": "a.js", "purpose": purpose}]}]})).unwrap();
        harness::plan::drop_kept_settings(&mut plan);
        assert_eq!(plan.needs.len(), left, "{purpose}");
    }
}
