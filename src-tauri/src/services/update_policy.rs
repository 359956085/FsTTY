//! Shared by the Tauri updater and the native Windows desktop.
use crate::models::{AppError, AppUpdateSource};
use semver::Version;
use std::{future::Future, time::Duration};
use url::Url;

pub(crate) const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
pub(crate) const AUTO_GITHUB_PRIORITY: Duration = Duration::from_secs(2);
pub(crate) const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);
pub(crate) const MIRROR_UPDATE_ENDPOINT: &str = "https://f.qkw.io/fstty/updater/latest.json";
pub(crate) const GITHUB_UPDATE_ENDPOINT: &str =
    "https://github.com/359956085/FsTTY/releases/latest/download/latest.json";

pub(crate) fn is_stable_update(current: &Version, target: &Version) -> bool {
    target.pre.is_empty() && target > current
}

pub(crate) async fn github_first_source<T, GitHubFuture, MirrorFuture>(
    github: GitHubFuture,
    mirror: MirrorFuture,
    priority_timeout: Duration,
) -> Result<(AppUpdateSource, T), AppError>
where
    GitHubFuture: Future<Output = Result<T, String>>,
    MirrorFuture: Future<Output = Result<T, String>>,
{
    let github_error = match tokio::time::timeout(priority_timeout, github).await {
        Ok(Ok(value)) => return Ok((AppUpdateSource::GitHub, value)),
        Ok(Err(error)) => error,
        Err(_) => "GitHub 更新检查超时".to_owned(),
    };
    log::warn!("应用更新源检查失败：{github_error}");
    match mirror.await {
        Ok(value) => Ok((AppUpdateSource::Mirror, value)),
        Err(mirror_error) => {
            log::warn!("应用更新源检查失败：{mirror_error}");
            Err(AppError::Connection(format!(
                "所有应用更新源均不可用：{github_error}；{mirror_error}"
            )))
        }
    }
}

pub(crate) fn parse_proxy(proxy: &str) -> Result<Option<Url>, AppError> {
    let mut proxy = fstty_network::parse_proxy(proxy).map_err(AppError::Validation)?;
    if let Some(url) = &mut proxy {
        if url.scheme() == "socks5" {
            // 更新请求与 SSH 一样由代理解析目标域名，避免本机 DNS 绕过代理。
            url.set_scheme("socks5h")
                .map_err(|_| AppError::Validation("SOCKS5 代理地址无效".into()))?;
        }
    }
    Ok(proxy)
}
