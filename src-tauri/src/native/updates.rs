//! Windows desktop updater. Only the Broker can stage and install an update.
mod install;
use super::NativeHost;
use crate::{
    models::{AppUpdateInfo, AppUpdateSource, UpdateSourcePreference},
    services::update_policy::*,
};
use fstty_broker::update::{verify, MAX_INSTALLER};
use reqwest::{Client, Response};
use semver::Version;
use serde::Deserialize;
use std::{collections::BTreeMap, time::Duration};
use url::Url;

const MAX_MANIFEST: u64 = 1024 * 1024;
const INVALID: &str = "Invalid update manifest / 更新清单无效";
const NETWORK: &str = "Update request failed. Check the network, proxy and certificate / 更新请求失败，请检查网络、代理和证书";
const UNAVAILABLE: &str = "Updates require the installed desktop / 请使用已安装的桌面版检查更新";

#[derive(Deserialize)]
struct Manifest {
    version: String,
    notes: Option<String>,
    pub_date: Option<String>,
    platforms: BTreeMap<String, Artifact>,
}
#[derive(Deserialize, Clone, PartialEq, Eq)]
struct Artifact {
    url: String,
    signature: String,
}

/// URLs and signatures never come back from UI controls.
#[derive(Clone)]
pub struct Offer {
    info: AppUpdateInfo,
    artifact: Artifact,
}

impl Offer {
    pub fn info(&self) -> &AppUpdateInfo {
        &self.info
    }
}

pub struct VerifiedDownload {
    bytes: Vec<u8>,
    signature: String,
}
impl VerifiedDownload {
    pub fn size(&self) -> usize {
        self.bytes.len()
    }
}

fn valid_url(url: &Url) -> bool {
    (url.scheme() == "https"
        || (cfg!(test) && url.scheme() == "http" && url.host_str() == Some("127.0.0.1")))
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

fn parse_manifest(
    bytes: &[u8],
    current: &Version,
    source: AppUpdateSource,
) -> Result<Option<Offer>, String> {
    let manifest: Manifest = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
    let version = Version::parse(
        manifest
            .version
            .strip_prefix('v')
            .unwrap_or(&manifest.version),
    )
    .map_err(|_| INVALID)?;
    if !is_stable_update(current, &version) || !version.build.is_empty() {
        return Ok(None);
    }
    let plain = manifest.platforms.get("windows-x86_64");
    let nsis = manifest.platforms.get("windows-x86_64-nsis");
    let artifact = nsis.or(plain).ok_or(INVALID)?;
    if plain.zip(nsis).is_some_and(|(a, b)| a != b)
        || artifact.signature.trim().is_empty()
        || artifact.signature.len() > 4096
        || !valid_url(&Url::parse(&artifact.url).map_err(|_| INVALID)?)
    {
        return Err(INVALID.into());
    }
    Ok(Some(Offer {
        info: AppUpdateInfo {
            source,
            version: version.to_string(),
            body: manifest.notes,
            date: manifest.pub_date,
        },
        artifact: artifact.clone(),
    }))
}

fn network_error(error: reqwest::Error) -> String {
    // Raw reqwest diagnostics can contain signed redirect URLs and proxy credentials.
    if error.is_timeout() {
        "Update timed out / 更新请求超时".into()
    } else {
        NETWORK.into()
    }
}

async fn client(proxy: Option<Url>) -> Result<Client, String> {
    tokio::task::spawn_blocking(move || {
        fstty_network::ensure_tls_provider();
        let mut builder = Client::builder()
            .tls_backend_rustls()
            .user_agent(concat!("FsTTY/", env!("CARGO_PKG_VERSION")))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() >= 10 || !valid_url(attempt.url()) {
                    attempt.stop()
                } else {
                    attempt.follow()
                }
            }));
        if let Some(url) = proxy {
            builder = builder.proxy(reqwest::Proxy::all(url).map_err(network_error)?);
        }
        builder.build().map_err(network_error)
    })
    .await
    .map_err(|_| NETWORK)?
}

async fn get(client: &Client, url: &str, timeout: Duration) -> Result<Response, String> {
    if !valid_url(&Url::parse(url).map_err(|_| INVALID)?) {
        return Err(INVALID.into());
    }
    let response = client
        .get(url)
        .timeout(timeout)
        .send()
        .await
        .map_err(network_error)?;
    match response.status().as_u16() {
        200 | 204 => Ok(response),
        407 => Err("Proxy authentication failed / 代理认证失败".into()),
        status => Err(format!("HTTP {status} · {NETWORK}")),
    }
}

async fn read_limited(
    mut response: Response,
    limit: u64,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<Vec<u8>, String> {
    const SIZE: &str = "Invalid update size / 更新数据大小无效";
    let total = response.content_length();
    if total.is_some_and(|size| size == 0 || size > limit) {
        return Err(SIZE.into());
    }
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network_error)? {
        if chunk.len() > limit as usize - data.len() {
            return Err(SIZE.into());
        }
        data.try_reserve(chunk.len()).map_err(|_| SIZE)?;
        data.extend_from_slice(&chunk);
        progress(data.len() as u64, total);
    }
    if data.is_empty() || total.is_some_and(|n| n != data.len() as u64) {
        return Err(SIZE.into());
    }
    Ok(data)
}

async fn check_at(
    client: &Client,
    url: &str,
    source: AppUpdateSource,
) -> Result<Option<Offer>, String> {
    let response = get(client, url, CHECK_TIMEOUT).await?;
    if response.status() == 204 {
        return Ok(None);
    }
    let bytes = read_limited(response, MAX_MANIFEST, |_, _| {}).await?;
    let current = Version::parse(env!("CARGO_PKG_VERSION")).map_err(|_| INVALID)?;
    parse_manifest(&bytes, &current, source)
}

async fn select_source(
    client: &Client,
    preference: UpdateSourcePreference,
    github: &str,
    mirror: &str,
) -> Result<Option<Offer>, String> {
    let primary = check_at(client, github, AppUpdateSource::GitHub);
    let fallback = check_at(client, mirror, AppUpdateSource::Mirror);
    match preference {
        UpdateSourcePreference::GitHub => primary.await,
        UpdateSourcePreference::Mirror => fallback.await,
        UpdateSourcePreference::Auto => {
            github_first_source(primary, fallback, AUTO_GITHUB_PRIORITY)
                .await
                .map(|(_, result)| result)
                .map_err(|error| error.to_string())
        }
    }
}

fn ignored(version: &str, saved: Option<&str>) -> bool {
    saved
        .and_then(|text| Version::parse(text.trim_start_matches('v')).ok())
        .is_some_and(|last| Version::parse(version).is_ok_and(|target| target <= last))
}

impl NativeHost {
    async fn update_settings(&self) -> Result<(crate::models::AppSettings, Option<Url>), String> {
        let desktop = self.installed.clone().ok_or(UNAVAILABLE)?;
        let settings = self.state.settings_service.clone();
        tokio::task::spawn_blocking(move || {
            desktop.recheck(false)?;
            let store = settings
                .lock()
                .map_err(|_| "Settings unavailable / 设置不可用")?;
            let proxy = parse_proxy(&store.proxy_snapshot().0)
                .map_err(|_| "Invalid update proxy / 更新代理无效")?;
            Ok((store.get(), proxy))
        })
        .await
        .map_err(|_| UNAVAILABLE)?
    }

    pub async fn check_update(&self, automatic: bool) -> Result<Option<Offer>, String> {
        let (settings, proxy) = self.update_settings().await?;
        if automatic && !settings.auto_update {
            return Ok(None);
        }
        let client = client(proxy).await?;
        let result = select_source(
            &client,
            settings.update_source,
            GITHUB_UPDATE_ENDPOINT,
            MIRROR_UPDATE_ENDPOINT,
        )
        .await?;
        Ok(result.filter(|offer| {
            !automatic
                || !ignored(
                    &offer.info.version,
                    settings.ignored_update_version.as_deref(),
                )
        }))
    }

    pub async fn ignore_update(&self, offer: &Offer) -> Result<(), String> {
        let desktop = self.installed.clone().ok_or(UNAVAILABLE)?;
        let settings = self.state.settings_service.clone();
        let version = offer.info.version.clone();
        tokio::task::spawn_blocking(move || {
            desktop.recheck(false)?;
            settings
                .lock()
                .map_err(|_| "Settings unavailable / 设置不可用")?
                .set_ignored_update_version(version)
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .await
        .map_err(|_| UNAVAILABLE)?
    }

    pub async fn download_update(
        &self,
        offer: &Offer,
        progress: impl FnMut(u64, Option<u64>),
    ) -> Result<VerifiedDownload, String> {
        let (_, proxy) = self.update_settings().await?;
        let client = client(proxy).await?;
        let desktop = self.installed.clone().ok_or(UNAVAILABLE)?;
        let verified = fetch_verified(&client, &offer.artifact, progress).await?;
        tokio::task::spawn_blocking(move || desktop.recheck(false).map(|_| ()))
            .await
            .map_err(|_| UNAVAILABLE)??;
        Ok(verified)
    }
}

async fn fetch_verified(
    client: &Client,
    artifact: &Artifact,
    progress: impl FnMut(u64, Option<u64>),
) -> Result<VerifiedDownload, String> {
    let response = get(client, &artifact.url, DOWNLOAD_TIMEOUT).await?;
    let data = read_limited(response, MAX_INSTALLER, progress).await?;
    let signature = artifact.signature.clone();
    tokio::task::spawn_blocking(move || {
        verify(&data, &signature)
            .map_err(|_| "Signature verification failed / 更新包签名验证失败")?;
        Ok(VerifiedDownload {
            bytes: data,
            signature,
        })
    })
    .await
    .map_err(|_| "Verification interrupted / 验签中断")?
}

#[cfg(test)]
mod tests;
