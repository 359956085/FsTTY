use super::*;
use std::cell::RefCell;

#[derive(Default)]
struct Fixture {
    calls: RefCell<Vec<&'static str>>,
    fail_at: Option<&'static str>,
    launch: Option<fn(String) -> UpdateLaunchError>,
    release_failure: bool,
}

impl Fixture {
    fn call(&self, phase: &'static str) -> Result<(), String> {
        self.calls.borrow_mut().push(phase);
        if self.fail_at == Some(phase) {
            return Err(phase.into());
        }
        Ok(())
    }

    async fn run(&self) -> Result<(), String> {
        install(self, &package()).await
    }
}

fn package() -> VerifiedDownload {
    VerifiedDownload {
        bytes: b"test".to_vec(),
        signature: "fixture".into(),
    }
}

impl Broker for Fixture {
    async fn recheck(&self) -> Result<(), String> {
        let first = self.calls.borrow().is_empty();
        self.call(if first { "initial" } else { "recheck" })
    }

    async fn stage(&self, download: &VerifiedDownload) -> Result<String, String> {
        self.call("stage")?;
        assert_eq!(download.bytes, b"test");
        assert_eq!(download.signature, "fixture");
        Ok("ticket".into())
    }

    async fn authorize(&self, ticket: &str) -> Result<(), UpdateLaunchError> {
        assert_eq!(ticket, "ticket");
        self.call("authorize").unwrap();
        if let Some(error) = self.launch {
            return Err(error("fixture".into()));
        }
        Ok(())
    }

    async fn release(&self, ticket: &str) -> Result<(), String> {
        assert_eq!(ticket, "ticket");
        self.call("release")?;
        if self.release_failure {
            return Err("unavailable".into());
        }
        Ok(())
    }
}

#[tokio::test]
async fn stage_requires_current_installation_and_no_ticket_means_no_elevation() {
    for (failure, calls) in [
        ("initial", vec!["initial"]),
        ("stage", vec!["initial", "stage"]),
        ("recheck", vec!["initial", "stage", "recheck", "release"]),
    ] {
        let f = Fixture {
            fail_at: Some(failure),
            ..Default::default()
        };
        assert!(f.run().await.is_err());
        assert_eq!(*f.calls.borrow(), calls);
    }
}

#[tokio::test]
async fn launch_failure_releases_exactly_once_and_reports_unconfirmed_cleanup() {
    for release_failure in [false, true] {
        let f = Fixture {
            launch: Some(NotStarted),
            release_failure,
            ..Default::default()
        };
        let error = f.run().await.unwrap_err();
        assert_eq!(error.contains("五分钟"), release_failure);
        assert_eq!(
            *f.calls.borrow(),
            ["initial", "stage", "recheck", "authorize", "release"]
        );
    }
}

#[tokio::test]
async fn started_helper_retains_cleanup_ownership_even_if_waiting_fails() {
    for failed in [false, true] {
        let f = Fixture {
            launch: if failed { Some(Started) } else { None },
            ..Default::default()
        };
        assert_eq!(f.run().await.is_err(), failed);
        assert_eq!(
            *f.calls.borrow(),
            ["initial", "stage", "recheck", "authorize"]
        );
    }
}

#[tokio::test]
async fn isolated_host_cannot_stage_even_with_a_package() {
    let data = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let host = NativeHost::from_services(crate::services::RuntimeServices::new(data.clone()));
    assert_eq!(
        host.install_update(&package()).await.unwrap_err(),
        UNAVAILABLE
    );
    drop(host);
    if data.exists() {
        std::fs::remove_dir_all(data).unwrap();
    }
}
