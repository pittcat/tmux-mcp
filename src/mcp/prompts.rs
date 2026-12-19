use serde_json::{json, Value};

use crate::error::TmuxMcpError;

struct PromptDef {
    name: &'static str,
    description: &'static str,
    arguments: &'static [(&'static str, &'static str)],
    template: &'static str,
}

const PROMPTS: &[PromptDef] = &[
    PromptDef {
        name: "run_and_wait",
        description: "Run a shell command in a pane and inspect its typed result.",
        arguments: &[
            ("command", "Shell command to run"),
            ("pane_id", "Target pane ID"),
        ],
        template: "Use run-command with paneId=\"{pane_id}\" and command set to the shell command below. Inspect exit_status, timed_out, and output before responding. Do not poll capture-pane in a loop for an authored command.\n\nCommand:\n{command}",
    },
    PromptDef {
        name: "diagnose_failing_pane",
        description: "Inspect a failing pane and propose a root cause without acting.",
        arguments: &[("pane_id", "Target pane ID")],
        template: "Diagnose what went wrong in tmux pane {pane_id} without changing anything:\n1. Call snapshot-pane with paneId=\"{pane_id}\" to read content, cursor, mode, and scroll state.\n2. If content looks truncated, re-call with maxLines=null to inspect further.\n3. Use capture-since to watch changes across turns instead of re-capturing the whole pane.\n4. Identify the last command and the last non-empty output line.\n5. Produce a root-cause hypothesis and one minimal verification command; do not execute it yet.",
    },
    PromptDef {
        name: "build_dev_workspace",
        description: "Create a shell-agnostic three-pane workspace.",
        arguments: &[("session_name", "Target session name")],
        template: "Create a three-pane development workspace in session \"{session_name}\" using tmux tools:\n1. Call list-sessions; create the session with create-session if it is absent.\n2. Create or select a window named \"editor\", split it horizontally so there is an editor pane and a shell/logs pair, using split-pane with direction \"horizontal\".\n3. Use select-layout or resize-pane to make the editor pane the largest.\n4. Report the resulting pane IDs and do not start long-running processes.",
    },
    PromptDef {
        name: "interrupt_gracefully",
        description: "Interrupt a pane with SIGINT and verify the prompt returns.",
        arguments: &[("pane_id", "Target pane ID")],
        template: "Send Ctrl-C once to tmux pane {pane_id} with send-keys (keys=\"C-c\", enter=false). Then call snapshot-pane or wait-for-text to check whether the shell prompt returned. Do not escalate to kill-pane or stronger signals unless the user asks.",
    },
];

pub fn list_prompts() -> Value {
    let prompts: Vec<Value> = PROMPTS
        .iter()
        .map(|prompt| {
            let args: Vec<Value> = prompt
                .arguments
                .iter()
                .map(|(name, description)| {
                    json!({
                        "name": name,
                        "description": description,
                        "required": true,
                    })
                })
                .collect();
            json!({
                "name": prompt.name,
                "description": prompt.description,
                "arguments": args,
            })
        })
        .collect();
    json!({"prompts": prompts})
}

pub fn get_prompt(params: &Value) -> std::result::Result<Value, (i32, String)> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| (-32602, "Missing prompt name".to_string()))?;
    let prompt = PROMPTS
        .iter()
        .find(|prompt| prompt.name == name)
        .ok_or_else(|| (-32602, format!("Unknown prompt: {name}")))?;
    let arguments = params.get("arguments").and_then(Value::as_object);
    let mut rendered = prompt.template.to_string();
    for (arg_name, _) in prompt.arguments {
        let value = arguments
            .and_then(|map| map.get(*arg_name))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                (
                    -32602,
                    format!("Missing required prompt argument: {arg_name}"),
                )
            })?;
        rendered = rendered.replace(&format!("{{{arg_name}}}"), value);
    }
    Ok(json!({
        "description": prompt.description,
        "messages": [{
            "role": "user",
            "content": {"type": "text", "text": rendered}
        }]
    }))
}

pub fn _assert_prompt_error(error: TmuxMcpError) -> TmuxMcpError {
    error
}
