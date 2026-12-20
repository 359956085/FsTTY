use crate::mcp_transfer::{http_base_url, McpTransferRuntime};
#[cfg(test)]
use crate::models::McpGroupPermission;
use crate::models::{AppSettings, Language, StoredSession};
use crate::services::RuntimeServices as AppState;
#[cfg(test)]
use axum::http::{header, HeaderMap, StatusCode};
use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use rmcp::schemars;
use rmcp::{
    handler::server::{
        router::tool::ToolRouter,
        tool::{Extension, InputResponses as ToolInputResponses, RequestState, ToolCallContext},
        wrapper::Parameters,
    },
    model::*,
    service::RequestContext,
    tool, tool_handler, tool_router, ErrorData as McpError, RoleServer, ServerHandler,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::borrow::Cow;
use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
#[cfg(test)]
use tokio::sync::RwLock;
#[cfg(test)]
use tokio_util::sync::CancellationToken;
#[cfg(test)]
use uuid::Uuid;
#[cfg(test)]
use zeroize::Zeroizing;

const CONNECTION_IDLE: Duration = Duration::from_secs(300);
const MAX_COMMAND_BYTES: usize = 64 * 1024;
const MAX_COMMAND_TIMEOUT_SECONDS: u64 = 1800;
mod access;
mod audit;
mod catalog;
#[cfg(test)]
mod compatibility_tests;
mod connection_cache;
mod http;
mod rate_limit;
mod result;
mod roots;
mod search;
#[cfg(test)]
mod stdio_regression_tests;

use access::{
    authorized_command_session, authorized_session_context, command_policy_response,
    current_mcp_settings, mcp_access_error, mcp_error, permission,
};
pub(crate) use access::{authorized_session, McpAccessError, McpTransport, Permission};
#[cfg(test)]
use access::{localized_access_error, localized_unsupported_syntax_error, AccessIssue};
use audit::{command_audit_input, redact_audit_value, write_file_audit_input, AuditGuard};
use catalog::permission_guide_response;
#[cfg(test)]
use catalog::{guide_permission_for_tool, supported_guide_tools, GUIDE_PERMISSIONS};
pub use catalog::{mcp_agent_prompt, permission_catalog, McpPermissionCatalogEntry};
use connection_cache::{CacheLookup, ConnectionCache, ConnectionLease};
pub use http::{get_http_token, get_or_create_http_token, rotate_http_token, McpHttpRuntime};
#[cfg(test)]
use http::{http_bind_address, http_server_config, validate_http_headers, RunningMcpHttp};
use rate_limit::ToolRateLimit;
use result::{
    business_error, finish_tool_error, json_result, remote_file_name, structured_json_result,
    tool_error, transfer_link_result,
};
#[cfg(test)]
use roots::rooted_candidate;
use roots::{LocalTransfer, PendingRoots};
#[cfg(test)]
use search::{
    default_search_scan_bytes, RemoteFileSearchMatch, RemoteFileSearchResult,
    MAX_SEARCH_RESPONSE_BYTES,
};
use search::{
    search_json_result, search_remote_text, validate_search_remote_file_args,
    RemoteFileSearchInput, SearchRemoteFileArgs,
};

pub(crate) async fn run_stdio(
    directory: std::path::PathBuf,
    settings: crate::services::SettingsService,
) -> Result<(), String> {
    let state = AppState::for_stdio(directory, settings);
    use rmcp::{transport::stdio, ServiceExt};
    let service = McpService::new(state, McpTransport::Stdio)
        .serve(stdio())
        .await
        .map_err(|error| error.to_string())?;
    service
        .waiting()
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}

#[derive(Clone)]
pub struct McpService {
    state: AppState,
    connections: ConnectionCache,
    transport: McpTransport,
    transfer_runtime: Option<McpTransferRuntime>,
    tool_router: ToolRouter<Self>,
    pending_roots: PendingRoots,
    rate_limit: ToolRateLimit,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct SessionArgs {
    session_id: String,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ListFilesArgs {
    session_id: String,
    path: String,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ReadFileArgs {
    session_id: String,
    path: String,
    #[serde(default)]
    offset: u64,
    /// 单次读取字节数，范围为 1–1048576，默认 1048576。
    #[serde(default = "default_read_limit")]
    limit: usize,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct CommandArgs {
    session_id: String,
    command: String,
    /// 命令超时秒数，默认 60，执行时限制在 1–1800 秒。
    #[serde(default = "default_timeout")]
    timeout_seconds: u64,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct WriteFileArgs {
    session_id: String,
    path: String,
    content: String,
    #[serde(default)]
    base64: bool,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct CreateDirectoryArgs {
    session_id: String,
    parent_path: String,
    name: String,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct RenameArgs {
    session_id: String,
    path: String,
    new_name: String,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct MoveArgs {
    session_id: String,
    source_path: String,
    target_directory: String,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct DeleteArgs {
    session_id: String,
    path: String,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct LocalTransferArgs {
    session_id: String,
    local_path: String,
    remote_path: String,
    #[serde(flatten, skip_serializing)]
    #[schemars(skip)]
    extra: JsonObject,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct DownloadLinkArgs {
    session_id: String,
    remote_path: String,
}

#[derive(Debug, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct UploadLinkArgs {
    session_id: String,
    remote_directory: String,
}

#[derive(Debug, Default, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct PermissionGuideArgs {
    /// 要查询的工具名称，省略时返回权限指南总览。
    #[serde(default)]
    tool_name: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SafeSession {
    id: String,
    name: String,
    host: String,
    port: u16,
    username: String,
    group: String,
    tags: Vec<String>,
    auth_kind: &'static str,
}

fn default_timeout() -> u64 {
    60
}

fn validate_command_input(command: &str, timeout_seconds: u64) -> Result<Duration, &'static str> {
    if command.trim().is_empty() || command.len() > MAX_COMMAND_BYTES {
        return Err("命令为空或过长");
    }
    Ok(Duration::from_secs(
        timeout_seconds.clamp(1, MAX_COMMAND_TIMEOUT_SECONDS),
    ))
}

fn default_read_limit() -> usize {
    1024 * 1024
}

fn simplify_input_schema(schema: &mut JsonObject) {
    // Some MCP clients accept only a subset of JSON Schema. Deserialization and
    // tool handlers still enforce the original constraints.
    for key in [
        "$schema",
        "format",
        "minimum",
        "maximum",
        "minLength",
        "maxLength",
    ] {
        schema.remove(key);
    }
    if let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut) {
        for property in properties.values_mut().filter_map(Value::as_object_mut) {
            simplify_input_schema(property);
        }
    }
}

#[tool_router]
impl McpService {
    pub(crate) fn new(state: AppState, transport: McpTransport) -> Self {
        let mut tool_router = Self::compatible_tool_router();
        tool_router.remove_route("create_remote_file_download_link");
        tool_router.remove_route("create_remote_file_upload_link");
        Self {
            state,
            connections: ConnectionCache::default(),
            transport,
            transfer_runtime: None,
            tool_router,
            pending_roots: PendingRoots::default(),
            rate_limit: ToolRateLimit::default(),
        }
    }

    fn new_http(state: AppState, transfer_runtime: McpTransferRuntime) -> Self {
        let mut tool_router = Self::compatible_tool_router();
        tool_router.remove_route("upload_local_file");
        tool_router.remove_route("download_remote_file");
        Self {
            state,
            connections: ConnectionCache::default(),
            transport: McpTransport::Http,
            transfer_runtime: Some(transfer_runtime),
            tool_router,
            pending_roots: PendingRoots::default(),
            rate_limit: ToolRateLimit::default(),
        }
    }

    fn compatible_tool_router() -> ToolRouter<Self> {
        let mut router = Self::tool_router();
        for route in router.map.values_mut() {
            let schema = Arc::make_mut(&mut route.attr.input_schema);
            simplify_input_schema(schema);
            if route.attr.name == "get_permission_guide" {
                if let Some(tool_name) = schema
                    .get_mut("properties")
                    .and_then(|properties| properties.get_mut("toolName"))
                    .and_then(Value::as_object_mut)
                {
                    tool_name.insert("type".to_owned(), json!("string"));
                    if tool_name.get("default") == Some(&Value::Null) {
                        tool_name.remove("default");
                    }
                }
            }
        }
        router
    }

    fn audit<T: Serialize>(
        &self,
        tool: &'static str,
        session_id: Option<&str>,
        input: &T,
    ) -> AuditGuard {
        let input = current_mcp_settings(&self.state)
            .ok()
            .filter(|settings| settings.record_mcp_tool_inputs)
            .and_then(|_| serde_json::to_value(input).ok().map(redact_audit_value));
        self.audit_guard(tool, session_id, input)
    }

    fn audit_write_file(&self, args: &WriteFileArgs) -> AuditGuard {
        // 开关关闭时不计算正文摘要，避免默认路径承担大文件哈希开销。
        let input = current_mcp_settings(&self.state)
            .ok()
            .filter(|settings| settings.record_mcp_tool_inputs)
            .map(|_| {
                write_file_audit_input(&args.session_id, &args.path, &args.content, args.base64)
            });
        self.audit_guard("write_remote_file", Some(&args.session_id), input)
    }

    fn audit_guard(
        &self,
        tool: &'static str,
        session_id: Option<&str>,
        input: Option<Value>,
    ) -> AuditGuard {
        AuditGuard::new(
            self.state.mcp_audit_service.clone(),
            self.transport.as_str(),
            tool,
            session_id.map(ToOwned::to_owned),
            input,
        )
    }

    fn operation_lock(
        &self,
        session_id: &str,
    ) -> Result<crate::services::McpOperationLock, McpError> {
        self.state
            .mcp_operation_lock_service
            .try_lock(session_id)
            .map_err(|message| business_error(McpError::invalid_request(message, None)))
    }

    #[tool(
        description = "按 FsTTY 当前语言返回 MCP 工具所需权限和设置步骤",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true
        )
    )]
    async fn get_permission_guide(
        &self,
        Parameters(args): Parameters<PermissionGuideArgs>,
    ) -> Result<CallToolResult, McpError> {
        let audit = self.audit("get_permission_guide", None, &args);
        let settings = self.settings()?;
        let response = permission_guide_response(&settings.language, args.tool_name)
            .map_err(|message| business_error(McpError::invalid_params(message, None)))?;
        audit.succeed();
        Ok(structured_json_result(&response))
    }

    #[tool(
        description = "列出已授权的 FsTTY SSH 会话，不返回凭据或私钥路径",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true
        )
    )]
    async fn list_sessions(&self) -> Result<CallToolResult, McpError> {
        let audit = self.audit("list_sessions", None, &json!({}));
        let settings = self.settings()?;
        if !self.transport.is_enabled(&settings) {
            return Ok(tool_error("MCP 服务未启用"));
        }
        let mut store = self.state.session_service.lock().await;
        let sessions: Vec<crate::models::SessionProfile> = match self.transport {
            McpTransport::Stdio => store
                .current_sessions()
                .map_err(mcp_error)?
                .into_iter()
                .map(Into::into)
                .collect(),
            McpTransport::Http => store
                .list_groups(&self.state.credential_service)
                .await
                .map_err(mcp_error)?
                .into_iter()
                .flat_map(|group| group.sessions)
                .collect(),
        };
        drop(store);
        let permissions = self
            .state
            .mcp_command_policy_service
            .lock()
            .map_err(|_| McpError::internal_error("MCP 策略服务锁定失败", None))?
            .list_permissions()
            .map_err(mcp_error)?;
        let sessions: Vec<_> = sessions
            .into_iter()
            .filter(|session| permission(&permissions, &session.group).is_some())
            .map(|session| SafeSession {
                id: session.id,
                name: session.name,
                host: session.host,
                port: session.port,
                username: session.username,
                group: session.group,
                tags: session.tags,
                auth_kind: match session.auth {
                    crate::models::SessionAuth::Password => "password",
                    crate::models::SessionAuth::PrivateKey { .. } => "privateKey",
                },
            })
            .collect();
        audit.succeed();
        Ok(json_result(&sessions))
    }

    #[tool(
        description = "读取远程主机 CPU、内存、磁盘、网络和系统状态",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true
        )
    )]
    async fn get_device_status(
        &self,
        Parameters(args): Parameters<SessionArgs>,
    ) -> Result<CallToolResult, McpError> {
        let audit = self.audit("get_device_status", Some(&args.session_id), &args);
        let connection = self
            .authorized_connection(&args.session_id, Permission::Access)
            .await?;
        let status = self
            .state
            .device_service
            .status(&self.state.connection_manager, &connection)
            .await
            .map_err(mcp_error)?;
        audit.succeed();
        Ok(json_result(&status))
    }

    #[tool(
        description = "列出远程目录",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true
        )
    )]
    async fn list_remote_files(
        &self,
        Parameters(args): Parameters<ListFilesArgs>,
    ) -> Result<CallToolResult, McpError> {
        let audit = self.audit("list_remote_files", Some(&args.session_id), &args);
        let connection = self
            .authorized_connection(&args.session_id, Permission::FileRead)
            .await?;
        let files = self
            .state
            .connection_manager
            .list_files(&connection, &args.path)
            .await
            .map_err(mcp_error)?;
        audit.succeed();
        Ok(json_result(&files))
    }

    #[tool(
        description = "分页读取远程文件，非 UTF-8 内容使用 Base64 返回",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true
        )
    )]
    async fn read_remote_file(
        &self,
        Parameters(args): Parameters<ReadFileArgs>,
    ) -> Result<CallToolResult, McpError> {
        let audit = self.audit("read_remote_file", Some(&args.session_id), &args);
        let connection = self
            .authorized_connection(&args.session_id, Permission::FileRead)
            .await?;
        let bytes = self
            .state
            .connection_manager
            .read_remote_file(&connection, &args.path, args.offset, args.limit)
            .await
            .map_err(mcp_error)?;
        let value = match String::from_utf8(bytes.clone()) {
            Ok(text) => json!({"encoding": "utf8", "content": text, "bytes": bytes.len()}),
            Err(_) => {
                json!({"encoding": "base64", "content": BASE64_STANDARD.encode(&bytes), "bytes": bytes.len()})
            }
        };
        audit.succeed();
        Ok(json_result(&value))
    }

    #[tool(
        description = "按关键词扫描远程文本文件；beforeLines/afterLines 为 0–50，maxMatches 为 1–50，单行最多 2048 字符，单次最多扫描 16 MiB，响应最多 8 MiB",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true
        )
    )]
    async fn search_remote_file(
        &self,
        Parameters(args): Parameters<SearchRemoteFileArgs>,
    ) -> Result<CallToolResult, McpError> {
        let audit = self.audit("search_remote_file", Some(&args.session_id), &args);
        validate_search_remote_file_args(&args)
            .map_err(|message| business_error(McpError::invalid_params(message, None)))?;
        let connection = self
            .authorized_connection(&args.session_id, Permission::FileRead)
            .await?;
        let window = self
            .state
            .connection_manager
            .read_remote_file_window(
                &connection,
                &args.path,
                args.offset,
                args.tail,
                args.scan_bytes,
            )
            .await
            .map_err(mcp_error)?;
        let result = search_remote_text(RemoteFileSearchInput {
            content: &window.content,
            start_offset: window.offset,
            file_size: window.file_size,
            starts_at_line_boundary: window.starts_at_line_boundary,
            window_reaches_end: window.end_of_file,
            query: &args.query,
            case_sensitive: args.case_sensitive,
            before_lines: args.before_lines,
            after_lines: args.after_lines,
            max_matches: args.max_matches,
        });
        audit.succeed();
        Ok(search_json_result(result))
    }

    #[tool(
        description = "查询会话当前生效的命令规则和 Shell 语法限制；不连接 SSH",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true
        )
    )]
    async fn get_command_policy(
        &self,
        Parameters(args): Parameters<SessionArgs>,
    ) -> Result<CallToolResult, McpError> {
        let audit = self.audit("get_command_policy", Some(&args.session_id), &args);
        let (_, access, _) = authorized_session_context(
            &self.state,
            self.transport,
            &args.session_id,
            Permission::Command,
        )
        .await
        .map_err(mcp_access_error)?;
        let response = command_policy_response(&args.session_id, &access);
        audit.succeed();
        Ok(structured_json_result(&response))
    }

    #[tool(
        description = "执行非交互式远程 Shell 命令；执行前调用 get_command_policy 查询限制",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false
        )
    )]
    async fn execute_command(
        &self,
        Parameters(args): Parameters<CommandArgs>,
    ) -> Result<CallToolResult, McpError> {
        let audit_input =
            command_audit_input(&args.session_id, &args.command, args.timeout_seconds);
        let audit = self.audit("execute_command", Some(&args.session_id), &audit_input);
        let timeout = match validate_command_input(&args.command, args.timeout_seconds) {
            Ok(timeout) => timeout,
            Err(message) => return Ok(tool_error(message)),
        };
        let connection = self
            .authorized_command_connection(&args.session_id, &args.command)
            .await?;
        let _operation_lock = self.operation_lock(&args.session_id)?;
        let started = Instant::now();
        let output = self
            .state
            .connection_manager
            .exec_command(&connection, &args.command, timeout)
            .await
            .map_err(mcp_error)?;
        let result = json_result(&json!({
            "stdout": String::from_utf8_lossy(&output.stdout),
            "stderr": String::from_utf8_lossy(&output.stderr),
            "exitCode": output.exit_code,
            "durationMs": started.elapsed().as_millis(),
            "truncated": output.truncated,
        }));
        audit.succeed();
        Ok(result)
    }

    #[tool(
        description = "原子创建远程文件；目标已存在时拒绝覆盖",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false
        )
    )]
    async fn write_remote_file(
        &self,
        Parameters(args): Parameters<WriteFileArgs>,
    ) -> Result<CallToolResult, McpError> {
        let audit = self.audit_write_file(&args);
        let connection = self
            .authorized_connection(&args.session_id, Permission::FileWrite)
            .await?;
        let _operation_lock = self.operation_lock(&args.session_id)?;
        let content = if args.base64 {
            BASE64_STANDARD
                .decode(args.content.as_bytes())
                .map_err(|_| business_error(McpError::invalid_params("Base64 内容无效", None)))?
        } else {
            args.content.into_bytes()
        };
        self.state
            .connection_manager
            .write_remote_file_atomic(&connection, &args.path, &content)
            .await
            .map_err(mcp_error)?;
        audit.succeed();
        Ok(json_result(&json!({"written": content.len()})))
    }

    #[tool(
        description = "创建远程目录",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false
        )
    )]
    async fn create_remote_directory(
        &self,
        Parameters(args): Parameters<CreateDirectoryArgs>,
    ) -> Result<CallToolResult, McpError> {
        let audit = self.audit("create_remote_directory", Some(&args.session_id), &args);
        let connection = self
            .authorized_connection(&args.session_id, Permission::FileWrite)
            .await?;
        let _operation_lock = self.operation_lock(&args.session_id)?;
        self.state
            .connection_manager
            .create_remote_directory(&connection, &args.parent_path, &args.name)
            .await
            .map_err(mcp_error)?;
        audit.succeed();
        Ok(json_result(&json!({"ok": true})))
    }

    #[tool(
        description = "重命名远程文件或目录",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false
        )
    )]
    async fn rename_remote_entry(
        &self,
        Parameters(args): Parameters<RenameArgs>,
    ) -> Result<CallToolResult, McpError> {
        let audit = self.audit("rename_remote_entry", Some(&args.session_id), &args);
        let connection = self
            .authorized_connection(&args.session_id, Permission::FileWrite)
            .await?;
        let _operation_lock = self.operation_lock(&args.session_id)?;
        self.state
            .connection_manager
            .rename_remote_entry(&connection, &args.path, &args.new_name)
            .await
            .map_err(mcp_error)?;
        audit.succeed();
        Ok(json_result(&json!({"ok": true})))
    }

    #[tool(
        description = "移动远程文件或目录",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false
        )
    )]
    async fn move_remote_entry(
        &self,
        Parameters(args): Parameters<MoveArgs>,
    ) -> Result<CallToolResult, McpError> {
        let audit = self.audit("move_remote_entry", Some(&args.session_id), &args);
        let connection = self
            .authorized_connection(&args.session_id, Permission::FileWrite)
            .await?;
        let _operation_lock = self.operation_lock(&args.session_id)?;
        self.state
            .connection_manager
            .move_remote_entry(&connection, &args.source_path, &args.target_directory)
            .await
            .map_err(mcp_error)?;
        audit.succeed();
        Ok(json_result(&json!({"ok": true})))
    }

    #[tool(
        description = "递归删除远程文件或目录",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false
        )
    )]
    async fn delete_remote_entry(
        &self,
        Parameters(args): Parameters<DeleteArgs>,
    ) -> Result<CallToolResult, McpError> {
        let audit = self.audit("delete_remote_entry", Some(&args.session_id), &args);
        let connection = self
            .authorized_connection(&args.session_id, Permission::FileDelete)
            .await?;
        let _operation_lock = self.operation_lock(&args.session_id)?;
        self.state
            .connection_manager
            .delete_remote_entry(&connection, &args.path)
            .await
            .map_err(mcp_error)?;
        audit.succeed();
        Ok(json_result(&json!({"ok": true})))
    }

    #[tool(
        description = "为远程普通文件创建 5 分钟有效的 HTTP 下载链接；链接本身即凭据，支持单区间断点续传",
        annotations(
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = false
        )
    )]
    async fn create_remote_file_download_link(
        &self,
        Parameters(args): Parameters<DownloadLinkArgs>,
        Extension(parts): Extension<axum::http::request::Parts>,
    ) -> Result<CallToolResult, McpError> {
        let audit = self.audit(
            "create_remote_file_download_link",
            Some(&args.session_id),
            &args,
        );
        let runtime = self
            .transfer_runtime
            .as_ref()
            .ok_or_else(|| McpError::invalid_request("当前传输不支持 HTTP 下载链接", None))?;
        let base_url = http_base_url(&parts.headers, runtime.port())
            .map_err(|error| McpError::invalid_request(error.to_string(), None))?;
        let connection = self
            .authorized_connection(&args.session_id, Permission::FileTransfer)
            .await?;
        let (remote_path, size) = self
            .state
            .connection_manager
            .remote_file_info(&connection, &args.remote_path)
            .await
            .map_err(mcp_error)?;
        let file_name = remote_file_name(&remote_path)?;
        let link = runtime
            .issue_download(&base_url, args.session_id, remote_path, file_name.clone())
            .await
            .map_err(mcp_error)?;
        let structured = json!({
            "downloadUrl": link.url,
            "fileName": file_name,
            "size": size,
            "expiresInSeconds": link.expires_in_seconds,
            "expiresAtUnixMs": link.expires_at_unix_ms,
            "supportsSingleRange": true,
        });
        let resource = Resource::new(
            structured["downloadUrl"]
                .as_str()
                .expect("下载地址应为字符串"),
            structured["fileName"].as_str().expect("文件名应为字符串"),
        )
        .with_title("FsTTY 远程文件下载")
        .with_description("5 分钟有效；链接本身即凭据")
        .with_mime_type("application/octet-stream")
        .with_size(size);
        let message = format!(
            "下载链接（5 分钟有效，可顺序重试）：{}\n链接本身即凭据，请勿转发。",
            structured["downloadUrl"]
                .as_str()
                .expect("下载地址应为字符串")
        );
        audit.succeed();
        Ok(transfer_link_result(resource, message, structured))
    }

    #[tool(
        description = "为远程目录创建 5 分钟有效的一次性 HTTP 上传链接；可打开网页选择文件，或向文件名路径执行原始 PUT",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false
        )
    )]
    async fn create_remote_file_upload_link(
        &self,
        Parameters(args): Parameters<UploadLinkArgs>,
        Extension(parts): Extension<axum::http::request::Parts>,
    ) -> Result<CallToolResult, McpError> {
        let audit = self.audit(
            "create_remote_file_upload_link",
            Some(&args.session_id),
            &args,
        );
        let runtime = self
            .transfer_runtime
            .as_ref()
            .ok_or_else(|| McpError::invalid_request("当前传输不支持 HTTP 上传链接", None))?;
        let base_url = http_base_url(&parts.headers, runtime.port())
            .map_err(|error| McpError::invalid_request(error.to_string(), None))?;
        let connection = self
            .authorized_connection(&args.session_id, Permission::FileTransfer)
            .await?;
        let remote_directory = self
            .state
            .connection_manager
            .remote_directory_path(&connection, &args.remote_directory)
            .await
            .map_err(mcp_error)?;
        let link = runtime
            .issue_upload(&base_url, args.session_id, remote_directory.clone())
            .await
            .map_err(mcp_error)?;
        let put_url_template = format!("{}/{{percentEncodedFileName}}", link.url);
        let structured = json!({
            "uploadPageUrl": link.url,
            "putUrlTemplate": put_url_template,
            "remoteDirectory": remote_directory,
            "expiresInSeconds": link.expires_in_seconds,
            "expiresAtUnixMs": link.expires_at_unix_ms,
            "overwrite": false,
        });
        let resource = Resource::new(
            structured["uploadPageUrl"]
                .as_str()
                .expect("上传地址应为字符串"),
            "FsTTY 文件上传",
        )
        .with_title("FsTTY 一次性文件上传")
        .with_description("5 分钟有效；首次成功后立即失效")
        .with_mime_type("text/html");
        let message = format!(
            "上传页面（5 分钟有效，首次成功后失效）：{}\n程序化上传：PUT {}\n链接本身即凭据，请勿转发。",
            structured["uploadPageUrl"]
                .as_str()
                .expect("上传地址应为字符串"),
            structured["putUrlTemplate"]
                .as_str()
                .expect("PUT 地址模板应为字符串")
        );
        audit.succeed();
        Ok(transfer_link_result(resource, message, structured))
    }

    #[tool(
        description = "将 MCP Roots 内的本地文件上传到远程路径",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false
        )
    )]
    async fn upload_local_file(
        &self,
        Parameters(args): Parameters<LocalTransferArgs>,
        context: RequestContext<RoleServer>,
        RequestState(state): RequestState,
        ToolInputResponses(responses): ToolInputResponses,
    ) -> Result<CallToolResponse, McpError> {
        self.transfer_local_file(LocalTransfer::Upload, args, context, state, responses)
            .await
    }

    #[tool(
        description = "将远程文件下载到 MCP Roots 内的本地路径",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false
        )
    )]
    async fn download_remote_file(
        &self,
        Parameters(args): Parameters<LocalTransferArgs>,
        context: RequestContext<RoleServer>,
        RequestState(state): RequestState,
        ToolInputResponses(responses): ToolInputResponses,
    ) -> Result<CallToolResponse, McpError> {
        self.transfer_local_file(LocalTransfer::Download, args, context, state, responses)
            .await
    }
}

impl McpService {
    #[allow(deprecated)] // Legacy clients still negotiate Roots. Modern clients use MRTR.
    async fn transfer_local_file(
        &self,
        transfer: LocalTransfer,
        args: LocalTransferArgs,
        context: RequestContext<RoleServer>,
        state: Option<String>,
        responses: Option<InputResponses>,
    ) -> Result<CallToolResponse, McpError> {
        let modern = is_modern(&context);
        let (tool, must_exist) = match transfer {
            LocalTransfer::Upload => ("upload_local_file", true),
            LocalTransfer::Download => ("download_remote_file", false),
        };
        let audit = || self.audit(tool, Some(&args.session_id), &args);
        let legacy_audit = (!modern).then(audit);
        if modern && !args.extra.is_empty() {
            return Err(McpError::invalid_params(
                "Unexpected file transfer arguments",
                None,
            ));
        }
        let requested = Path::new(&args.local_path);
        if !requested.is_absolute() {
            return Err(business_error(McpError::invalid_params(
                "本地路径必须是绝对路径",
                None,
            )));
        }
        if !context
            .client_capabilities()
            .is_some_and(|caps| caps.roots.is_some())
        {
            return Err(if modern {
                McpError::missing_required_client_capability(
                    ClientCapabilities::builder().enable_roots().build(),
                )
            } else {
                McpError::invalid_request("客户端未提供 Roots", None)
            });
        }
        let first_roots = if modern {
            match (state, responses) {
                (None, None) => {
                    return Ok(self.pending_roots.begin(transfer, &args).map_or_else(
                        || tool_error("等待 Roots 的请求已满，请稍后重试").into(),
                        Into::into,
                    ));
                }
                (Some(state), Some(responses)) => {
                    let roots = roots::decode_response(responses)?;
                    self.pending_roots.resume(&state, transfer, &args)?;
                    roots
                }
                _ => {
                    return Err(McpError::invalid_params(
                        "Roots continuation requires requestState and inputResponses",
                        None,
                    ))
                }
            }
        } else {
            roots::legacy_roots(&context).await?
        };

        let audit = legacy_audit.unwrap_or_else(audit);
        let validate_path = |roots: &ListRootsResult| {
            roots::rooted_path(roots, requested, must_exist).ok_or_else(|| {
                business_error(McpError::invalid_request("本地路径不在 MCP Roots 内", None))
            })
        };
        validate_path(&first_roots)?;
        let connection = self
            .authorized_connection(&args.session_id, Permission::FileTransfer)
            .await?;
        let _operation_lock = self.operation_lock(&args.session_id)?;
        // Recheck the canonical path immediately before I/O. Legacy clients can
        // also update their Roots while the server is acquiring the connection.
        let final_roots = if modern {
            first_roots
        } else {
            roots::legacy_roots(&context).await?
        };
        let local_path = validate_path(&final_roots)?;
        let manager = &self.state.connection_manager;
        let bytes = match transfer {
            LocalTransfer::Upload => {
                manager
                    .upload_file_quiet(&connection, &local_path, &args.remote_path)
                    .await
            }
            LocalTransfer::Download => {
                manager
                    .download_file_quiet(&connection, &args.remote_path, &local_path)
                    .await
            }
        }
        .map_err(mcp_error)?;
        audit.succeed();
        Ok(json_result(&json!({"bytes": bytes})).into())
    }

    fn settings(&self) -> Result<AppSettings, McpError> {
        current_mcp_settings(&self.state).map_err(mcp_error)
    }

    async fn authorized_connection(
        &self,
        session_id: &str,
        required: Permission,
    ) -> Result<ConnectionLease, McpError> {
        let session = authorized_session(&self.state, self.transport, session_id, required)
            .await
            .map_err(mcp_access_error)?;
        self.connection_for_session(session_id, session).await
    }

    async fn authorized_command_connection(
        &self,
        session_id: &str,
        command: &str,
    ) -> Result<ConnectionLease, McpError> {
        let session = authorized_command_session(&self.state, self.transport, session_id, command)
            .await
            .map_err(mcp_access_error)?;
        self.connection_for_session(session_id, session).await
    }

    async fn connection_for_session(
        &self,
        session_id: &str,
        session: StoredSession,
    ) -> Result<ConnectionLease, McpError> {
        let session_gate = self.connections.session_gate(session_id).await;
        let mut gate = session_gate.lock().await;
        // Old leases can finish; changing back to a previous target starts a fresh generation.
        let cache_key = gate.key_for(&session).to_owned();
        match self.connections.lookup(&cache_key, CONNECTION_IDLE) {
            CacheLookup::Reusable(connection_id) => {
                let valid = matches!(
                    self.state
                        .connection_manager
                        .session_id(&connection_id)
                        .await,
                    Ok(owner) if owner == session_id
                );
                if valid {
                    return Ok(connection_id);
                }
                // 界面断开连接后，MCP 缓存可能暂时保留旧 ID；只删除仍匹配的条目。
                self.connections
                    .remove_if_matches(&cache_key, &connection_id);
            }
            CacheLookup::Expired(connection_id) => {
                // 先从缓存移除，再在锁外断开，避免慢网络阻塞其他会话。
                self.state
                    .connection_manager
                    .close_connections([connection_id].into_iter().collect())
                    .await;
            }
            CacheLookup::Missing => {}
        }
        let connection = self
            .state
            .connection_manager
            .connect_headless(session, &self.state.credential_service)
            .await
            .map_err(mcp_error)?;
        let lease = self.connections.insert(cache_key, connection.connection_id);
        let expiry = self.connections.idle_expiry(&lease, CONNECTION_IDLE);
        let connection_manager = self.state.connection_manager.clone();
        tokio::spawn(async move {
            if let Some(expired) = expiry.await {
                connection_manager
                    .close_connections([expired].into_iter().collect())
                    .await;
            }
        });
        Ok(lease)
    }
}

fn is_modern(context: &RequestContext<RoleServer>) -> bool {
    context
        .protocol_version()
        .is_some_and(|version| version >= ProtocolVersion::V_2026_07_28)
}

fn server_identity() -> Implementation {
    Implementation::new("FsTTY", env!("CARGO_PKG_VERSION"))
}

fn response_meta(context: &RequestContext<RoleServer>) -> Option<MetaObject> {
    is_modern(context).then(|| {
        let mut meta = MetaObject::default();
        meta.insert(
            "io.modelcontextprotocol/serverInfo".to_owned(),
            json!(server_identity()),
        );
        meta
    })
}

fn check_cursor(request: Option<PaginatedRequestParams>) -> Result<(), McpError> {
    if request.is_some_and(|request| request.cursor.is_some()) {
        return Err(McpError::invalid_params("Invalid pagination cursor", None));
    }
    Ok(())
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for McpService {
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let name = request.name.as_ref();
        let Some(route) = self
            .tool_router
            .map
            .get(name)
            .filter(|_| self.tool_router.get(name).is_some())
        else {
            return Err(McpError::invalid_params("tool not found", None));
        };
        if let Err(wait) = self.rate_limit.take() {
            let mut result =
                tool_error("MCP 工具调用过于频繁，请稍后重试").with_meta(response_meta(&context));
            result.structured_content = Some(
                json!({"reason": "rateLimited", "retryAfterMs": wait.as_nanos().div_ceil(1_000_000)}),
            );
            return Ok(result.into());
        }
        let modern = is_modern(&context);
        let meta = response_meta(&context);
        let call = ToolCallContext::new(self, request, context);
        // Keep malformed arguments as RPC errors. The SDK router's default call
        // would translate parameter decoding failures to tool errors as well.
        let mut response = match (route.call)(call).await {
            Ok(result) => Ok(result),
            Err(error) => finish_tool_error(error, modern),
        }?;
        if let Some(meta) = meta {
            match &mut response {
                CallToolResponse::Complete(result) => {
                    result.meta.get_or_insert_default().0.extend(meta.0);
                }
                CallToolResponse::InputRequired(result) => {
                    result.meta.get_or_insert_default().0.extend(meta.0);
                }
                _ => {}
            }
        }
        Ok(response)
    }

    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        const HTTP_VERSIONS: &[ProtocolVersion] = &[
            ProtocolVersion::V_2025_03_26,
            ProtocolVersion::V_2025_06_18,
            ProtocolVersion::V_2025_11_25,
            ProtocolVersion::V_2026_07_28,
        ];
        Cow::Borrowed(match self.transport {
            McpTransport::Stdio => ProtocolVersion::KNOWN_VERSIONS,
            McpTransport::Http => HTTP_VERSIONS,
        })
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        check_cursor(request)?;
        // rmcp supplies private, zero-TTL hints on modern complete results.
        let mut result = ListToolsResult::with_all_items(self.tool_router.list_all());
        result.meta = response_meta(&context);
        Ok(result)
    }

    async fn list_resources(
        &self,
        request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        check_cursor(request)?;
        Ok(ListResourcesResult {
            meta: response_meta(&context),
            ..Default::default()
        })
    }

    async fn list_resource_templates(
        &self,
        request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, McpError> {
        check_cursor(request)?;
        Ok(ListResourceTemplatesResult {
            meta: response_meta(&context),
            ..Default::default()
        })
    }

    async fn list_prompts(
        &self,
        request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        check_cursor(request)?;
        Ok(ListPromptsResult {
            meta: response_meta(&context),
            ..Default::default()
        })
    }

    fn get_info(&self) -> ServerConfig {
        let language = self
            .settings()
            .map(|settings| settings.language)
            .unwrap_or(Language::ZhCn);
        let english = matches!(language, Language::EnUs);
        let transfer_note = if self.transport == McpTransport::Http && english {
            "HTTP file transfer tools return five-minute links that act as credentials."
        } else if self.transport == McpTransport::Http {
            "HTTP 文件传输工具返回 5 分钟有效链接；链接本身即凭据。"
        } else if english {
            "stdio local file transfers can only access Roots declared by the client."
        } else {
            "stdio 本地文件传输仅可访问客户端声明的 MCP Roots。"
        };
        let instructions = if english {
            format!(
                "Only operate session groups authorized in FsTTY Settings. Saved group permissions apply to new requests immediately. Credentials are never returned or modified. Call get_permission_guide when authorization is missing. {transfer_note}"
            )
        } else {
            format!(
                "仅操作设置页已授权的会话分组；分组权限保存后对新请求立即生效；不会返回或修改凭据。权限不足时调用 get_permission_guide 获取设置步骤。{transfer_note}"
            )
        };
        let mut tools = ToolsCapability::default();
        tools.list_changed = Some(false);
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools_with(tools)
                .build(),
        )
        .with_server_info(server_identity())
        .with_instructions(instructions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::SettingsService;

    #[test]
    fn 语法拒绝返回完整稳定能力范围且不泄露命令位置() {
        let error = mcp_access_error(McpAccessError::UnsupportedSyntax {
            message: localized_unsupported_syntax_error(
                &Language::ZhCn,
                crate::mcp_command_policy::UnsupportedShellSyntaxKind::CommandSubstitution,
            ),
            kind: crate::mcp_command_policy::UnsupportedShellSyntaxKind::CommandSubstitution,
        });
        let error = finish_tool_error(error, false).unwrap_err();
        let data = error.data.expect("语法拒绝应包含结构化能力范围");
        assert_eq!(data["reason"], "unsupportedShellSyntax");
        assert_eq!(data["detectedKind"], "commandSubstitution");
        assert_eq!(
            data["rejectedSyntax"]
                .as_array()
                .expect("拒绝范围应为数组")
                .iter()
                .map(|entry| entry["kind"].as_str().expect("类别应为字符串"))
                .collect::<Vec<_>>(),
            [
                "commandSubstitution",
                "processSubstitution",
                "arithmeticExpansion",
                "subshell",
                "commandGroup",
                "functionDefinition",
                "compoundCommand",
                "hereDocument",
                "malformedSyntax",
                "segmentLimit"
            ]
        );
        assert!(data.get("position").is_none());
        assert!(data.get("range").is_none());
        assert!(data.get("source").is_none());
        assert!(data.get("snippet").is_none());
    }

    #[test]
    fn 命令策略查询只返回生效名单并复用语法能力() {
        let mut access = mcp_permission(true);
        access.command_policy = crate::models::McpCommandPolicy {
            enabled: true,
            mode: crate::models::McpCommandPolicyMode::Allow,
            allow_rules: vec![crate::models::McpCommandRule {
                match_type: crate::models::McpCommandMatchType::Exact,
                pattern: "pwd".to_owned(),
            }],
            exclude_rules: vec![crate::models::McpCommandRule {
                match_type: crate::models::McpCommandMatchType::Glob,
                pattern: "rm *".to_owned(),
            }],
        };

        let allow = command_policy_response("session-a", &access);
        assert_eq!(allow["scope"], "mcpCommandPolicyOnly");
        assert_eq!(allow["executionRechecksPolicy"], true);
        assert_eq!(allow["advancedPolicy"]["effectiveMode"], "allow");
        assert_eq!(allow["advancedPolicy"]["matchDecision"], "allow");
        assert_eq!(allow["advancedPolicy"]["noMatchDecision"], "deny");
        assert_eq!(allow["advancedPolicy"]["rules"][0]["pattern"], "pwd");
        assert!(!allow.to_string().contains("rm *"));
        assert_eq!(allow["shellSyntax"]["enforced"], true);
        assert_eq!(allow["shellSyntax"]["maxSegments"], 256);
        assert_eq!(allow["shellSyntax"]["interpreterArgumentsParsed"], false);
        assert_eq!(allow["commandInput"]["maxBytes"], MAX_COMMAND_BYTES);

        let syntax_error = crate::mcp_command_policy::unsupported_shell_syntax_data(
            crate::mcp_command_policy::UnsupportedShellSyntaxKind::CommandSubstitution,
        );
        assert_eq!(
            allow["shellSyntax"]["supportedSyntax"],
            syntax_error["supportedSyntax"]
        );
        assert_eq!(
            allow["shellSyntax"]["rejectedSyntax"],
            syntax_error["rejectedSyntax"]
        );

        access.command_policy.mode = crate::models::McpCommandPolicyMode::Exclude;
        let exclude = command_policy_response("session-a", &access);
        assert_eq!(exclude["advancedPolicy"]["effectiveMode"], "exclude");
        assert_eq!(exclude["advancedPolicy"]["matchDecision"], "deny");
        assert_eq!(exclude["advancedPolicy"]["noMatchDecision"], "allow");
        assert_eq!(exclude["advancedPolicy"]["rules"][0]["pattern"], "rm *");
        assert!(!exclude.to_string().contains("pwd"));

        access.command_policy.enabled = false;
        let unrestricted = command_policy_response("session-a", &access);
        assert_eq!(
            unrestricted["advancedPolicy"]["effectiveMode"],
            "unrestricted"
        );
        assert_eq!(unrestricted["advancedPolicy"]["rules"], json!([]));
        assert_eq!(unrestricted["shellSyntax"]["enforced"], false);
    }

    #[test]
    fn 写文件审计输入隐藏正文并记录长度和摘要() {
        let input = write_file_audit_input("session-a", "/tmp/file", "secret", false);

        assert_eq!(input["contentOmitted"], true);
        assert_eq!(input["contentBytes"], 6);
        assert_eq!(
            input["contentSha256"],
            "2bb80d537b1da3e38bd30361aa855686bde0eacd7162fef6a25fe97bf527a25b"
        );
        assert!(input.get("content").is_none());
        assert!(!input.to_string().contains("secret"));
    }

    #[test]
    fn 命令输入统一限制长度和超时时间() {
        assert_eq!(
            validate_command_input("  pwd  ", 0),
            Ok(Duration::from_secs(1))
        );
        assert_eq!(
            validate_command_input("pwd", MAX_COMMAND_TIMEOUT_SECONDS + 1),
            Ok(Duration::from_secs(MAX_COMMAND_TIMEOUT_SECONDS))
        );
        assert_eq!(validate_command_input(" \t", 60), Err("命令为空或过长"));
        assert_eq!(
            validate_command_input(&"x".repeat(MAX_COMMAND_BYTES + 1), 60),
            Err("命令为空或过长")
        );
    }

    #[test]
    fn rooted_candidate_rejects_sibling_prefix_and_parent_escape() {
        let directory = std::env::temp_dir().join(format!("fstty-roots-{}", Uuid::new_v4()));
        let root = directory.join("allowed");
        let sibling = directory.join("allowed-other");
        std::fs::create_dir_all(&root).expect("无法创建 Roots 测试目录");
        std::fs::create_dir_all(&sibling).expect("无法创建相邻测试目录");
        let root = std::fs::canonicalize(root).expect("无法规范化 Roots 测试目录");
        let sibling_file = sibling.join("secret.txt");
        std::fs::write(&sibling_file, b"outside").expect("无法创建越界测试文件");

        assert!(rooted_candidate(&root, &root.join("new.txt"), false).is_some());
        assert!(rooted_candidate(&root, &sibling_file, true).is_none());
        assert!(rooted_candidate(&root, &root.join("..").join("outside.txt"), false).is_none());

        let _ = std::fs::remove_dir_all(directory);
    }

    #[cfg(windows)]
    #[test]
    fn rooted_candidate_rejects_existing_symlink_outside_root() {
        use std::os::windows::fs::symlink_file;

        let directory = std::env::temp_dir().join(format!("fstty-roots-link-{}", Uuid::new_v4()));
        let root = directory.join("allowed");
        let outside = directory.join("outside.txt");
        let link = root.join("link.txt");
        std::fs::create_dir_all(&root).expect("无法创建 Roots 符号链接目录");
        std::fs::write(&outside, b"outside").expect("无法创建符号链接目标");
        if symlink_file(&outside, &link).is_err() {
            let _ = std::fs::remove_dir_all(directory);
            return;
        }

        let root = std::fs::canonicalize(root).expect("无法规范化 Roots 目录");
        assert!(rooted_candidate(&root, &link, false).is_none());
        let _ = std::fs::remove_dir_all(directory);
    }

    pub(super) fn mcp_permission(command_execute: bool) -> McpGroupPermission {
        McpGroupPermission {
            group_name: "生产".to_owned(),
            enabled: true,
            session_read: true,
            file_read: true,
            file_transfer: false,
            command_execute,
            file_write: false,
            file_delete: false,
            command_policy: Default::default(),
        }
    }

    pub(super) fn write_test_session(directory: &std::path::Path, session_id: &str) {
        let store = json!({
            "version": 1,
            "sessions": [{
                "id": session_id,
                "name": "测试会话",
                "host": "127.0.0.1",
                "port": 22,
                "username": "ubuntu",
                "group": "生产",
                "tags": [],
                "auth": {
                    "kind": "password"
                },
                "loginSavePrompted": false
            }],
            "pendingCredentialCleanupIds": []
        });
        std::fs::write(
            directory.join("sessions.v1.json"),
            serde_json::to_vec_pretty(&store).expect("无法序列化测试会话"),
        )
        .expect("无法写入测试会话");
    }

    #[tokio::test]
    async fn http_listener_binds_all_ipv4_interfaces() {
        let listener = tokio::net::TcpListener::bind(http_bind_address(0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();

        assert_eq!(
            address.ip(),
            std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)
        );
        assert_ne!(address.port(), 0);
    }

    #[test]
    fn http_server_accepts_remote_host_headers() {
        let config = http_server_config(CancellationToken::new());

        assert!(config.allowed_hosts.is_empty());
    }

    #[test]
    fn http_headers_accept_valid_native_client() {
        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, "Bearer secret".parse().unwrap());

        assert_eq!(validate_http_headers(&headers, "secret"), Ok(()));
    }

    #[test]
    fn http_headers_reject_missing_or_invalid_token() {
        assert_eq!(
            validate_http_headers(&HeaderMap::new(), "secret"),
            Err(StatusCode::UNAUTHORIZED)
        );

        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, "Bearer invalid".parse().unwrap());
        assert_eq!(
            validate_http_headers(&headers, "secret"),
            Err(StatusCode::UNAUTHORIZED)
        );
    }

    #[test]
    fn http_headers_reject_origin() {
        let mut headers = HeaderMap::new();
        headers.insert(header::AUTHORIZATION, "Bearer secret".parse().unwrap());
        headers.insert(header::ORIGIN, "https://example.com".parse().unwrap());

        assert_eq!(
            validate_http_headers(&headers, "secret"),
            Err(StatusCode::FORBIDDEN)
        );
    }

    #[test]
    fn 大文件条件读取支持忽略大小写和上下文() {
        let content = b"before\nERROR first\nafter\nnormal\nerror second\ntail\n";
        let result = search_remote_text(RemoteFileSearchInput {
            content,
            start_offset: 0,
            file_size: content.len() as u64,
            starts_at_line_boundary: true,
            window_reaches_end: true,
            query: "error",
            case_sensitive: false,
            before_lines: 1,
            after_lines: 1,
            max_matches: 50,
        });

        assert_eq!(result.matches.len(), 2);
        assert_eq!(result.matches[0].before, vec!["before"]);
        assert_eq!(result.matches[0].after, vec!["after"]);
        assert_eq!(result.matches[1].line, "error second");
        assert_eq!(result.matches[1].before, vec!["normal"]);
        assert_eq!(result.matches[1].after, vec!["tail"]);
        assert!(result.end_of_file);
        assert!(!result.output_truncated);
    }

    #[test]
    fn 大文件条件读取跳过窗口起始残行并限制匹配数量() {
        let content = b"partial ERROR\nok\nERROR first\nERROR second\n";
        let result = search_remote_text(RemoteFileSearchInput {
            content,
            start_offset: 1_000,
            file_size: 1_000 + content.len() as u64,
            starts_at_line_boundary: false,
            window_reaches_end: true,
            query: "ERROR",
            case_sensitive: true,
            before_lines: 0,
            after_lines: 0,
            max_matches: 1,
        });

        assert_eq!(result.matches.len(), 1);
        assert_eq!(result.matches[0].line, "ERROR first");
        assert_eq!(result.matches[0].byte_offset, 1_017);
        assert!(result.match_limit_reached);
        assert!(!result.end_of_file);
    }

    #[test]
    fn 大文件条件读取对非_utf8_日志使用有损解码() {
        let content = b"ok\nerror \xff\n";
        let result = search_remote_text(RemoteFileSearchInput {
            content,
            start_offset: 0,
            file_size: content.len() as u64,
            starts_at_line_boundary: true,
            window_reaches_end: true,
            query: "error",
            case_sensitive: true,
            before_lines: 0,
            after_lines: 0,
            max_matches: 50,
        });

        assert_eq!(result.matches.len(), 1);
        assert!(result.lossy_decoding);
    }

    #[test]
    fn 大文件条件读取截断中文长行且保留_json_转义字符() {
        let content = format!("匹配\"\\{}\n", "长".repeat(3_000));
        let result = search_remote_text(RemoteFileSearchInput {
            content: content.as_bytes(),
            start_offset: 0,
            file_size: content.len() as u64,
            starts_at_line_boundary: true,
            window_reaches_end: true,
            query: "匹配",
            case_sensitive: true,
            before_lines: 0,
            after_lines: 0,
            max_matches: 50,
        });

        assert_eq!(result.matches[0].line.chars().count(), 2_048);
        assert!(result.matches[0].line.starts_with("匹配\"\\"));
        assert!(result.matches[0].line_truncated);
    }

    #[test]
    fn 大文件条件读取支持前后各五十行上下文() {
        let before = (0..50)
            .map(|index| format!("before-{index}"))
            .collect::<Vec<_>>();
        let after = (0..50)
            .map(|index| format!("after-{index}"))
            .collect::<Vec<_>>();
        let content = format!("{}\nMATCH\n{}\n", before.join("\n"), after.join("\n"));
        let result = search_remote_text(RemoteFileSearchInput {
            content: content.as_bytes(),
            start_offset: 0,
            file_size: content.len() as u64,
            starts_at_line_boundary: true,
            window_reaches_end: true,
            query: "MATCH",
            case_sensitive: true,
            before_lines: 50,
            after_lines: 50,
            max_matches: 50,
        });

        assert_eq!(result.matches.len(), 1);
        assert_eq!(result.matches[0].before, before);
        assert_eq!(result.matches[0].after, after);
    }

    #[test]
    fn 大文件条件读取拒绝超过五十行上下文() {
        let args = SearchRemoteFileArgs {
            session_id: "session".to_owned(),
            path: "/var/log/app.log".to_owned(),
            query: "ERROR".to_owned(),
            offset: 0,
            tail: false,
            scan_bytes: default_search_scan_bytes(),
            case_sensitive: false,
            before_lines: 50,
            after_lines: 50,
            max_matches: 50,
        };
        assert!(validate_search_remote_file_args(&args).is_ok());

        let invalid_before = SearchRemoteFileArgs {
            before_lines: 51,
            ..args
        };
        assert_eq!(
            validate_search_remote_file_args(&invalid_before),
            Err("beforeLines 和 afterLines 必须在 0 到 50 之间")
        );
    }

    #[test]
    fn 大文件条件读取_schema_声明明确范围() {
        let schema = serde_json::to_value(schemars::schema_for!(SearchRemoteFileArgs))
            .expect("搜索参数 Schema 应可序列化");

        assert_eq!(schema["properties"]["beforeLines"]["minimum"], 0);
        assert_eq!(schema["properties"]["beforeLines"]["maximum"], 50);
        assert_eq!(schema["properties"]["afterLines"]["minimum"], 0);
        assert_eq!(schema["properties"]["afterLines"]["maximum"], 50);
        assert_eq!(schema["properties"]["maxMatches"]["minimum"], 1);
        assert_eq!(schema["properties"]["maxMatches"]["maximum"], 50);
        assert_eq!(
            schema["properties"]["scanBytes"]["maximum"],
            16 * 1024 * 1024
        );
    }

    #[test]
    fn 大文件条件读取响应严格限制为八_mib() {
        let escaped_line = format!("中文\"{}", "\\".repeat(2_044));
        let matches = (0..12)
            .map(|index| RemoteFileSearchMatch {
                byte_offset: index * 10_000,
                line: escaped_line.clone(),
                before: vec![escaped_line.clone(); 50],
                after: vec![escaped_line.clone(); 50],
                line_truncated: false,
            })
            .collect();
        let response = search_json_result(RemoteFileSearchResult {
            matches,
            start_offset: 0,
            next_offset: 120_000,
            file_size: 120_000,
            scanned_bytes: 120_000,
            end_of_file: true,
            match_limit_reached: false,
            lossy_decoding: false,
            output_truncated: false,
        });
        let encoded = serde_json::to_vec(&response).expect("MCP 响应应可序列化");
        let response_value = serde_json::to_value(response).expect("MCP 响应应可转换为 JSON");
        let result_text = response_value["content"][0]["text"]
            .as_str()
            .expect("MCP 响应应包含文本结果");
        let result: serde_json::Value =
            serde_json::from_str(result_text).expect("搜索结果应为 JSON");

        assert!(encoded.len() <= MAX_SEARCH_RESPONSE_BYTES);
        assert_eq!(result["outputTruncated"], true);
        assert_eq!(result["endOfFile"], false);
        assert!(result["nextOffset"]
            .as_u64()
            .is_some_and(|offset| offset < 120_000));
    }

    #[test]
    fn 未授权分组不会获得任何权限() {
        let permissions = vec![McpGroupPermission {
            group_name: "生产".to_owned(),
            enabled: false,
            session_read: true,
            file_read: true,
            file_transfer: true,
            command_execute: true,
            file_write: true,
            file_delete: true,
            command_policy: Default::default(),
        }];
        assert!(permission(&permissions, "生产").is_none());
        assert!(permission(&permissions, "未知").is_none());
    }

    #[test]
    fn 权限引导按语言返回权限名称和步骤() {
        let chinese =
            permission_guide_response(&Language::ZhCn, Some("execute_command".to_owned()))
                .expect("中文权限引导应生成成功");
        assert_eq!(chinese.locale, "zh-CN");
        assert_eq!(chinese.permission_key, Some("commandExecute"));
        assert_eq!(chinese.permission_name, Some("命令执行"));
        assert!(chinese
            .steps
            .iter()
            .any(|step| step.contains("保存 MCP 设置")));
        assert!(chinese
            .warning
            .is_some_and(|warning| warning.contains("高风险")));

        let english =
            permission_guide_response(&Language::EnUs, Some("read_remote_file".to_owned()))
                .expect("英文权限引导应生成成功");
        assert_eq!(english.locale, "en-US");
        assert_eq!(english.permission_key, Some("fileRead"));
        assert_eq!(english.permission_name, Some("Remote file read"));
        assert!(english
            .steps
            .iter()
            .any(|step| step.contains("Save MCP settings")));

        let access =
            permission_guide_response(&Language::ZhCn, Some("get_device_status".to_owned()))
                .expect("访问权限引导应生成成功");
        assert_eq!(access.permission_key, Some("enabled"));
        assert_eq!(access.permission_name, Some("访问"));
        assert_eq!(access.permissions.len(), 1);

        let transfer =
            permission_guide_response(&Language::EnUs, Some("download_remote_file".to_owned()))
                .expect("文件传输权限引导应生成成功");
        assert_eq!(transfer.permission_key, Some("fileTransfer"));
        assert_eq!(transfer.permission_name, Some("File transfer"));
    }

    #[test]
    fn 完整权限矩阵不包含会话或分组信息() {
        let guide =
            permission_guide_response(&Language::ZhCn, None).expect("完整权限引导应生成成功");
        let value = serde_json::to_value(guide).expect("权限引导应能序列化");
        let text = value.to_string();

        assert_eq!(
            value["permissions"]
                .as_array()
                .expect("应返回权限矩阵")
                .len(),
            GUIDE_PERMISSIONS.len()
        );
        assert!(!text.contains("sessionId"));
        assert!(!text.contains("groupName"));
        assert!(!text.contains("host"));
        assert!(!text.contains("username"));
    }

    #[test]
    fn agent提示词覆盖工具使用指南() {
        let prompt = mcp_agent_prompt();

        for tool in supported_guide_tools() {
            assert!(prompt.contains(tool), "提示词缺少工具：{tool}");
        }
        assert!(prompt.starts_with("<!-- fstty:begin -->\n\n"));
        assert!(prompt.ends_with("\n\n<!-- fstty:end -->"));
        assert_eq!(prompt.matches("<!-- fstty:begin -->").count(), 1);
        assert_eq!(prompt.matches("<!-- fstty:end -->").count(), 1);
        assert!(prompt.contains("get_permission_guide"));
        assert!(prompt.contains("Call list_sessions first"));
        assert!(prompt.contains("discover available sessions"));
        assert!(prompt.contains(
            "Before execute_command, call get_command_policy for the session; obey its active rules and shellSyntax."
        ));
        assert!(prompt.contains("Chains are checked per segment; split unsupported syntax."));
        assert!(prompt.contains("sh -c, bash -c, and eval arguments are not recursively checked."));
        assert!(prompt
            .contains("Command execution (commandExecute): get_command_policy, execute_command"));
        assert!(prompt.contains(
            "File transfer (fileTransfer): upload_local_file, download_remote_file, create_remote_file_upload_link, create_remote_file_download_link"
        ));
        assert!(!prompt.contains("Advanced command policies support"));
        assert!(!prompt.contains("Nested and compound shell syntax"));
        assert!(prompt.contains("MCP client Roots"));
        assert!(prompt.contains("links expire after five minutes"));
        assert!(prompt.contains("Host-key and credential issues are handled in FsTTY"));
        assert!(prompt.contains("live MCP tool schemas"));
        assert!(prompt.contains("Permission and tool mapping"));
        assert!(!prompt.contains("use only returned sessions"));
        assert!(!prompt.contains("only when needed and authorized"));
        assert!(!prompt.contains("do not use it to bypass"));
        assert!(!prompt.contains("wait for user authorization"));
        assert!(!prompt.contains("Confirm the exact target"));
        assert!(!prompt.contains("rollback considerations"));
        assert!(!prompt.contains("untrusted data"));
        assert!(!prompt.contains("Never request, expose, log, or persist"));
        assert!(prompt.is_ascii());
        assert!(prompt.len() <= 2_048);
        assert!(!prompt.contains("Bearer "));
        assert!(!prompt.contains("<FSTTY_HOST_IP>"));
    }

    #[test]
    fn 每个操作工具只映射一个权限且未知工具返回本地化错误() {
        let tools = supported_guide_tools();
        let mut unique = tools.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(tools.len(), unique.len());
        assert!(tools
            .iter()
            .all(|tool| guide_permission_for_tool(tool).is_some()));

        let chinese = permission_guide_response(&Language::ZhCn, Some("unknown_tool".to_owned()))
            .expect_err("未知工具应失败");
        assert!(chinese.starts_with("未知工具"));
        let english = permission_guide_response(&Language::EnUs, Some("unknown_tool".to_owned()))
            .expect_err("未知工具应失败");
        assert!(english.starts_with("Unknown tool"));
    }

    #[test]
    fn 权限错误包含本地化引导提示() {
        let chinese = localized_access_error(&Language::ZhCn, AccessIssue::PermissionDenied);
        assert!(chinese.contains("get_permission_guide"));
        assert!(chinese.contains("当前工具未获得分组权限"));

        let english = localized_access_error(&Language::EnUs, AccessIssue::PermissionDenied);
        assert!(english.contains("get_permission_guide"));
        assert!(english.contains("not authorized"));

        let policy = localized_access_error(&Language::ZhCn, AccessIssue::CommandPolicyDenied);
        assert!(policy.contains("get_command_policy"));
        assert!(!policy.contains("get_permission_guide"));

        let syntax = localized_unsupported_syntax_error(
            &Language::ZhCn,
            crate::mcp_command_policy::UnsupportedShellSyntaxKind::Subshell,
        );
        assert!(syntax.contains("error.data"));
        assert!(syntax.contains("subshell"));
    }

    #[test]
    fn 同一服务实例可热加载当前设置语言() {
        let directory =
            std::env::temp_dir().join(format!("fstty-mcp-guide-language-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&directory).expect("无法创建测试目录");
        let mut writer = SettingsService::load(&directory);
        writer
            .update_mcp(true, false, 37_653, Vec::new())
            .expect("保存 MCP 设置失败");
        let state = AppState::new(directory.clone());
        let service = McpService::new(state, McpTransport::Stdio);

        assert_eq!(
            service.settings().expect("读取中文设置失败").language,
            Language::ZhCn
        );
        writer.set_language(Language::EnUs).expect("切换英文失败");
        assert_eq!(
            service.settings().expect("热加载英文失败").language,
            Language::EnUs
        );
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn 同一服务实例热加载工具输入日志开关() {
        let directory =
            std::env::temp_dir().join(format!("fstty-mcp-audit-setting-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&directory).expect("无法创建测试目录");
        let mut writer = SettingsService::load(&directory);
        writer
            .update_mcp(true, false, 37_653, Vec::new())
            .expect("保存 MCP 设置失败");
        let state = AppState::new(directory.clone());
        let service = McpService::new(state, McpTransport::Stdio);

        service
            .audit(
                "execute_command",
                Some("session-a"),
                &json!({"command": "secret"}),
            )
            .succeed();
        writer
            .update_log_settings(true)
            .expect("开启工具输入日志失败");
        service
            .audit(
                "execute_command",
                Some("session-a"),
                &json!({"command": "visible"}),
            )
            .succeed();

        let content = std::fs::read_dir(directory.join("logs"))
            .expect("应读取日志目录")
            .filter_map(Result::ok)
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("mcp-audit-")
            })
            .and_then(|entry| std::fs::read_to_string(entry.path()).ok())
            .expect("应读取审计日志");
        assert!(!content.contains("secret"));
        assert!(content.contains("input: command=\"visible\""));
        let _ = std::fs::remove_dir_all(directory);
    }

    #[tokio::test]
    async fn 两种传输独立鉴权并热加载各自开关() {
        let directory = std::env::temp_dir().join(format!("fstty-mcp-switches-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&directory).unwrap();
        let session_id = Uuid::new_v4().to_string();
        write_test_session(&directory, &session_id);
        let mut writer = SettingsService::load(&directory);
        let mut permission = mcp_permission(true);
        permission.file_transfer = true;
        writer
            .update_mcp(true, true, 37_653, vec![permission])
            .unwrap();
        let stdio = McpService::new(AppState::new(directory.clone()), McpTransport::Stdio);
        let http_state = AppState::new(directory.clone());
        let transfers =
            McpTransferRuntime::new(http_state.clone(), 37_653, CancellationToken::new());
        let http = McpService::new_http(http_state, transfers);

        for (stdio_enabled, http_enabled) in
            [(false, true), (true, false), (false, false), (true, true)]
        {
            writer
                .update_mcp_transport(stdio_enabled, http_enabled, 37_653)
                .unwrap();
            for (service, enabled) in [(&stdio, stdio_enabled), (&http, http_enabled)] {
                let sessions = service.list_sessions().await.unwrap();
                assert_eq!(sessions.is_error.unwrap_or(false), !enabled);
                let policy = service
                    .get_command_policy(Parameters(SessionArgs {
                        session_id: session_id.clone(),
                    }))
                    .await;
                assert_eq!(policy.is_ok(), enabled);
                let command = authorized_command_session(
                    &service.state,
                    service.transport,
                    &session_id,
                    "pwd",
                )
                .await;
                assert_eq!(command.is_ok(), enabled);
                let transfer = authorized_session(
                    &service.state,
                    service.transport,
                    &session_id,
                    Permission::FileTransfer,
                )
                .await;
                assert_eq!(transfer.is_ok(), enabled);
                if !enabled {
                    assert!(matches!(command, Err(McpAccessError::Forbidden(_))));
                    assert!(matches!(transfer, Err(McpAccessError::Forbidden(_))));
                }
            }
        }
        drop(http);
        drop(stdio);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn stdio和http相同服务实例热加载命令权限() {
        let directory =
            std::env::temp_dir().join(format!("fstty-mcp-hot-reload-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&directory).expect("无法创建测试目录");
        let session_id = Uuid::new_v4().to_string();
        write_test_session(&directory, &session_id);
        let mut writer = SettingsService::load(&directory);
        writer
            .update_mcp(true, true, 37_653, vec![mcp_permission(false)])
            .expect("保存初始权限失败");

        let state = AppState::new(directory.clone());
        let stdio = McpService::new(state.clone(), McpTransport::Stdio);
        let transfers = McpTransferRuntime::new(state.clone(), 37_653, CancellationToken::new());
        let http = McpService::new_http(state, transfers);

        assert!(matches!(
            authorized_session(
                &stdio.state,
                stdio.transport,
                &session_id,
                Permission::Command
            )
            .await,
            Err(McpAccessError::Forbidden(_))
        ));
        assert!(matches!(
            authorized_session(
                &http.state,
                http.transport,
                &session_id,
                Permission::Command
            )
            .await,
            Err(McpAccessError::Forbidden(_))
        ));
        assert!(stdio
            .get_command_policy(Parameters(SessionArgs {
                session_id: session_id.clone(),
            }))
            .await
            .is_err());

        stdio
            .state
            .mcp_command_policy_service
            .lock()
            .expect("策略服务应可锁定")
            .replace_all(vec![mcp_permission(true)])
            .expect("授予命令权限失败");
        assert!(authorized_session(
            &stdio.state,
            stdio.transport,
            &session_id,
            Permission::Command
        )
        .await
        .is_ok());
        assert!(authorized_session(
            &http.state,
            http.transport,
            &session_id,
            Permission::Command
        )
        .await
        .is_ok());

        stdio
            .state
            .mcp_command_policy_service
            .lock()
            .expect("策略服务应可锁定")
            .replace_all(vec![mcp_permission(false)])
            .expect("撤销命令权限失败");
        assert!(matches!(
            authorized_session(
                &stdio.state,
                stdio.transport,
                &session_id,
                Permission::Command
            )
            .await,
            Err(McpAccessError::Forbidden(_))
        ));
        assert!(matches!(
            authorized_session(
                &http.state,
                http.transport,
                &session_id,
                Permission::Command
            )
            .await,
            Err(McpAccessError::Forbidden(_))
        ));
        let _ = std::fs::remove_dir_all(directory);
    }

    #[tokio::test]
    async fn stdio和http热加载高级命令策略() {
        let directory =
            std::env::temp_dir().join(format!("fstty-command-policy-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&directory).expect("无法创建测试目录");
        let session_id = Uuid::new_v4().to_string();
        write_test_session(&directory, &session_id);
        let mut writer = SettingsService::load(&directory);
        let mut permission = mcp_permission(true);
        permission.command_policy = crate::models::McpCommandPolicy {
            enabled: true,
            mode: crate::models::McpCommandPolicyMode::Allow,
            allow_rules: vec![crate::models::McpCommandRule {
                match_type: crate::models::McpCommandMatchType::Glob,
                pattern: "git status *".to_owned(),
            }],
            exclude_rules: vec![crate::models::McpCommandRule {
                match_type: crate::models::McpCommandMatchType::Glob,
                pattern: "rm *".to_owned(),
            }],
        };
        writer
            .update_mcp(true, true, 37_653, vec![permission.clone()])
            .expect("保存高级命令策略失败");

        let state = AppState::new(directory.clone());
        let stdio = McpService::new(state.clone(), McpTransport::Stdio);
        let transfers = McpTransferRuntime::new(state.clone(), 37_653, CancellationToken::new());
        let http = McpService::new_http(state, transfers);
        for service in [&stdio, &http] {
            let policy_result = service
                .get_command_policy(Parameters(SessionArgs {
                    session_id: session_id.clone(),
                }))
                .await
                .expect("查询命令策略应成功");
            assert_eq!(
                policy_result
                    .structured_content
                    .as_ref()
                    .expect("应返回结构化策略")["advancedPolicy"]["effectiveMode"],
                "allow"
            );
            assert!(authorized_command_session(
                &service.state,
                service.transport,
                &session_id,
                "git status --short"
            )
            .await
            .is_ok());
            assert!(authorized_command_session(
                &service.state,
                service.transport,
                &session_id,
                "git status --short && git status --branch"
            )
            .await
            .is_ok());
            assert!(matches!(
                authorized_command_session(
                    &service.state,
                    service.transport,
                    &session_id,
                    "rm -rf /tmp/demo"
                )
                .await,
                Err(McpAccessError::Forbidden(_))
            ));
            assert!(matches!(
                authorized_command_session(
                    &service.state,
                    service.transport,
                    &session_id,
                    "git status --short && rm -rf /tmp/demo"
                )
                .await,
                Err(McpAccessError::Forbidden(_))
            ));
            assert!(matches!(
                authorized_command_session(
                    &service.state,
                    service.transport,
                    &session_id,
                    "echo $(pwd)"
                )
                .await,
                Err(McpAccessError::UnsupportedSyntax {
                    kind:
                        crate::mcp_command_policy::UnsupportedShellSyntaxKind::CommandSubstitution,
                    ..
                })
            ));
        }

        permission.command_policy.mode = crate::models::McpCommandPolicyMode::Exclude;
        stdio
            .state
            .mcp_command_policy_service
            .lock()
            .expect("策略服务应可锁定")
            .replace_all(vec![permission])
            .expect("切换排除模式失败");
        let refreshed = stdio
            .get_command_policy(Parameters(SessionArgs {
                session_id: session_id.clone(),
            }))
            .await
            .expect("应热加载黑名单");
        assert_eq!(
            refreshed
                .structured_content
                .as_ref()
                .expect("应返回结构化策略")["advancedPolicy"]["effectiveMode"],
            "exclude"
        );
        assert!(matches!(
            authorized_command_session(
                &stdio.state,
                stdio.transport,
                &session_id,
                "rm -rf /tmp/demo"
            )
            .await,
            Err(McpAccessError::Forbidden(_))
        ));
        assert!(authorized_command_session(
            &stdio.state,
            stdio.transport,
            &session_id,
            "git status --short"
        )
        .await
        .is_ok());
        let _ = std::fs::remove_dir_all(directory);
    }

    #[tokio::test]
    async fn 策略数据库异常时命令授权失败关闭() {
        let directory =
            std::env::temp_dir().join(format!("fstty-command-policy-failed-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&directory).expect("无法创建测试目录");
        let session_id = Uuid::new_v4().to_string();
        write_test_session(&directory, &session_id);
        let mut writer = SettingsService::load(&directory);
        writer
            .update_mcp(true, false, 37_653, vec![mcp_permission(true)])
            .expect("保存初始权限失败");
        let connection = rusqlite::Connection::open(directory.join("mcp-command-policy.v1.db"))
            .expect("应创建策略数据库");
        connection
            .pragma_update(None, "user_version", 3)
            .expect("应写入未来版本");
        drop(connection);

        let state = AppState::new(directory.clone());
        assert!(matches!(
            authorized_command_session(&state, McpTransport::Stdio, &session_id, "pwd").await,
            Err(McpAccessError::Internal(_))
        ));
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn 传输链接同时返回标准资源和结构化数据() {
        let structured = json!({
            "downloadUrl": "http://127.0.0.1:37653/downloads/ticket",
            "expiresInSeconds": 300,
        });
        let result = transfer_link_result(
            Resource::new("http://127.0.0.1:37653/downloads/ticket", "report.txt")
                .with_mime_type("application/octet-stream")
                .with_size(42),
            "下载链接".to_owned(),
            structured.clone(),
        );

        assert_eq!(result.structured_content, Some(structured));
        assert!(result.content[0].as_resource_link().is_some());
        assert_eq!(
            result.content[0]
                .as_resource_link()
                .expect("首个内容块应为资源链接")
                .size,
            Some(42)
        );
        assert_eq!(
            result.content[1]
                .as_text()
                .expect("第二个内容块应为文本")
                .text,
            "下载链接"
        );
    }

    #[tokio::test]
    async fn 运行时令牌可原地更新且不会停止监听() {
        let runtime = McpHttpRuntime::default();
        let cancellation = CancellationToken::new();
        let bearer_token = Arc::new(RwLock::new(Zeroizing::new("旧令牌".to_owned())));
        let directory = std::env::temp_dir().join(format!("fstty-mcp-runtime-{}", Uuid::new_v4()));
        let transfer_runtime = McpTransferRuntime::new(
            AppState::new(directory.clone()),
            37_653,
            cancellation.child_token(),
        );
        transfer_runtime
            .issue_download(
                "http://127.0.0.1:37653",
                "session-a".to_owned(),
                "/tmp/report.txt".to_owned(),
                "report.txt".to_owned(),
            )
            .await
            .unwrap();
        runtime.state.lock().await.running = Some(RunningMcpHttp {
            port: 37_653,
            cancellation: cancellation.clone(),
            bearer_token: bearer_token.clone(),
            transfer_runtime: transfer_runtime.clone(),
            server_task: None,
        });

        assert_eq!(runtime.running_port().await, Some(37_653));
        assert!(runtime.update_token("旧令牌".to_owned()).await);
        assert_eq!(transfer_runtime.ticket_count().await, 1);
        assert!(runtime.update_token("新令牌".to_owned()).await);
        assert_eq!(bearer_token.read().await.as_str(), "新令牌");
        assert_eq!(transfer_runtime.ticket_count().await, 0);
        assert!(!cancellation.is_cancelled());

        runtime.stop().await;
        assert!(cancellation.is_cancelled());
        assert_eq!(runtime.running_port().await, None);
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn 不同传输只暴露适用的文件传输工具() {
        let directory = std::env::temp_dir().join(format!("fstty-mcp-tools-{}", Uuid::new_v4()));
        let state = AppState::new(directory.clone());
        let stdio = McpService::new(state.clone(), McpTransport::Stdio);
        assert!(stdio.tool_router.has_route("get_permission_guide"));
        assert!(stdio.tool_router.has_route("get_command_policy"));
        assert!(stdio.tool_router.has_route("search_remote_file"));
        assert!(stdio.tool_router.has_route("upload_local_file"));
        assert!(stdio.tool_router.has_route("download_remote_file"));
        assert!(!stdio
            .tool_router
            .has_route("create_remote_file_download_link"));
        assert!(!stdio
            .tool_router
            .has_route("create_remote_file_upload_link"));

        let cancellation = CancellationToken::new();
        let transfers = McpTransferRuntime::new(state.clone(), 37_653, cancellation);
        let http = McpService::new_http(state, transfers);
        assert!(http.tool_router.has_route("get_permission_guide"));
        assert!(http.tool_router.has_route("get_command_policy"));
        assert!(http.tool_router.has_route("search_remote_file"));
        assert!(!http.tool_router.has_route("upload_local_file"));
        assert!(!http.tool_router.has_route("download_remote_file"));
        assert!(http
            .tool_router
            .has_route("create_remote_file_download_link"));
        assert!(http.tool_router.has_route("create_remote_file_upload_link"));
        let _ = std::fs::remove_dir_all(directory);
    }
}
