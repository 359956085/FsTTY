use super::*;
use crate::services::RuntimeServices;

async fn perform(
    state: RuntimeServices,
    action: Action,
    home: Option<PathBuf>,
) -> Result<Outcome, AppError> {
    perform_at(NativeHost::from_services(state), action, home).await
}
use fstty_core::agent_setup::{LocalAgentStepStatus as Step, LocalAgentTarget as Target};
use std::fs;
struct Directory(PathBuf);
impl Directory {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("fstty-agent-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(p.join("home/.codex")).unwrap();
        Self(p)
    }
    fn home(&self) -> PathBuf {
        self.0.join("home")
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[tokio::test]
async fn inspection_is_read_only_and_missing_native_runtime_cannot_enable_stdio_or_write_clients() {
    let dir = Directory::new();
    let state = services(dir.0.join("app"));
    let outcome = perform(
        state.clone(),
        Action::Inspect(LocalAgentTransport::Stdio),
        Some(dir.home()),
    )
    .await
    .unwrap();
    assert!(matches!(
        outcome,
        Outcome::Inspected {
            runtime_ready: false,
            ..
        }
    ));
    let port = state.settings_service.lock().unwrap().get().mcp_http_port;
    assert!(perform(
        state.clone(),
        Action::Configure {
            transport: LocalAgentTransport::Stdio,
            targets: vec![Target::Codex],
            expected_port: port
        },
        Some(dir.home())
    )
    .await
    .is_err());
    assert!(!state.settings_service.lock().unwrap().get().mcp_enabled);
    assert!(!dir.0.join("app/mcp-runtime").exists());
    assert!(!dir.home().join(".codex/config.toml").exists());
}
#[tokio::test]
async fn stdio_uses_only_validated_existing_runtime_and_preserves_user_configuration() {
    let dir = Directory::new();
    let data = dir.0.join("app");
    fs::create_dir_all(&data).unwrap();
    let source = dir.0.join("existing.exe");
    fs::write(&source, b"existing application fixture").unwrap();
    crate::mcp_runtime::prepare(&data, &source).unwrap();
    let pointer = fs::read(data.join("mcp-runtime/current-runtime.txt")).unwrap();
    fs::write(
        dir.home().join(".codex/config.toml"),
        "model = 'keep-me'
",
    )
    .unwrap();
    let state = services(data.clone());
    let port = state.settings_service.lock().unwrap().get().mcp_http_port;
    let action = Action::Configure {
        transport: LocalAgentTransport::Stdio,
        targets: vec![Target::Codex],
        expected_port: port,
    };
    let Outcome::Configured { results, values } =
        perform(state.clone(), action.clone(), Some(dir.home()))
            .await
            .unwrap()
    else {
        panic!()
    };
    assert!(values.stdio && !values.http);
    assert_eq!(results[0].mcp_status, Step::Configured);
    assert!(fs::read_to_string(dir.home().join(".codex/config.toml"))
        .unwrap()
        .contains("keep-me"));
    let Outcome::Configured { results, .. } = perform(state.clone(), action, Some(dir.home()))
        .await
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(results[0].mcp_status, Step::Current);
    assert_eq!(
        fs::read(data.join("mcp-runtime/current-runtime.txt")).unwrap(),
        pointer
    );
    assert!(fs::read_to_string(dir.home().join(".codex/AGENTS.md"))
        .unwrap()
        .contains("<!-- fstty:begin -->"));
    let name = String::from_utf8(pointer).unwrap();
    fs::write(data.join("mcp-runtime").join(name.trim()), b"tampered").unwrap();
    assert!(crate::mcp_runtime::prepared_launch(&data, None).is_err());
}
#[tokio::test]
async fn http_enables_only_http_keeps_permissions_and_reports_partial_and_manual_results() {
    let dir = Directory::new();
    let state = services(dir.0.join("app"));
    fs::create_dir_all(dir.home().join(".cursor")).unwrap();
    fs::create_dir_all(dir.home().join(".claude")).unwrap();
    fs::write(dir.home().join(".claude.json"), b"invalid json").unwrap();
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    state
        .settings_service
        .lock()
        .unwrap()
        .update_mcp_transport(false, false, port)
        .unwrap();
    let policies = fs::read(dir.0.join("app/mcp-command-policy.v1.db")).unwrap();
    let inspect = perform(
        state.clone(),
        Action::Inspect(LocalAgentTransport::Http),
        Some(dir.home()),
    )
    .await
    .unwrap();
    assert!(matches!(inspect, Outcome::Inspected { .. }));
    assert!(crate::mcp::get_http_token(&state).await.unwrap().is_none());
    assert!(!state.mcp_http_runtime.is_running().await);
    let Outcome::Configured { results, values } = perform(
        state.clone(),
        Action::Configure {
            transport: LocalAgentTransport::Http,
            targets: vec![Target::Codex, Target::Cursor, Target::Claude],
            expected_port: port,
        },
        Some(dir.home()),
    )
    .await
    .unwrap() else {
        panic!()
    };
    assert!(!values.stdio && values.http && values.running);
    assert_eq!(results[0].mcp_status, Step::Configured);
    assert_eq!(results[1].prompt_status, Step::ManualRequired);
    assert_eq!(results[2].mcp_status, Step::Failed);
    assert_eq!(
        fs::read(dir.home().join(".claude.json")).unwrap(),
        b"invalid json"
    );
    assert_eq!(
        fs::read(dir.0.join("app/mcp-command-policy.v1.db")).unwrap(),
        policies
    );
    assert!(!dir.0.join("app/mcp-runtime").exists());
    assert!(perform(
        state.clone(),
        Action::Configure {
            transport: LocalAgentTransport::Http,
            targets: vec![Target::Codex],
            expected_port: port.saturating_add(1)
        },
        Some(dir.home())
    )
    .await
    .is_err());
    state.mcp_http_runtime.stop().await;
}

fn services(dir: PathBuf) -> RuntimeServices {
    let mut state = RuntimeServices::new(dir);
    state.credential_service = crate::services::CredentialService::memory_for_test();
    state
}
