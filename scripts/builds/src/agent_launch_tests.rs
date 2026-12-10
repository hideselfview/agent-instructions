use super::*;

fn init(model: &str, tools: &[&str], mcp: usize, skills: &[&str]) -> Init {
    Init {
        model: model.into(),
        tools: tools.iter().map(|tool| tool.to_string()).collect(),
        mcp_servers: vec![serde_json::json!({"name": "x"}); mcp],
        skills: skills.iter().map(|skill| skill.to_string()).collect(),
    }
}

/// A rules checkout in <scratch> that holds the background hook.
fn rules_root(scratch: &crate::testing::Scratch) -> std::path::PathBuf {
    let root = scratch.dir.join("instructions");
    let hook = root.join(BACKGROUND_HOOK);
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "").unwrap();
    root
}

#[test]
fn a_new_agent_gets_the_trimmed_flags_the_model_the_name_the_hook_and_a_session_id() {
    let scratch = crate::testing::Scratch::new("agent-launch-new");
    let root = rules_root(&scratch);
    assert_eq!(
        arguments(
            "claude-sonnet-5-5",
            "demo 7 implementing",
            Session::New("s1"),
            &root,
        )
        .unwrap(),
        [
            "-p",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--tools",
            "Bash,Edit,LSP,Monitor,Read,TaskStop,ToolSearch,Write",
            "--dangerously-skip-permissions",
            "--output-format",
            "stream-json",
            "--verbose",
            "--model",
            "claude-sonnet-5-5",
            "--name",
            "demo 7 implementing",
            "--settings",
            &settings(&root).unwrap(),
            "--session-id",
            "s1",
        ]
    );
}

#[test]
fn the_settings_run_the_background_hook_of_the_rules_checkout_before_each_bash_call() {
    let scratch = crate::testing::Scratch::new("agent-launch-settings");
    let root = rules_root(&scratch);
    let settings: serde_json::Value = serde_json::from_str(&settings(&root).unwrap()).unwrap();
    assert_eq!(
        settings,
        serde_json::json!({
            "hooks": {
                "PreToolUse": [{
                    "matcher": "Bash",
                    "hooks": [{
                        "type": "command",
                        "command": format!("python3 -I '{}'", root.join(BACKGROUND_HOOK).display()),
                        "timeout": 10,
                    }],
                }],
            },
        })
    );
}

#[test]
fn builds_starts_no_agent_when_the_rules_checkout_lacks_the_background_hook() {
    let scratch = crate::testing::Scratch::new("agent-launch-no-hook");
    let root = scratch.dir.join("instructions");
    let error = arguments("m", "n", Session::New("s1"), &root)
        .unwrap_err()
        .text();
    assert!(error.contains(BACKGROUND_HOOK), "{error}");
    assert!(error.contains("builds starts no agent"), "{error}");
}

#[test]
fn a_resumed_agent_gets_the_same_flags_and_resume_in_place_of_a_session_id() {
    let scratch = crate::testing::Scratch::new("agent-launch-resumed");
    let root = rules_root(&scratch);
    let new = arguments("m", "n", Session::New("s1"), &root).unwrap();
    let resumed = arguments("m", "n", Session::Resume("s1"), &root).unwrap();
    assert_eq!(new[..new.len() - 2], resumed[..resumed.len() - 2]);
    assert_eq!(resumed[resumed.len() - 2..], ["--resume", "s1"]);
}

#[test]
fn the_command_clears_the_callers_identity_and_the_claude_code_variables() {
    let scratch = crate::testing::Scratch::new("agent-launch-command");
    scratch.stand_in("claude", "exit 0");
    let command = command(&scratch.system(), &[], Path::new("/w")).unwrap();
    let cleared: Vec<String> = command
        .get_envs()
        .filter(|(_, value)| value.is_none())
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .collect();
    for name in [
        "CLAUDE_CODE_SESSION_ID",
        "BUILDS_AGENT",
        "BUILDS_ACKNOWLEDGED",
        "CLAUDE_CODE_MESSAGING_SOCKET",
        "CLAUDE_CODE_MESSAGING_TOKEN",
        "CODEX_SESSION_ID",
        "CODEX_THREAD_ID",
        "CLAUDECODE",
        "CLAUDE_CODE_ENTRYPOINT",
    ] {
        assert!(cleared.iter().any(|cleared| cleared == name), "{name}");
    }
    assert_eq!(command.get_current_dir(), Some(Path::new("/w")));
}

#[test]
fn the_launch_check_passes_the_eight_tools_in_any_order_and_no_server_or_skill() {
    let mut tools = TOOLS.to_vec();
    tools.reverse();
    check_init("m", &init("m", &tools, 0, &[])).unwrap();
}

#[test]
fn the_launch_check_fails_for_an_mcp_server_a_skill_a_ninth_tool_or_another_model() {
    let mut nine = TOOLS.to_vec();
    nine.push("Skill");
    let cases = [
        (init("m", &TOOLS, 1, &[]), "1 MCP servers"),
        (
            init("m", &TOOLS, 0, &["publish-designs"]),
            "publish-designs",
        ),
        (init("m", &nine, 0, &[]), "Skill"),
        (init("other", &TOOLS, 0, &[]), "it runs other"),
        (init("m", &TOOLS[..7], 0, &[]), "its tools are"),
    ];
    for (init, said) in cases {
        let error = check_init("m", &init).unwrap_err().text();
        assert!(error.contains(said), "{said}: {error}");
        assert!(error.contains("builds stopped the agent"), "{error}");
    }
}

#[test]
fn an_agents_log_is_the_log_file_of_a_session_folder_of_the_agents_folder() {
    assert!(is_log(Path::new("/Volumes/Builds/agents/s1/log.jsonl")));
    assert!(!is_log(Path::new(
        "/Volumes/Builds/agents/s1/scratch/log.jsonl"
    )));
    assert!(!is_log(Path::new("/Volumes/Builds/other/s1/log.jsonl")));
    assert!(!is_log(Path::new("/Volumes/Builds/agents/s1/other.jsonl")));
}
