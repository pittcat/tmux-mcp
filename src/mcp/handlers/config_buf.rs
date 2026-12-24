use serde_json::{json, Value};

use crate::error::Result;
use crate::mcp::handlers::{
    arg_bool, arg_opt_nonempty, arg_opt_str, arg_required_str, invalid, ok_value, resolve_pane,
    resolve_session, resolve_window, TargetArgs, ToolRuntime,
};
use crate::mcp::tool_result::CallToolResult;
use crate::tmux::client::TmuxTarget;

fn scope_value(args: &Value, key: &str, default: &str, allowed: &[&str]) -> Result<String> {
    let scope = arg_opt_str(args, key)?.unwrap_or_else(|| default.to_string());
    if !allowed.contains(&scope.as_str()) {
        return Err(invalid(
            key,
            &format!("must be one of {}", allowed.join(", ")),
        ));
    }
    Ok(scope)
}

async fn scope_target_id(
    runtime: &ToolRuntime,
    target: &TmuxTarget,
    targs: &TargetArgs,
    scope: &str,
) -> Result<Option<String>> {
    match scope {
        "server" => Ok(None),
        "session" => Ok(Some(
            resolve_session(
                runtime,
                target,
                targs.session_id.as_deref(),
                targs.session_name.as_deref(),
            )
            .await?,
        )),
        "window" => Ok(Some(resolve_window(runtime, target, targs).await?)),
        "pane" => Ok(Some(resolve_pane(runtime, target, targs).await?)),
        _ => Err(invalid(
            "scope",
            "must be one of server, session, window, pane",
        )),
    }
}

fn scope_flags(scope: &str, id: Option<&str>) -> Vec<String> {
    let mut args = Vec::new();
    match scope {
        "server" => args.push("-s".to_string()),
        "window" => args.push("-w".to_string()),
        "pane" => args.push("-p".to_string()),
        _ => {}
    }
    if let Some(id) = id {
        args.push("-t".to_string());
        args.push(id.to_string());
    }
    args
}

fn refs(args: &[String]) -> Vec<&str> {
    args.iter().map(String::as_str).collect()
}

pub async fn handle_show_option(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let name = arg_required_str(args, "name")?;
    let scope = scope_value(
        args,
        "scope",
        "server",
        &["server", "session", "window", "pane"],
    )?;
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let id = scope_target_id(runtime, &target, &targs, &scope).await?;
    let mut argv = vec![
        "show-options".to_string(),
        "-q".to_string(),
        "-v".to_string(),
    ];
    argv.extend(scope_flags(&scope, id.as_deref()));
    argv.push(name.clone());
    let value =
        crate::tmux::client::strip_one_eol(runtime.client.run(&target, &refs(&argv)).await?);
    let set = !value.is_empty();
    ok_value(json!({
        "option": name,
        "scope": scope,
        "value": value,
        "set": set,
    }))
}

pub async fn handle_set_option(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let name = arg_required_str(args, "name")?;
    let unset = arg_bool(args, "unset", false)?;
    let value = arg_opt_str(args, "value")?;
    let scope = scope_value(
        args,
        "scope",
        "session",
        &["server", "session", "window", "pane"],
    )?;
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let id = scope_target_id(runtime, &target, &targs, &scope).await?;
    if !unset && value.is_none() {
        return Err(invalid("value", "required unless unset is true"));
    }
    let mut argv = vec!["set-option".to_string()];
    argv.extend(scope_flags(&scope, id.as_deref()));
    if unset {
        argv.push("-u".to_string());
        argv.push(name.clone());
    } else {
        argv.push(name.clone());
        argv.push(value.clone().unwrap_or_default());
    }
    runtime.client.run(&target, &refs(&argv)).await?;
    ok_value(json!({
        "option": name,
        "scope": scope,
        "value": if unset { Value::Null } else { json!(value) },
        "unset": unset,
    }))
}

pub async fn handle_show_environment(
    runtime: &ToolRuntime,
    args: &Value,
) -> Result<CallToolResult> {
    let name = arg_opt_nonempty(args, "name")?;
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let mut argv = vec!["show-environment".to_string()];
    let session_id = if targs.has_session_target() {
        let sid = resolve_session(
            runtime,
            &target,
            targs.session_id.as_deref(),
            targs.session_name.as_deref(),
        )
        .await?;
        argv.push("-t".to_string());
        argv.push(sid.clone());
        Some(sid)
    } else {
        argv.push("-g".to_string());
        None
    };
    if let Some(name) = &name {
        argv.push(name.clone());
    }
    let output = runtime.client.run(&target, &refs(&argv)).await?;
    let variables: Vec<String> = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();
    ok_value(json!({
        "variables": variables,
        "session_id": session_id,
    }))
}

pub async fn handle_set_environment(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let name = arg_required_str(args, "name")?;
    if name.contains('=') {
        return Err(invalid("name", "must not contain '='"));
    }
    let unset = arg_bool(args, "unset", false)?;
    let value = arg_opt_str(args, "value")?;
    if !unset && value.is_none() {
        return Err(invalid("value", "required unless unset is true"));
    }
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let mut argv = vec!["set-environment".to_string()];
    let session_id = if targs.has_session_target() {
        let sid = resolve_session(
            runtime,
            &target,
            targs.session_id.as_deref(),
            targs.session_name.as_deref(),
        )
        .await?;
        argv.push("-t".to_string());
        argv.push(sid.clone());
        Some(sid)
    } else {
        argv.push("-g".to_string());
        None
    };
    if unset {
        argv.push("-u".to_string());
        argv.push(name.clone());
    } else {
        argv.push(name.clone());
        argv.push(value.clone().unwrap_or_default());
    }
    runtime.client.run(&target, &refs(&argv)).await?;
    ok_value(json!({
        "variable": name,
        "session_id": session_id,
        "unset": unset,
    }))
}

pub async fn handle_load_buffer(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let buffer_name = arg_required_str(args, "bufferName")?;
    let data = match arg_opt_str(args, "data")? {
        Some(data) => data,
        None => return Err(invalid("data", "required string")),
    };
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    runtime
        .client
        .run_with_stdin(
            &target,
            &["load-buffer", "-b", &buffer_name, "-"],
            data.as_bytes(),
        )
        .await?;
    ok_value(json!({
        "buffer": buffer_name,
        "bytes": data.len(),
    }))
}

pub async fn handle_paste_buffer(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let buffer_name = arg_required_str(args, "bufferName")?;
    let bracketed = arg_bool(args, "bracketed", false)?;
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let pane_id = resolve_pane(runtime, &target, &targs).await?;
    let mut argv = vec![
        "paste-buffer".to_string(),
        "-b".to_string(),
        buffer_name.clone(),
    ];
    if bracketed {
        argv.push("-p".to_string());
    }
    argv.push("-t".to_string());
    argv.push(pane_id.clone());
    runtime.client.run(&target, &refs(&argv)).await?;
    ok_value(json!({
        "pane_id": pane_id,
        "buffer": buffer_name,
        "pasted": true,
    }))
}

pub async fn handle_show_buffer(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let buffer_name = arg_required_str(args, "bufferName")?;
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let data = runtime
        .client
        .run(&target, &["show-buffer", "-b", &buffer_name])
        .await
        .map(crate::tmux::client::strip_one_eol)?;
    ok_value(json!({
        "buffer": buffer_name,
        "data": data,
    }))
}

pub async fn handle_delete_buffer(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let buffer_name = arg_required_str(args, "bufferName")?;
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    runtime
        .client
        .run(&target, &["delete-buffer", "-b", &buffer_name])
        .await?;
    ok_value(json!({
        "buffer": buffer_name,
        "deleted": true,
    }))
}

pub async fn handle_show_hooks(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let scope = scope_value(
        args,
        "scope",
        "global",
        &["global", "session", "window", "pane"],
    )?;
    let hook = arg_opt_nonempty(args, "hook")?;
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let mut argv = vec!["show-hooks".to_string()];
    match scope.as_str() {
        "global" => argv.push("-g".to_string()),
        "session" => {
            let sid = resolve_session(
                runtime,
                &target,
                targs.session_id.as_deref(),
                targs.session_name.as_deref(),
            )
            .await?;
            argv.push("-t".to_string());
            argv.push(sid);
        }
        "window" => {
            let wid = resolve_window(runtime, &target, &targs).await?;
            argv.push("-w".to_string());
            argv.push("-t".to_string());
            argv.push(wid);
        }
        "pane" => {
            let pid = resolve_pane(runtime, &target, &targs).await?;
            argv.push("-p".to_string());
            argv.push("-t".to_string());
            argv.push(pid);
        }
        _ => {
            return Err(invalid(
                "scope",
                "must be one of global, session, window, pane",
            ))
        }
    }
    if let Some(hook) = &hook {
        argv.push(hook.clone());
    }
    let output = runtime.client.run(&target, &refs(&argv)).await?;
    let hooks: Vec<String> = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();
    ok_value(json!({
        "scope": scope,
        "hooks": hooks,
    }))
}

pub async fn handle_show_hook(runtime: &ToolRuntime, args: &Value) -> Result<CallToolResult> {
    let name = arg_required_str(args, "name")?;
    let scope = scope_value(
        args,
        "scope",
        "global",
        &["global", "session", "window", "pane"],
    )?;
    let targs = TargetArgs::from_value(args)?;
    let target = targs.target(&runtime.config)?;
    let mut argv = vec![
        "show-options".to_string(),
        "-q".to_string(),
        "-H".to_string(),
        "-v".to_string(),
    ];
    match scope.as_str() {
        "global" => argv.push("-g".to_string()),
        "session" => {
            let sid = resolve_session(
                runtime,
                &target,
                targs.session_id.as_deref(),
                targs.session_name.as_deref(),
            )
            .await?;
            argv.push("-t".to_string());
            argv.push(sid);
        }
        "window" => {
            let wid = resolve_window(runtime, &target, &targs).await?;
            argv.push("-w".to_string());
            argv.push("-t".to_string());
            argv.push(wid);
        }
        "pane" => {
            let pid = resolve_pane(runtime, &target, &targs).await?;
            argv.push("-p".to_string());
            argv.push("-t".to_string());
            argv.push(pid);
        }
        _ => {
            return Err(invalid(
                "scope",
                "must be one of global, session, window, pane",
            ))
        }
    }
    argv.push(name.clone());
    let value =
        crate::tmux::client::strip_one_eol(runtime.client.run(&target, &refs(&argv)).await?);
    let set = !value.is_empty();
    ok_value(json!({
        "name": name,
        "scope": scope,
        "value": value,
        "set": set,
    }))
}
