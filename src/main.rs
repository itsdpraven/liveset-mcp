mod audio;
mod bridge;
mod ears;
mod install;
mod knob;
mod listen;
mod midi;
mod pitch;
mod places;
#[cfg(windows)]
mod screen;
mod study;
mod tools;
mod words;

use anyhow::{Context, Result, bail};
use rmcp::model::CallToolRequestParams;
use rmcp::{ServiceExt, transport::stdio};
use tools::Server;

const HELP: &str = "liveset-mcp: lets an AI assistant work inside Ableton Live

  liveset-mcp [--read-only]          run as an MCP server (this is what your assistant starts)
  liveset-mcp install [USER LIBRARY] put the script into Live's User Library
  liveset-mcp words PROGRAM [ARG]..  choose a speech program, so that `analyze` can tell what is said
  liveset-mcp tools                  list the tools
  liveset-mcp call TOOL ['{JSON}']   use one tool from the command line
  liveset-mcp --version";

#[tokio::main]
async fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let before = args.len();
    args.retain(|a| a != "--read-only");
    let server = Server {
        read_only: args.len() < before,
    };
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words[..] {
        [] => {
            server.serve(stdio()).await?.waiting().await?;
            Ok(())
        }
        ["install"] => install::install(None),
        ["install", library] => install::install(Some(library.into())),
        ["words", ref program @ ..] if !program.is_empty() => words::choose(program),
        ["tools"] => command(server, None, None).await,
        ["call", tool] => command(server, Some(tool), None).await,
        ["call", tool, json] => command(server, Some(tool), Some(json)).await,
        ["--version" | "-V"] => {
            println!("liveset-mcp {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        ["help" | "--help" | "-h"] => {
            println!("{HELP}");
            Ok(())
        }
        _ => bail!("that is not something liveset-mcp can do\n\n{HELP}"),
    }
}

/// The command line goes through the same door as an assistant: a client and the server, in one process.
async fn command(server: Server, tool: Option<&str>, json: Option<&str>) -> Result<()> {
    let (a, b) = tokio::io::duplex(1 << 16);
    let running = tokio::spawn(async move { server.serve(a).await?.waiting().await.map_err(anyhow::Error::from) });
    let client = ().serve(b).await?;
    let mut failed = false;
    match tool {
        None => {
            for t in client.list_all_tools().await? {
                println!("{:<20} {}", t.name, t.description.unwrap_or_default());
            }
        }
        Some(tool) => {
            let mut ask = CallToolRequestParams::new(tool.to_owned());
            if let Some(j) = json {
                ask = ask.with_arguments(serde_json::from_str(j).context("the arguments must be a JSON object")?);
            }
            let answer = client.call_tool(ask).await?;
            failed = answer.is_error == Some(true);
            for c in &answer.content {
                if let Some(t) = c.as_text() {
                    if failed { eprintln!("{}", t.text) } else { println!("{}", t.text) }
                }
            }
        }
    }
    client.cancel().await?;
    running.await??;
    if failed {
        std::process::exit(1);
    }
    Ok(())
}
