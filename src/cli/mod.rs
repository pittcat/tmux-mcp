//! Command-line entry points for the tmux-mcp binary.
//!
//! No arguments (or `serve`) starts the MCP HTTP server. `help` and `install`
//! run standalone so the installed binary can explain configuration and
//! install its bundled Skills and MCP client configuration without the source
//! checkout.

mod help;
mod install;

use anyhow::Result;

/// Handle CLI arguments. Returns `Ok(true)` when the command was handled and
/// the server should not start, `Ok(false)` when the server should run.
pub fn try_run<I>(args: I) -> Result<bool>
where
    I: IntoIterator<Item = String>,
{
    let args: Vec<String> = args.into_iter().collect();
    let Some(command) = args.first() else {
        return Ok(false);
    };

    match command.as_str() {
        "serve" => {
            if args.len() > 1 {
                anyhow::bail!(
                    "`serve` does not take arguments\n\nRun `tmux-mcp-server help` for usage."
                );
            }
            Ok(false)
        }
        "help" | "-h" | "--help" => {
            print!("{}", help::help_text());
            Ok(true)
        }
        "version" | "-V" | "--version" => {
            println!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"));
            Ok(true)
        }
        "install" | "skills" => {
            install::run(&args[1..])?;
            Ok(true)
        }
        other => anyhow::bail!("unknown command: {other}\n\nRun `tmux-mcp-server help` for usage."),
    }
}
