//! No caller-supplied path, URL, ticket or signature crosses the desktop boundary.
use super::{NativeHost, VerifiedDownload, UNAVAILABLE};
use crate::native::InstalledDesktop;
use fstty_broker::windows::UpdateLaunchError::{self, NotStarted, Started};

trait Broker {
    async fn recheck(&self) -> Result<(), String>;
    async fn stage(&self, download: &VerifiedDownload) -> Result<String, String>;
    async fn authorize(&self, ticket: &str) -> Result<(), UpdateLaunchError>;
    async fn release(&self, ticket: &str) -> Result<(), String>;
}

impl Broker for InstalledDesktop {
    async fn recheck(&self) -> Result<(), String> {
        let desktop = self.clone();
        tokio::task::spawn_blocking(move || desktop.recheck(true).map(|_| ()))
            .await
            .map_err(|_| UNAVAILABLE)?
    }

    async fn stage(&self, download: &VerifiedDownload) -> Result<String, String> {
        fstty_broker::update::stage(&download.bytes, download.signature.clone()).await
    }

    async fn authorize(&self, ticket: &str) -> Result<(), UpdateLaunchError> {
        let ticket = ticket.to_owned();
        tokio::task::spawn_blocking(move || fstty_broker::windows::run_update_helper(&ticket))
            .await
            .map_err(|_| Started("Update status unknown / 无法确认安装结果".into()))?
    }

    async fn release(&self, ticket: &str) -> Result<(), String> {
        fstty_broker::update::release(ticket).await
    }
}

impl NativeHost {
    pub async fn install_update(&self, download: &VerifiedDownload) -> Result<(), String> {
        let desktop = self.installed.as_ref().ok_or(UNAVAILABLE)?;
        let _exclusive = self.state.mcp_configuration_lock.try_lock().map_err(|_| {
            "Installation or MCP configuration busy / 安装或 MCP 配置正在处理，请稍后重试"
        })?;
        install(desktop, download).await
    }
}

async fn install(broker: &impl Broker, download: &VerifiedDownload) -> Result<(), String> {
    broker.recheck().await?;
    let ticket = broker.stage(download).await.map_err(|error| {
        if ["待确认更新", "正在安装", "正在暂存"].iter().any(|s| error.contains(s)) {
            "Another update is pending. Retry in five minutes / 已有更新进行中，请完成或五分钟后重试".to_owned()
        } else {
            format!("Update staging failed / 更新暂存失败 · {error}")
        }
    })?;
    // An installation can change while the service copies and verifies the file.
    if let Err(error) = broker.recheck().await {
        return Err(release_unused(broker, &ticket, error).await);
    }
    match broker.authorize(&ticket).await {
        Ok(()) => Ok(()),
        Err(NotStarted(error)) => Err(release_unused(
            broker,
            &ticket,
            format!("Authorization cancelled or unavailable / {error}"),
        )
        .await),
        // Once launched the helper owns cleanup, even when waiting for it times out.
        Err(Started(error)) if error == "应用更新已取消" => {
            Err("Installation cancelled / 应用更新已取消".into())
        }
        Err(Started(error)) => Err(format!(
            "Update not confirmed. Check the installer log / 请检查安装日志 · {error}"
        )),
    }
}

async fn release_unused(broker: &impl Broker, ticket: &str, error: String) -> String {
    if broker.release(ticket).await.is_err() {
        return format!("{error} · Ticket release unconfirmed. Retry in five minutes / 未确认释放更新票据，请五分钟后重试");
    }
    error
}

#[cfg(test)]
mod tests;
