mod approval;
mod call;
mod chord;
mod dashboard;
mod desktop;
mod diagnostics;
mod error;
mod geometry;
mod graphql;
mod idle;
mod input;
mod keymap;
mod launch;
mod mcp;
mod pause;
mod policy;
mod runtime;
mod screen;

use clap::builder::{OsStringValueParser, TypedValueParser};
use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use serde_json::{Value, json};

#[derive(Parser)]
#[command(version, about, propagate_version = true)]
struct Cli {
    /// Format command results
    #[arg(long, global = true, value_enum, default_value = "json")]
    output: Output,
    /// Write diagnostics to standard error: tool calls and their outcomes,
    /// approvals and HTTP requests, without tokens, arguments or typed text
    #[arg(long, global = true, overrides_with = "no_debug")]
    debug: bool,
    /// Write no diagnostics (the default)
    #[arg(long, global = true, overrides_with = "debug")]
    no_debug: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Output {
    Json,
    Text,
    Table,
}

#[derive(Subcommand)]
enum Command {
    /// The dashboard API schema
    Schema {
        #[command(subcommand)]
        command: SchemaCommand,
    },
    /// The MCP server
    Mcp {
        #[command(subcommand)]
        command: McpCommand,
    },
    /// The browser dashboard that shows the desktops and pauses their agents
    Dashboard {
        #[command(subcommand)]
        command: DashboardCommand,
    },
    /// The running desktops of this user
    Desktop {
        #[command(subcommand)]
        command: DesktopCommand,
    },
}

#[derive(Subcommand)]
enum DesktopCommand {
    /// List the running desktops
    ListDesktops,
    /// Send a note to the agent of a desktop; it arrives once, appended to the
    /// result of the agent's next MCP tool call
    CreateNote {
        /// The desktop's Id (as list-desktops and the dashboard show it)
        #[arg(long, value_parser = desktop_id)]
        desktop_id: String,
        /// The note's text, or file://<path> to read it from a file
        /// (file:///dev/stdin reads standard input)
        #[arg(long, value_parser = note_text)]
        text: String,
    },
    /// Pause the agent of a desktop, as Stop the agent does in the dashboard
    PauseDesktop {
        /// The desktop's Id (as list-desktops and the dashboard show it)
        #[arg(long, value_parser = desktop_id)]
        desktop_id: String,
    },
    /// Let the agent of a desktop act again once the user's seat has been idle
    /// for 1 second; fails while the user has taken over the desktop
    ResumeDesktop {
        /// The desktop's Id (as list-desktops and the dashboard show it)
        #[arg(long, value_parser = desktop_id)]
        desktop_id: String,
    },
}

fn desktop_id(value: &str) -> Result<String, String> {
    let value = parameter_text(value)?;
    let value = value.trim();
    if runtime::is_id(value) {
        Ok(value.to_string())
    } else {
        Err(format!(
            "{value:?} is not a desktop Id (6 letters or digits)"
        ))
    }
}

fn parameter_text(value: &str) -> Result<String, String> {
    match value.strip_prefix("file://") {
        Some(path @ ("/dev/stdin" | "/proc/self/fd/0")) => {
            std::io::read_to_string(std::io::stdin())
                .map_err(|error| format!("cannot read {path}: {error}"))
        }
        Some(path) => {
            std::fs::read_to_string(path).map_err(|error| format!("cannot read {path}: {error}"))
        }
        None => Ok(value.to_string()),
    }
}

fn note_text(value: &str) -> Result<String, String> {
    runtime::check_note(&parameter_text(value)?).map(str::to_string)
}

fn address(value: &str) -> Result<std::net::SocketAddr, String> {
    let address: std::net::SocketAddr = parameter_text(value)?
        .trim()
        .parse()
        .map_err(|error: std::net::AddrParseError| error.to_string())?;
    if !address.ip().is_loopback() {
        return Err(
            "the dashboard needs a loopback address; use an HTTPS reverse proxy for remote access"
                .into(),
        );
    }
    Ok(address)
}

fn novnc_directory(value: std::ffi::OsString) -> Result<std::path::PathBuf, String> {
    match value.to_str() {
        Some(value) if value.starts_with("file://") => Ok(parameter_text(value)?.trim_end().into()),
        _ => Ok(value.into()),
    }
}

fn origin(value: &str) -> Result<String, String> {
    dashboard::parse_origin(parameter_text(value)?.trim())
}

fn login(value: &str) -> Result<String, String> {
    let value = parameter_text(value)?;
    let login = value.trim();
    if login.is_empty() {
        return Err("expected a Tailscale login".into());
    }
    Ok(login.to_owned())
}

#[derive(Subcommand)]
enum DashboardCommand {
    /// Serve the dashboard over HTTP
    #[command(alias = "serve")]
    StartDashboard {
        /// Loopback address to listen on
        #[arg(long, default_value = "127.0.0.1:8730", value_parser = address)]
        address: std::net::SocketAddr,
        /// noVNC's directory (the one that holds core/rfb.js)
        #[arg(long, env = "SELLAITE_NOVNC_DIR", default_value = "/usr/share/novnc", value_parser = OsStringValueParser::new().try_map(novnc_directory))]
        novnc_dir: std::path::PathBuf,
        /// Origins a reverse proxy serves the dashboard under (for example
        /// `https://host.tailnet.ts.net:8731` from tailscale serve); their Host
        /// and Origin are accepted
        #[arg(long, num_args = 1.., value_parser = origin, requires = "allowed_logins")]
        public_origins: Vec<String>,
        /// Tailscale logins (the Tailscale-User-Login header) allowed to use the
        /// dashboard; every other request gets 403
        #[arg(long, num_args = 1.., value_parser = login)]
        allowed_logins: Option<Vec<String>>,
        /// Read or create a private token file to keep the URL valid across restarts
        #[arg(long)]
        token_file: Option<std::path::PathBuf>,
        /// Serve without the startup token, for a host whose local users and
        /// processes may all use the dashboard
        #[arg(long, conflicts_with = "token_file", overrides_with = "token")]
        no_token: bool,
        /// Require the startup token (the default)
        #[arg(long, overrides_with = "no_token")]
        token: bool,
    },
}

#[derive(Subcommand)]
enum McpCommand {
    /// Serve MCP over stdio
    #[command(alias = "serve")]
    ServeMcp {
        /// How long an approval waits for the user's decision, in milliseconds
        #[arg(long, env = "SELLAITE_APPROVAL_TIMEOUT_MS", default_value_t = approval::DEFAULT_TIMEOUT_MS, value_parser = clap::value_parser!(u64).range(1..=3_600_000))]
        approval_timeout_ms: u64,
        /// What to do with input whose target AT-SPI2 could not check because
        /// the lookup failed or timed out: allow it, ask the user to approve
        /// it, or return an error
        #[arg(
            long,
            env = "SELLAITE_APPROVAL_PROBE_FAILURE",
            value_enum,
            default_value = "allow"
        )]
        approval_probe_failure: ProbeFailure,
    },
    #[command(hide = true)]
    ReapDesktop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum ProbeFailure {
    Allow,
    Approve,
    Error,
}

impl From<ProbeFailure> for policy::OnFailure {
    fn from(value: ProbeFailure) -> Self {
        match value {
            ProbeFailure::Allow => Self::Allow,
            ProbeFailure::Approve => Self::Approve,
            ProbeFailure::Error => Self::Error,
        }
    }
}

const EXIT_USAGE: i32 = 252;
const EXIT_TARGET: i32 = 254;
const EXIT_FAILURE: i32 = 255;

#[derive(Subcommand)]
enum SchemaCommand {
    /// Export the dashboard GraphQL schema
    GetSdl,
}

fn parse_cli() -> Result<Cli, clap::Error> {
    parse_cli_from(std::env::args_os())
}

fn parse_cli_from<I, T>(args: I) -> Result<Cli, clap::Error>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString>,
{
    let mut args: Vec<std::ffi::OsString> = args.into_iter().map(Into::into).collect();
    if let [prefix @ .., group, subcommand, help] = args.as_slice()
        && !prefix.is_empty()
        && help == "help"
        && group
            .to_str()
            .and_then(|name| Cli::command().find_subcommand(name).cloned())
            .and_then(|group| {
                subcommand
                    .to_str()
                    .and_then(|name| group.find_subcommand(name).cloned())
            })
            .is_some()
    {
        *args.last_mut().unwrap() = "--help".into();
    }
    Cli::try_parse_from(args)
}

fn format_result(output: Output, result: &Value) -> String {
    use std::fmt::Write;

    if matches!(output, Output::Json) {
        return format!("{result}\n");
    }
    let rows = result
        .get("Desktops")
        .and_then(Value::as_array)
        .map_or_else(|| std::slice::from_ref(result), Vec::as_slice);
    let Some(fields) = rows.first().and_then(Value::as_object) else {
        return String::new();
    };
    let render = |value: &Value| {
        value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned)
    };
    let mut out = String::new();
    if matches!(output, Output::Text) {
        for row in rows {
            let line = fields
                .keys()
                .map(|key| render(&row[key]))
                .collect::<Vec<_>>()
                .join("\t");
            let _ = writeln!(out, "{line}");
        }
    } else {
        let cells: Vec<Vec<String>> = rows
            .iter()
            .map(|row| {
                fields
                    .keys()
                    .map(|key| render(&row[key]).replace('\n', "\\n"))
                    .collect()
            })
            .collect();
        let widths: Vec<_> = fields
            .keys()
            .enumerate()
            .map(|(index, key)| {
                cells
                    .iter()
                    .map(|row| row[index].chars().count())
                    .fold(key.len(), usize::max)
            })
            .collect();
        let line = |cells: Vec<String>| {
            cells
                .into_iter()
                .zip(&widths)
                .map(|(cell, width)| format!("{cell:width$}"))
                .collect::<Vec<_>>()
                .join(" | ")
        };
        let _ = writeln!(out, "{}", line(fields.keys().cloned().collect()));
        for row in cells {
            let _ = writeln!(out, "{}", line(row));
        }
    }
    out
}

fn print_result(output: Output, result: Value) {
    print!("{}", format_result(output, &result));
}

fn fail(code: i32, message: &str) -> ! {
    eprintln!("sellaite: {message}");
    std::process::exit(code);
}

/// Changes a running desktop and prints its state afterwards.
fn change_desktop(
    output: Output,
    id: &str,
    change: impl FnOnce(&std::path::Path) -> Result<(), String>,
) {
    let Some(dir) = runtime::live_dir(id) else {
        fail(EXIT_TARGET, &format!("no desktop {id} is running"));
    };
    match change(&dir) {
        Ok(()) => print_result(output, json!(graphql::Desktop::read(id, &dir))),
        Err(error) => fail(EXIT_FAILURE, &error),
    }
}

fn main() {
    let cli = parse_cli().unwrap_or_else(|e| {
        let code = if e.use_stderr() { EXIT_USAGE } else { 0 };
        let _ = e.print();
        std::process::exit(code);
    });
    diagnostics::enable(cli.debug);
    if let Err(error) = runtime::init_root() {
        fail(EXIT_USAGE, &error);
    }
    diagnostics::debug(|| {
        format!(
            "version {}, runtime directories in {}",
            env!("CARGO_PKG_VERSION"),
            runtime::temp_root().display()
        )
    });
    match cli.command {
        Command::Schema {
            command: SchemaCommand::GetSdl,
        } => {
            print_result(
                cli.output,
                json!({"Sdl": graphql::schema().sdl().trim_end()}),
            );
        }
        Command::Mcp {
            command:
                McpCommand::ServeMcp {
                    approval_timeout_ms,
                    approval_probe_failure,
                },
        } => {
            for dir in runtime::remove_stale() {
                eprintln!(
                    "sellaite: removed the stale runtime directory {}",
                    dir.display()
                );
            }
            let approval = approval::Options {
                timeout: std::time::Duration::from_millis(approval_timeout_ms),
                on_failure: approval_probe_failure.into(),
            };
            let stdin = std::io::BufReader::new(std::io::stdin());
            let stdout = call::Output::new(std::io::stdout());
            let served = mcp::Server::new(approval).serve(stdin, stdout);
            if let Err(e) = served {
                fail(EXIT_FAILURE, &e.to_string());
            }
        }
        Command::Mcp {
            command: McpCommand::ReapDesktop,
        } => {
            if let Err(e) = runtime::reap_desktop() {
                fail(EXIT_FAILURE, &e);
            }
        }
        Command::Dashboard {
            command:
                DashboardCommand::StartDashboard {
                    address,
                    novnc_dir,
                    public_origins,
                    allowed_logins,
                    token_file,
                    no_token,
                    token: _,
                },
        } => {
            let token = match token_file {
                _ if no_token => dashboard::Token::None,
                Some(path) => dashboard::Token::File(path),
                None => dashboard::Token::PerStart,
            };
            if let Err(e) =
                dashboard::serve(address, &novnc_dir, &public_origins, allowed_logins, token)
            {
                fail(EXIT_FAILURE, &e);
            }
        }
        Command::Desktop {
            command: DesktopCommand::ListDesktops,
        } => print_result(cli.output, json!({"Desktops": graphql::Desktop::list()})),
        Command::Desktop {
            command: DesktopCommand::CreateNote { desktop_id, text },
        } => {
            change_desktop(cli.output, &desktop_id, |dir| {
                runtime::add_note(dir, &text).map(|_| ())
            });
        }
        Command::Desktop {
            command: DesktopCommand::PauseDesktop { desktop_id },
        } => change_desktop(cli.output, &desktop_id, |dir| {
            runtime::pause(dir, "the user ran sellaite desktop pause-desktop")
        }),
        Command::Desktop {
            command: DesktopCommand::ResumeDesktop { desktop_id },
        } => change_desktop(cli.output, &desktop_id, |dir| {
            let _ = runtime::clear_orphaned_takeover(dir);
            runtime::resume(dir)
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;
    use clap::error::ErrorKind;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn formats_json_text_and_table_results() {
        let desktops = json!({
            "Desktops": [
                {"Id": "Ab12Cd", "Notes": "first\nsecond", "Paused": false, "Width": 1280},
                {"Id": "Zy98Xw", "Notes": "日本", "Paused": true, "Width": 800},
            ]
        });

        let json_out = format_result(Output::Json, &desktops);
        assert_eq!(
            serde_json::from_str::<Value>(json_out.trim_end()).unwrap(),
            desktops
        );

        assert_eq!(
            format_result(Output::Text, &desktops),
            "Ab12Cd\tfirst\nsecond\tfalse\t1280\nZy98Xw\t日本\ttrue\t800\n"
        );

        assert_eq!(
            format_result(Output::Table, &desktops),
            concat!(
                "Id     | Notes         | Paused | Width\n",
                "Ab12Cd | first\\nsecond | false  | 1280 \n",
                "Zy98Xw | 日本            | true   | 800  \n",
            )
        );

        // Single-object results render directly, while empty Desktops arrays or scalars emit nothing.
        let single = json!({"Sdl": "type Query {\n  ok: Boolean!\n}"});
        assert_eq!(
            format_result(Output::Text, &single),
            "type Query {\n  ok: Boolean!\n}\n"
        );
        assert_eq!(
            format_result(Output::Table, &single),
            "Sdl                            \ntype Query {\\n  ok: Boolean!\\n}\n"
        );
        assert_eq!(format_result(Output::Text, &json!({"Desktops": []})), "");
        assert_eq!(format_result(Output::Table, &json!({"Desktops": []})), "");
        assert_eq!(format_result(Output::Table, &json!(42)), "");
    }

    #[test]
    fn parses_cli_commands_help_rewrites_and_validation_errors() {
        // Subcommand trailing `help` rewrites to `--help` (exit 0 / !use_stderr()).
        for args in [
            vec!["sellaite", "desktop", "list-desktops", "help"],
            vec!["sellaite", "schema", "get-sdl", "help"],
            vec!["sellaite", "mcp", "serve-mcp", "help"],
            vec!["sellaite", "dashboard", "start-dashboard", "help"],
            vec![
                "sellaite",
                "--output",
                "table",
                "desktop",
                "create-note",
                "help",
            ],
        ] {
            let err = parse_cli_from(args.clone()).err().expect("expected help");
            assert_eq!(err.kind(), ErrorKind::DisplayHelp, "{args:?}");
            assert!(!err.use_stderr(), "{args:?}");
        }

        // Unknown subcommands keep failing with a stderr usage error.
        let bad_help = parse_cli_from(["sellaite", "desktop", "unknown", "help"])
            .err()
            .unwrap();
        assert!(bad_help.use_stderr());

        // Valid command and parameter parsing, including file:// parameters.
        let dir = tempfile::tempdir().unwrap();
        let note_file = dir.path().join("note.txt");
        std::fs::write(&note_file, "  check staging first \n").unwrap();
        let novnc_path_file = dir.path().join("novnc-path.txt");
        std::fs::write(&novnc_path_file, "/custom/novnc\n").unwrap();

        let cli = parse_cli_from([
            "sellaite",
            "--output",
            "table",
            "--debug",
            "desktop",
            "create-note",
            "--desktop-id",
            "Ab12Cd",
            "--text",
            &format!("file://{}", note_file.display()),
        ])
        .unwrap();
        assert_eq!(cli.output, Output::Table);
        assert!(cli.debug);
        match cli.command {
            Command::Desktop {
                command: DesktopCommand::CreateNote { desktop_id, text },
            } => {
                assert_eq!(desktop_id, "Ab12Cd");
                assert_eq!(text, "check staging first");
            }
            _ => panic!("unexpected command variant"),
        }

        let dash = parse_cli_from([
            "sellaite",
            "dashboard",
            "start-dashboard",
            "--address",
            "[::1]:8730",
            "--novnc-dir",
            &format!("file://{}", novnc_path_file.display()),
            "--public-origins",
            "https://Box.Example.ts.net:443/",
            "--allowed-logins",
            "owner@example.com",
            "--no-token",
        ])
        .unwrap();
        match dash.command {
            Command::Dashboard {
                command:
                    DashboardCommand::StartDashboard {
                        address,
                        novnc_dir,
                        public_origins,
                        allowed_logins,
                        token_file,
                        no_token,
                        token: _,
                    },
            } => {
                assert_eq!(address, "[::1]:8730".parse().unwrap());
                assert_eq!(novnc_dir, std::path::PathBuf::from("/custom/novnc"));
                assert_eq!(public_origins, vec!["https://box.example.ts.net"]);
                assert_eq!(allowed_logins, Some(vec!["owner@example.com".to_string()]));
                assert!(token_file.is_none());
                assert!(no_token);
            }
            _ => panic!("unexpected command variant"),
        }

        // The last one of a pair of opposite flags wins.
        let token = |flags: &[&str]| {
            let args = ["sellaite", "dashboard", "start-dashboard"];
            match parse_cli_from(args.iter().chain(flags)).unwrap().command {
                Command::Dashboard {
                    command: DashboardCommand::StartDashboard { no_token, .. },
                } => !no_token,
                _ => panic!("unexpected command variant"),
            }
        };
        assert!(token(&[]));
        assert!(token(&["--token"]));
        assert!(token(&["--no-token", "--token"]));
        assert!(!token(&["--token", "--no-token"]));
        assert!(token(&["--token", "--token-file", "/tmp/tok"]));
        let debug = |flags: &[&str]| {
            let args = ["sellaite", "desktop", "list-desktops"];
            parse_cli_from(args.iter().chain(flags)).unwrap().debug
        };
        assert!(!debug(&[]));
        assert!(debug(&["--no-debug", "--debug"]));
        assert!(!debug(&["--debug", "--no-debug"]));

        let serve = |flags: &[&str]| {
            let args = ["sellaite", "mcp", "serve-mcp"];
            match parse_cli_from(args.iter().chain(flags))?.command {
                Command::Mcp {
                    command:
                        McpCommand::ServeMcp {
                            approval_timeout_ms,
                            approval_probe_failure,
                        },
                } => Ok((approval_timeout_ms, approval_probe_failure)),
                _ => panic!("unexpected command variant"),
            }
        };
        let defaults = serve(&[]).unwrap_or_else(|e: clap::Error| panic!("{e}"));
        assert_eq!(defaults, (60_000, ProbeFailure::Allow));
        for (value, parsed) in [
            ("allow", ProbeFailure::Allow),
            ("approve", ProbeFailure::Approve),
            ("error", ProbeFailure::Error),
        ] {
            let flags = [
                "--approval-timeout-ms",
                "250",
                "--approval-probe-failure",
                value,
            ];
            assert!(serve(&flags).is_ok_and(|options| options == (250, parsed)));
        }
        assert!(serve(&["--approval-timeout-ms", "0"]).is_err());
        assert!(serve(&["--approval-probe-failure", "deny"]).is_err());

        // Validation errors report to stderr (maps to EXIT_USAGE = 252).
        let long_note = "x".repeat(2001);
        for invalid in [
            vec![
                "sellaite",
                "desktop",
                "create-note",
                "--desktop-id",
                "bad",
                "--text",
                "hi",
            ],
            vec![
                "sellaite",
                "desktop",
                "create-note",
                "--desktop-id",
                "Ab12Cd",
                "--text",
                "   ",
            ],
            vec![
                "sellaite",
                "desktop",
                "create-note",
                "--desktop-id",
                "Ab12Cd",
                "--text",
                &long_note,
            ],
            vec![
                "sellaite",
                "dashboard",
                "start-dashboard",
                "--address",
                "0.0.0.0:8730",
            ],
            vec![
                "sellaite",
                "dashboard",
                "start-dashboard",
                "--public-origins",
                "https://box.example.ts.net",
            ],
            vec![
                "sellaite",
                "dashboard",
                "start-dashboard",
                "--allowed-logins",
                "   ",
            ],
            vec![
                "sellaite",
                "dashboard",
                "start-dashboard",
                "--no-token",
                "--token-file",
                "/tmp/tok",
            ],
        ] {
            let err = parse_cli_from(invalid.clone())
                .err()
                .expect("expected CLI validation failure");
            assert!(err.use_stderr(), "{invalid:?}");
        }
    }
}
