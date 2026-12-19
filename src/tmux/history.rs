use std::collections::BTreeMap;
use std::path::Path;

use crate::error::{Result, TmuxMcpError};

pub fn prepare_spawn_environment(
    environment: Option<BTreeMap<String, String>>,
    suppress_persistent_history: bool,
) -> Result<Option<BTreeMap<String, String>>> {
    let mut result = environment.unwrap_or_default();
    if !suppress_persistent_history {
        return Ok(if result.is_empty() {
            None
        } else {
            Some(result)
        });
    }

    let required = [
        ("HISTFILE", ""),
        ("fish_history", ""),
        ("fish_private_mode", "1"),
    ];
    for (name, required_value) in required {
        if let Some(existing) = result.get(name) {
            if existing != required_value {
                return Err(TmuxMcpError::InvalidParameter(format!(
                    "environment variable {name} conflicts with suppressPersistentHistory=true"
                )));
            }
        }
        result.insert(name.to_string(), required_value.to_string());
    }

    let history_control = result.get("HISTCONTROL").cloned().unwrap_or_default();
    let mut tokens: Vec<String> = history_control
        .split(':')
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .collect();
    let has_ignorespace = tokens
        .iter()
        .any(|token| token == "ignorespace" || token == "ignoreboth");
    if !has_ignorespace {
        tokens.push("ignorespace".to_string());
    }
    result.insert("HISTCONTROL".to_string(), tokens.join(":"));
    Ok(Some(result))
}

pub fn prepare_start_directory(value: Option<&str>) -> Result<Option<String>> {
    let Some(raw) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    let expanded = if raw == "~" || raw.starts_with("~/") {
        let home = std::env::var("HOME").map_err(|_| {
            TmuxMcpError::InvalidParameter(
                "startDirectory: cannot expand '~' because HOME is unset".to_string(),
            )
        })?;
        if raw == "~" {
            home
        } else {
            format!("{home}/{}", &raw[2..])
        }
    } else {
        raw.to_string()
    };
    let path = Path::new(&expanded);
    if !path.is_dir() {
        return Err(TmuxMcpError::InvalidParameter(
            "startDirectory: directory does not exist".to_string(),
        ));
    }
    Ok(Some(expanded))
}
