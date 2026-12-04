use super::*;
use crate::lists::design_paths::{FileKind, Globs};
use crate::lists::fixtures::{NOON, stamp};
use crate::lists::item_fixtures::{Demo, demo};
use crate::lists::project::{GlobKind, parse_globs, set_design_globs};
use crate::review::fakes::{self, Fake};
use crate::review::{Inputs, Reported, cases, review, run};
use serde_json::json;

#[test]
fn codex_schema_requires_optional_fields_on_the_wire_and_decodes_null_as_omitted() {
    let mut schema = json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "list": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {"rule": {"type": "string"}},
                },
            },
        },
        "required": ["list"],
    });
    require_properties(&mut schema);
    let item = &schema["properties"]["list"]["items"];
    assert_eq!(item["required"], json!(["rule"]));
    assert_eq!(
        item["properties"]["rule"],
        json!({"anyOf": [{"type": "string"}, {"type": "null"}]})
    );
    let mut answer = json!({"list": [{"rule": null}, {"rule": "keep"}]});
    remove_null_properties(&mut answer);
    assert_eq!(answer, json!({"list": [{}, {"rule": "keep"}]}));
}

const COMPLETED: &str = r#"{"type":"turn.completed","usage":{"input_tokens":31,"cached_input_tokens":7,"cache_write_input_tokens":2,"output_tokens":12,"reasoning_output_tokens":5}}"#;

#[test]
fn codex_returns_the_final_structured_message_and_the_turns_usage() {
    let events = format!(
        "{}\n{}\n{COMPLETED}",
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"Reading context."}}"#,
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"{\"claims\":[]}"}}"#,
    );
    let called = codex_events(events.as_bytes(), false);
    assert_eq!(called.body.unwrap(), json!({"claims": []}));
    assert_eq!(
        called.completion.tokens(),
        Tokens {
            input: Some(31),
            output: Some(12),
            cached: Some(7),
            written: Some(2),
            uncached: Some(22),
            reasoning: Some(5),
        }
    );
}

#[test]
fn codex_rejects_a_command_in_a_check_that_has_no_tools() {
    let events = format!(
        "{}\n{}\n{COMPLETED}",
        r#"{"type":"item.completed","item":{"type":"command_execution"}}"#,
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"{\"claims\":[]}"}}"#,
    );
    assert!(
        codex_events(events.as_bytes(), false)
            .body
            .unwrap_err()
            .contains("command_execution")
    );
    assert!(codex_events(events.as_bytes(), true).body.is_ok());
}

#[test]
fn codex_cannot_pass_a_check_after_a_failed_turn() {
    let events = [
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"{\"claims\":[]}"}}"#,
        r#"{"type":"turn.failed","error":{"message":"the API refused the request"}}"#,
    ]
    .join("\n");
    assert_eq!(
        codex_events(events.as_bytes(), false).body.unwrap_err(),
        "the API refused the request"
    );
}

#[test]
fn an_invalid_event_cannot_change_an_answer_or_erase_reported_usage() {
    let mut events = format!("{COMPLETED}\n").into_bytes();
    events.extend_from_slice(br#"{"type":"item.completed","item":{"type":"agent_message","text":"#);
    events.push(0xff);
    events.extend_from_slice(br#""}}"#);
    let called = codex_events(&events, false);
    assert!(called.body.unwrap_err().contains("invalid event"));
    assert_eq!(called.completion.tokens().input, Some(31));
}

#[test]
fn a_codex_failure_reports_the_cli_diagnostic() {
    let scratch = crate::testing::Scratch::new("codex-option");
    let executable = scratch.script("codex", "echo 'unsupported option' >&2\nexit 2");
    let called = invoke(
        &Program::new(executable, scratch.dir.clone()),
        &Selection::Tier(Tier::Medium),
        &json!({}),
        "",
        "check this",
        None,
    );
    assert!(called.body.unwrap_err().contains("unsupported option"));
    assert_eq!(called.usage.tokens, Tokens::default());
}

#[test]
fn the_same_codex_model_at_different_reasoning_efforts_has_a_distinct_setup() {
    let program = Program::new(PathBuf::from("codex"), PathBuf::from("/temp"));
    let medium = Selection::Tier(Tier::Medium);
    let fast = Selection::Tier(Tier::Fast);
    assert_eq!(
        program.select(&medium).model_name(),
        program.select(&fast).model_name()
    );
    assert_ne!(
        program.select(&medium).setup("prompt".into()),
        program.select(&fast).setup("prompt".into())
    );
}

fn expecting_model(scratch: &crate::testing::Scratch, answer: Value) -> Program {
    expecting_effort(scratch, &[("*", answer)])
}

fn expecting_effort(scratch: &crate::testing::Scratch, answers: &[(&str, Value)]) -> Program {
    let mut shell = String::from(
        r#"set -e
cat >/dev/null
while [ "$#" -gt 1 ]; do
    if [ "$1" = --model ]; then test "$2" = gpt-6.2-sol; model_seen=yes; fi
    case "$2" in
        'model_reasoning_effort="high"') effort=high ;;
        'model_reasoning_effort="medium"') effort=medium ;;
        'model_reasoning_effort="low"') effort=low ;;
    esac
    shift
done
test "$model_seen" = yes
case "$effort" in
"#,
    );
    for (index, (effort, answer)) in answers.iter().enumerate() {
        let event = json!({
            "type": "item.completed",
            "item": {"type": "agent_message", "text": answer.to_string()}
        });
        shell.push_str(&format!(
            "    {effort}) cat <<'ANSWER_{index}'\n{event}\nANSWER_{index}\n        ;;\n"
        ));
    }
    shell.push_str(&format!(
        "    *) exit 2 ;;\nesac\ncat <<'DONE'\n{COMPLETED}\nDONE"
    ));
    Program::new(scratch.script("codex", &shell), scratch.dir.clone())
}

/// A demo whose design files are design/*.html and spec/*.md, with the fake
/// reviewer's rules and group looks, whose rule-d judges design files.
fn sol_demo(name: &str) -> (Demo, Fake) {
    let demo = demo(name);
    let fake = fakes::fake(&demo.scratch.dir);
    fakes::looks_group(&fake);
    demo.store
        .write(&stamp(NOON), "set design files", |db| {
            set_design_globs(
                db,
                GlobKind::Place,
                &parse_globs("design-places", "demo:design/*.html")?,
            )?;
            set_design_globs(
                db,
                GlobKind::Spec,
                &parse_globs("spec-files", "demo:spec/*.md")?,
            )
        })
        .unwrap();
    (demo, fake)
}

/// The review by <program> of <worktree>'s commits past origin/main, as
/// change <key>.
fn branch(demo: &Demo, fake: &Fake, worktree: &Path, key: &str, program: &Program) -> Reported {
    review(&Inputs {
        base: "origin/main",
        reviewer: program,
        ..fake.inputs(demo, worktree, key, &stamp(NOON))
    })
    .unwrap()
}

/// A side worktree of <demo> that commits <files>.
fn side_with(demo: &Demo, n: usize, name: &str, files: &[&str]) -> PathBuf {
    let side = demo.add_side(n, "agent", name);
    for file in files {
        if let Some(dir) = Path::new(file).parent() {
            std::fs::create_dir_all(side.join(dir)).unwrap();
        }
        demo.commit(&side, file);
    }
    side
}

/// A Codex answer of no findings for <rule>.
fn no_finding(rule: &str) -> Value {
    json!({
        "rules": [{"rule": rule, "verdict": "none", "findings": []}],
        "summary": null,
        "follow_up": null,
        "sites": null,
    })
}

/// Asserts that the review of a side that commits <files>, by a reviewer that
/// expects sol and answers <answer>, passes and names sol.
fn reviewed_with_sol(name: &str, files: &[&str], answer: Value) {
    let (demo, fake) = sol_demo(name);
    let side = side_with(&demo, 1, "work", files);
    let sol = expecting_model(&demo.scratch, answer);
    let reviewed = branch(&demo, &fake, &side, "branch:work", &sol);
    assert!(reviewed.refusal.is_none(), "{}", reviewed.text);
    assert!(reviewed.text.contains("gpt-6.2-sol"), "{}", reviewed.text);
}

#[test]
fn a_code_review_uses_sol() {
    reviewed_with_sol("codex-review-code", &["a.rs"], no_finding("rule-a"));
}

#[test]
fn a_board_review_uses_sol() {
    reviewed_with_sol(
        "codex-review-board",
        &["design/panel.html"],
        no_finding("rule-d"),
    );
}

#[test]
fn a_review_of_code_and_a_board_uses_sol() {
    let (demo, fake) = sol_demo("codex-review-mixed");
    let side = side_with(&demo, 1, "work", &["a.rs", "design/panel.html"]);
    let reviewers = expecting_effort(
        &demo.scratch,
        &[
            ("medium", no_finding("rule-d")),
            ("high", no_finding("rule-a")),
        ],
    );
    let reviewed = branch(&demo, &fake, &side, "branch:work", &reviewers);
    assert!(reviewed.refusal.is_none(), "{}", reviewed.text);
    assert!(reviewed.text.contains("gpt-6.2-sol"));
}

#[test]
fn a_retry_that_adds_code_to_a_failed_board_review_uses_sol() {
    let (demo, fake) = sol_demo("codex-review-retry");
    let retry = side_with(&demo, 1, "retry", &["design/panel.html"]);
    let executable = demo.scratch.script("codex", "cat >/dev/null\nexit 2");
    let offline = Program::new(executable, demo.scratch.dir.clone());
    assert!(
        branch(&demo, &fake, &retry, "branch:retry", &offline)
            .refusal
            .is_some()
    );
    demo.commit(&retry, "a.rs");
    let online = expecting_effort(
        &demo.scratch,
        &[
            ("medium", no_finding("rule-d")),
            ("high", no_finding("rule-a")),
        ],
    );
    let retries = branch(&demo, &fake, &retry, "branch:retry", &online);
    assert!(retries.refusal.is_none(), "{}", retries.text);
    assert!(retries.text.contains("gpt-6.2-sol"), "{}", retries.text);
}

#[test]
fn a_review_of_capture_code_uses_sol() {
    let (demo, fake) = sol_demo("codex-review-capture");
    let capture = demo.add_side(1, "agent", "capture-code");
    std::fs::write(capture.join(".app-build"), "shots-declared mac app/shots\n").unwrap();
    std::fs::create_dir_all(capture.join("app/shots")).unwrap();
    demo.commit(&capture, "app/shots/AccessibilitySnapshot.swift");
    fakes::judging_rule_file(
        &fake.root,
        "beta",
        "rule-b",
        "app/shots/**",
        FileKind::Capture,
        "Write the accessibility snapshot.",
    );
    let sol = expecting_model(&demo.scratch, no_finding("rule-b"));
    let reviewed = branch(&demo, &fake, &capture, "branch:capture-code", &sol);
    assert!(reviewed.refusal.is_none(), "{}", reviewed.text);
    assert!(reviewed.text.contains("gpt-6.2-sol"));
}

#[test]
fn a_spec_change_after_a_code_finding_is_reviewed_with_sol() {
    let (demo, fake) = sol_demo("codex-review-code-finding");
    let code_fix = side_with(&demo, 1, "review-code-finding", &["a.rs"]);
    let mut finding = no_finding("rule-a");
    finding["rules"][0]["verdict"] = json!("finding");
    finding["rules"][0]["findings"] = json!([{
        "clause": "Never do the bad thing here.", "file": "a.rs", "line": 1,
        "code": "a.rs", "problem": "The code does the bad thing.",
    }]);
    let raises = expecting_model(&demo.scratch, finding);
    let first = branch(
        &demo,
        &fake,
        &code_fix,
        "branch:review-code-finding",
        &raises,
    );
    let landing = first.landing.unwrap();
    let open = demo
        .store
        .write(&stamp(NOON), "settle code finding", |db| {
            let findings = crate::review::record::findings_of_landing(db, landing)?;
            let id = findings.iter().find(|finding| finding.counts()).unwrap().id;
            crate::review::record::settle(
                db,
                id,
                "confirmed",
                "It is a code finding.",
                NOON,
                "judge",
            )?;
            Ok(id)
        })
        .unwrap();
    std::fs::create_dir_all(code_fix.join("spec")).unwrap();
    demo.commit(&code_fix, "spec/app.md");
    let mut closes = no_finding("rule-a");
    closes["follow_up"] = json!([{"id": open, "verdict": "fixed"}]);
    let closes_reviewer = expecting_model(&demo.scratch, closes);
    let rereviewed = branch(
        &demo,
        &fake,
        &code_fix,
        "branch:review-code-finding",
        &closes_reviewer,
    );
    assert!(rereviewed.refusal.is_none(), "{}", rereviewed.text);
    assert!(rereviewed.text.contains("gpt-6.2-sol"));
}

#[test]
fn a_replay_uses_sol() {
    let (demo, fake) = sol_demo("codex-replay");
    let code = side_with(&demo, 1, "code", &["a.rs"]);
    let sol = expecting_model(&demo.scratch, no_finding("rule-a"));
    let case = cases::Case {
        name: "example".into(),
        project: "demo".into(),
        repo: "demo".into(),
        patch: run::diff_of(&code, "origin/main", &Default::default())
            .unwrap()
            .diff
            .patch,
        clean_for: vec!["rule-a".into()],
        expected: Vec::new(),
        labels: Vec::new(),
    };
    let material = run::Material::load(&fake.root, "demo").unwrap();
    let scope = run::Scope {
        material: &material,
        files: &Globs::default(),
        unread: &Default::default(),
    };
    let replayed = cases::replay_case(scope, &sol, &case, None).unwrap();
    assert_eq!(replayed.calls[0].model, "gpt-6.2-sol");
    assert!(replayed.calls[0].failure.is_none());
    assert!(cases::totals(&[replayed]).usage.cost_microdollars.is_none());
}

#[test]
fn a_codex_spec_check_uses_sol_even_when_the_rule_uses_the_high_tier() {
    use crate::lists::spec_check::{Brief, Setup, Target, check_all};
    let scratch = crate::testing::Scratch::new("codex-spec-model");
    std::fs::write(
        scratch.dir.join("spec.md"),
        "The app keeps the selected song.",
    )
    .unwrap();
    let sol = expecting_model(&scratch, json!({"conflicts": [], "unstated": []}));
    let checked = check_all(
        &sol,
        &Setup {
            model: Selection::Tier(Tier::High),
            rule_text: "Every change agrees with its specification.".into(),
            rules_version: "example".into(),
        },
        &Brief {
            name: "brief.md".into(),
            text: "Keep the selected song.".into(),
        },
        &[Target {
            repo: "demo".into(),
            worktree: scratch.dir.clone(),
            head: "example".into(),
            spec_files: vec!["spec.md".into()],
        }],
    )
    .remove(0);
    assert_eq!(checked.model, "gpt-6.2-sol");
    assert!(checked.failure.is_none(), "{:?}", checked.failure);
}

#[test]
fn claude_records_the_model_that_answered_instead_of_its_alias() {
    let reply = serde_json::json!({
        "is_error": false,
        "usage": {"input_tokens": 0, "output_tokens": 0},
        "structured_output": {"rules": []},
        "modelUsage": {
            "claude-opus-4-8": {},
            "claude-haiku-4-5": {},
        },
    });
    let invoked = claude_envelope(reply.to_string().as_bytes(), "opus");
    assert_eq!(invoked.model, "claude-opus-4-8");
}

#[test]
fn claude_refuses_invalid_envelope_fields_and_token_overflow() {
    for (field, value, expected) in [
        ("is_error", json!("false"), "invalid is_error"),
        (
            "structured_output",
            json!(null),
            "invalid structured_output",
        ),
        ("usage", json!({"input_tokens": -1}), "invalid input_tokens"),
        (
            "usage",
            json!({"output_tokens": "7"}),
            "invalid output_tokens",
        ),
        (
            "usage",
            json!({"input_tokens": i64::MAX, "output_tokens": 0, "cache_read_input_tokens": 1, "cache_creation_input_tokens": 0}),
            "supported range",
        ),
    ] {
        let mut envelope = json!({"is_error": false, "result": "{\"rules\":[]}"});
        envelope[field] = value;
        let response = claude_envelope(envelope.to_string().as_bytes(), "opus");
        assert!(response.body.unwrap_err().contains(expected));
    }
}

#[test]
fn a_failed_claude_process_keeps_reported_usage() {
    let scratch = crate::testing::Scratch::new("claude-failed-envelope");
    let executable = scratch.script("claude", r#"cat >/dev/null
cat <<'REPLY'
{"is_error":true,"result":"rate limit","total_cost_usd":0,"usage":{"input_tokens":5,"output_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0},"modelUsage":{"claude-opus-4-8":{}}}
REPLY
exit 2"#);
    let called = invoke(
        &Program::new(executable, scratch.dir.clone()),
        &Selection::Tier(Tier::High),
        &json!({}),
        "",
        "check",
        None,
    );
    assert_eq!(called.usage.tokens.input, Some(5));
    assert_eq!(called.usage.cost_microdollars, Some(0));
    assert_eq!(called.model, "claude-opus-4-8");
    assert!(
        called
            .body
            .unwrap_err()
            .contains("exited with exit status: 2")
    );
}

#[test]
fn codex_reports_stdout_when_the_process_fails_without_stderr() {
    let scratch = crate::testing::Scratch::new("codex-failed-stdout");
    let executable = scratch.script("codex", "cat >/dev/null\necho 'credential failed'\nexit 2");
    let called = invoke(
        &Program::new(executable, scratch.dir.clone()),
        &Selection::Tier(Tier::High),
        &json!({}),
        "",
        "check",
        None,
    );
    assert!(called.body.unwrap_err().contains("credential failed"));
    assert_eq!(called.model, "unknown (requested gpt-6.2-sol)");
}

#[test]
fn codex_startup_errors_do_not_claim_a_model_ran() {
    let scratch = crate::testing::Scratch::new("codex-startup-failure");
    let called = invoke(
        &Program::new(scratch.dir.join("codex"), scratch.dir.clone()),
        &Selection::Tier(Tier::High),
        &json!({}),
        "",
        "check",
        None,
    );
    assert!(called.body.unwrap_err().contains("running"));
    assert_eq!(called.model, "unknown (requested gpt-6.2-sol)");
}

#[test]
fn a_claude_error_keeps_its_reported_price_when_tokens_are_invalid() {
    let reply = json!({
        "is_error": true,
        "result": "rate limited",
        "total_cost_usd": 0.01,
        "usage": {"input_tokens": -1, "output_tokens": 0},
    });
    let called = claude_envelope(reply.to_string().as_bytes(), "opus");
    assert_eq!(called.usage.tokens.output, Some(0));
    assert_eq!(called.usage.tokens.uncached, None);
    assert_eq!(called.usage.cost_microdollars, Some(10_000));
    let diagnostic = called.body.unwrap_err();
    assert!(diagnostic.contains("rate limited") && diagnostic.contains("invalid input_tokens"));
}

#[test]
fn an_unreported_claude_output_count_keeps_the_answer_and_uncached_input() {
    let reply = json!({
        "is_error": false,
        "structured_output": {"claims": []},
        "usage": {"input_tokens": 20},
    });
    let called = claude_envelope(reply.to_string().as_bytes(), "opus");
    assert_eq!(called.usage.tokens.output, None);
    assert_eq!(called.usage.tokens.uncached, Some(20));
    assert!(called.body.is_ok());
    assert!(
        called
            .diagnostics
            .iter()
            .any(|why| why.contains("omitted output_tokens"))
    );
    assert!(claude_cost(&json!({"total_cost_usd": -0.0000001})).is_err());
}

#[test]
fn invalid_codex_usage_keeps_a_tool_violation_visible() {
    let reply = [
        r#"{"type":"item.completed","item":{"type":"command_execution"}}"#,
        r#"{"type":"turn.completed","usage":{"input_tokens":-4}}"#,
    ]
    .join("\n");
    let called = codex_events(reply.as_bytes(), false);
    assert_eq!(called.completion.tokens(), Tokens::default());
    let diagnostic = called.body.unwrap_err();
    assert!(
        diagnostic.contains("command_execution") && diagnostic.contains("invalid input_tokens")
    );
}

#[test]
fn codex_keeps_the_original_answer_and_usage_after_cleanup_fails() {
    let scratch = crate::testing::Scratch::new("codex-cleanup-diagnostic");
    let shell = format!(
        r#"set -e
mode=$(cat)
mv "$PWD" "$PWD.renamed"
case "$mode" in
succeed) echo '{{"type":"item.completed","item":{{"type":"agent_message","text":"{{\"claims\":[]}}"}}}}' ;;
fail) echo '{{"type":"turn.failed","error":{{"message":"the provider could not finish"}}}}' ;;
esac
printf '%s\n' '{COMPLETED}'"#
    );
    let executable = scratch.script("codex", &shell);
    let program = Program::new(executable, scratch.dir.clone());
    let call = |mode| {
        invoke(
            &program,
            &Selection::Tier(Tier::Fast),
            &json!({}),
            "",
            mode,
            None,
        )
    };
    let success = call("succeed");
    assert_eq!(success.body.unwrap(), json!({"claims": []}));
    let failure = call("fail");
    assert_eq!(failure.body.unwrap_err(), "the provider could not finish");
    for response in [&success.diagnostics, &failure.diagnostics] {
        assert!(
            response.iter().any(|why| why.contains("removing")),
            "{response:?}"
        );
    }
    assert_eq!(success.usage.tokens.input, Some(31));
    assert_eq!(failure.usage.tokens.reasoning, Some(5));
}

#[test]
fn codex_keeps_a_completed_answer_without_a_usage_event() {
    let events = concat!(
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"{\"claims\":[]}"}}"#,
        "\n",
        r#"{"type":"turn.completed"}"#,
    );
    let answer = codex_events(events.as_bytes(), false);
    assert!(
        matches!(answer.completion, Completion::Completed(tokens) if tokens == Tokens::default())
    );
    assert_eq!(answer.body.unwrap(), json!({"claims": []}));
    assert_eq!(answer.diagnostics, ["Codex omitted its usage report"]);
}

#[test]
fn codex_refuses_cache_usage_above_the_total_input() {
    let usage = json!({"input_tokens": 4, "cached_input_tokens": 5, "output_tokens": 1});
    let mut body = Ok(json!({}));
    let mut diagnostics = Vec::new();
    let tokens = reported_tokens(Some(&usage), Provider::Codex, &mut body, &mut diagnostics);
    assert!(body.unwrap_err().contains("more input tokens"));
    assert_eq!(tokens.input, Some(4));
    assert_eq!(tokens.output, Some(1));
    assert_eq!(tokens.uncached, None);
}

#[test]
fn an_incomplete_codex_report_keeps_present_counts_and_diagnoses_omissions() {
    let events = concat!(
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"{\"claims\":[]}"}}"#,
        "\n",
        r#"{"type":"turn.completed","usage":{"input_tokens":15,"cached_input_tokens":0,"reasoning_output_tokens":4}}"#,
    );
    let called = codex_events(events.as_bytes(), false);
    assert_eq!(called.body.unwrap(), json!({"claims": []}));
    assert_eq!(
        called.completion.tokens(),
        Tokens {
            input: Some(15),
            cached: Some(0),
            reasoning: Some(4),
            ..Tokens::default()
        }
    );
    assert!(
        called
            .diagnostics
            .iter()
            .any(|why| why.contains("output_tokens"))
    );
    assert!(
        called
            .diagnostics
            .iter()
            .any(|why| why.contains("cache_write_input_tokens"))
    );
}

#[test]
fn an_invalid_reasoning_count_keeps_the_answer_and_the_output_total() {
    for reason in [Value::Null, json!(6)] {
        let event = json!({
            "type": "turn.completed",
            "usage": {
                "input_tokens": 15,
                "output_tokens": 5,
                "cached_input_tokens": 0,
                "cache_write_input_tokens": 0,
                "reasoning_output_tokens": reason
            }
        });
        let events = [
            r#"{"type":"item.completed","item":{"type":"agent_message","text":"{\"claims\":[]}"}}"#,
            &event.to_string(),
        ]
        .join("\n");
        let called = codex_events(events.as_bytes(), false);
        assert!(called.body.is_ok());
        assert_eq!(called.completion.tokens().output, Some(5));
        assert_eq!(called.completion.tokens().reasoning, None);
        assert_eq!(called.diagnostics.len(), 1);
        assert!(called.diagnostics[0].contains("reasoning"));
    }
}

#[test]
fn an_explicit_codex_model_other_than_sol_starts_no_reviewer() {
    let scratch = crate::testing::Scratch::new("codex-other-model");
    let called = invoke(
        &Program::new(scratch.dir.join("codex"), scratch.dir.clone()),
        &Selection::Named("gpt-6.2-astra".into()),
        &json!({}),
        "",
        "check",
        None,
    );
    let error = called.body.unwrap_err();
    assert!(
        error.contains("Replace --model gpt-6.2-astra with --model gpt-6.2-sol"),
        "{error}"
    );
}
