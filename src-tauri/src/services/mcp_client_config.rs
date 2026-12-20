use crate::{mcp_runtime::McpStdioLaunchSpec, models::AppError};
use serde::Serialize;
const MCP_HTTP_CLIENT_HOST_PLACEHOLDER: &str = "<FSTTY_HOST_IP>";
pub use fstty_core::mcp_transport::Client as McpClientTarget;
pub(crate) fn build_mcp_http_client_config(
    http_port: u16,
    token: &str,
    client_target: McpClientTarget,
) -> Result<String, AppError> {
    let url = format!("http://{MCP_HTTP_CLIENT_HOST_PLACEHOLDER}:{http_port}/mcp");
    let authorization = format!("Bearer {token}");
    match client_target {
        McpClientTarget::Codex => Ok(format!(
            "[mcp_servers.fstty]\nurl = {}\nhttp_headers = {{ Authorization = {} }}",
            toml_string(&url),
            toml_string(&authorization)
        )),
        McpClientTarget::VsCode => pretty_json(&serde_json::json!({
            "servers": {
                "fstty": {
                    "type": "http",
                    "url": url,
                    "headers": { "Authorization": authorization }
                }
            }
        })),
        McpClientTarget::GeminiCli => pretty_json(&serde_json::json!({
            "mcpServers": {
                "fstty": {
                    "httpUrl": url,
                    "headers": { "Authorization": authorization }
                }
            }
        })),
        McpClientTarget::Claude => pretty_json(&serde_json::json!({
            "mcpServers": {
                "fstty": {
                    "type": "http",
                    "url": url,
                    "headers": { "Authorization": authorization }
                }
            }
        })),
        McpClientTarget::Dsh => build_dsh_http_client_config(&url, &authorization),
        McpClientTarget::GenericJson | McpClientTarget::Cursor => pretty_json(&serde_json::json!({
            "mcpServers": {
                "fstty": {
                    "url": url,
                    "headers": { "Authorization": authorization }
                }
            }
        })),
    }
}

pub(crate) fn build_mcp_stdio_client_config(
    launch: &McpStdioLaunchSpec,
    client_target: McpClientTarget,
) -> Result<String, AppError> {
    let command = &launch.command;
    let args = &launch.args;
    match client_target {
        McpClientTarget::Codex => Ok(format!(
            "[mcp_servers.fstty]\ncommand = {}\nargs = [{}]",
            toml_string(command),
            args.iter()
                .map(|argument| toml_string(argument))
                .collect::<Vec<_>>()
                .join(", ")
        )),
        McpClientTarget::VsCode => pretty_json(&serde_json::json!({
            "servers": {
                "fstty": {
                    "type": "stdio",
                    "command": command,
                    "args": args
                }
            }
        })),
        McpClientTarget::Dsh => build_dsh_stdio_client_config(launch),
        McpClientTarget::GenericJson
        | McpClientTarget::Claude
        | McpClientTarget::Cursor
        | McpClientTarget::GeminiCli => pretty_json(&serde_json::json!({
            "mcpServers": {
                "fstty": {
                    "command": command,
                    "args": args
                }
            }
        })),
    }
}

fn build_dsh_stdio_client_config(launch: &McpStdioLaunchSpec) -> Result<String, AppError> {
    let command = yaml_json_value(&launch.command)?;
    let args = yaml_json_value(&launch.args)?;
    Ok(format!(
        "- insert:\n    - id: mcp-fstty\n      name: '@deepseek-ai/dsh-mcp-client'\n      config:\n        serverName: fstty\n        transport: stdio\n        command: {command}\n        args: {args}"
    ))
}

fn build_dsh_http_client_config(url: &str, authorization: &str) -> Result<String, AppError> {
    let url = yaml_json_value(url)?;
    let authorization = yaml_json_value(authorization)?;
    Ok(format!(
        "- insert:\n    - id: mcp-fstty\n      name: '@deepseek-ai/dsh-mcp-client'\n      config:\n        serverName: fstty\n        transport: streamable-http\n        url: {url}\n        headers:\n          Authorization: {authorization}"
    ))
}

fn yaml_json_value<T: Serialize + ?Sized>(value: &T) -> Result<String, AppError> {
    serde_json::to_string(value)
        .map_err(|_| AppError::Internal("无法生成 dsh MCP 客户端配置".to_owned()))
}

fn pretty_json(value: &impl Serialize) -> Result<String, AppError> {
    serde_json::to_string_pretty(value)
        .map_err(|_| AppError::Internal("无法生成 MCP 客户端配置".to_owned()))
}

fn toml_string(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len() + 2);
    encoded.push('"');
    for character in value.chars() {
        match character {
            '\\' => encoded.push_str("\\\\"),
            '"' => encoded.push_str("\\\""),
            '\n' => encoded.push_str("\\n"),
            '\r' => encoded.push_str("\\r"),
            '\t' => encoded.push_str("\\t"),
            character if character.is_control() => {
                use std::fmt::Write;
                let _ = write!(encoded, "\\u{:04X}", character as u32);
            }
            character => encoded.push(character),
        }
    }
    encoded.push('"');
    encoded
}
