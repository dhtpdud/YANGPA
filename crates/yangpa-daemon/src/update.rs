//! 앱 업데이트(`update.*`): 공개 저장소(`yangpa_core::release::REPO`)의 최신 릴리스를 확인하고 릴리스 파일을 받습니다.
//!
//! Tor로 도는 기기는 Arti로만(받기 한 번마다 새 회로) 보내 GitHub가 이 기기의 IP를 보지 못하게 합니다. 사용자가 일반 인터넷으로
//! 받기(`direct`)를 고른 때만 받기를 직접 연결로 하고, Tor가 실패해도 저절로 직접 연결로 바꾸지 않습니다. 오프라인 모드에서는
//! 막습니다(`presence::OFFLINE_BLOCKED`). 최신 판은 API(출구 IP마다 시간당 60번이라 Tor에서 자주 막힘) 대신
//! `releases/latest`가 넘겨주는 `…/releases/tag/v<판>` 주소에서 읽습니다(정식 판만, 시험판·초안은 빠짐).
//!
//! 받기: 서명한 `SHA256SUMS.txt`와 `.sig`를 먼저 받아 확인하고, 그 목록에 있는 그 판의 파일만 데이터 폴더 `updates/`에
//! `.part`로 받아 SHA-256이 맞을 때만 제 이름으로 바꿉니다. 목록·서명도 같은 폴더에 두어 앱이 설치 직전에 다시
//! 확인합니다(앱 `update.rs`). 진행은 `update.progress` 알림으로 보냅니다. 데몬이 뜰 때 지난 파일을 지웁니다.
//! 받는 중에 `update.cancel`이 오면 받기를 멈추고 받던 파일을 지웁니다.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::watch;
use tracing::{debug, info, warn};
use url::Url;
use yangpa_core::release::{self, REPO, SUMS, SUMS_SIG};
use yangpa_net::TorIsolation;
use yangpa_rpc::RpcError;
use yangpa_rpc::api::{Notification, UpdateDownloadParams, UpdateInfo};

use crate::blobs::preview::{Body, Route, http_location, http_open};
use crate::node::Node;

/// 받는 파일 크기 상한(포터블 zip이 400MB 남짓).
const MAX_ASSET: u64 = 1 << 30;
/// 서명 목록·서명 크기 상한.
const MAX_SUMS: u64 = 64 * 1024;
/// 읽기마다 기다리는 시간. Tor 회로가 멈추면 그 연결을 버리고 새 회로로 이어 받습니다(전체 시간은 제한하지 않음).
const IDLE: Duration = Duration::from_secs(60);
/// 일반 인터넷으로 연결해 응답 머리까지 기다리는 시간. GitHub를 막은 망이면 OS 시간 제한(길면 십여 분)까지 붙들려
/// Tor로 다시 받지 못하므로 짧게 끊습니다.
const DIRECT_OPEN: Duration = Duration::from_secs(30);
/// 받은 양이 늘지 않은 시도가 이만큼 이어지면 그만둡니다.
const TRIES: u32 = 6;
/// 목록·서명을 받아 볼 횟수.
const SMALL_TRIES: u32 = 3;
/// 다시 해 보기 전에 기다리는 시간(실패가 이어질수록 늘림).
const RETRY_WAIT: Duration = if cfg!(test) {
    Duration::ZERO
} else {
    Duration::from_secs(3)
};
/// 확인 한 번의 시간 상한.
const CHECK_TIMEOUT: Duration = Duration::from_secs(60);
/// 진행 알림 간격.
const PROGRESS_EVERY: Duration = Duration::from_millis(500);
/// 받는 주소로 허용하는 호스트(GitHub가 릴리스 파일을 저장소 호스트로 넘겨줌).
const HOSTS: [&str; 3] = [
    "github.com",
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
];
const DIR: &str = "updates";

#[derive(Default)]
pub(crate) struct UpdateState {
    /// 받는 중이면 그 받기를 멈추는 신호(한 번에 하나). 멈춘 받기가 파일을 다 지울 때까지 남겨, 그사이 새 받기가
    /// 같은 폴더를 쓰지 못하게 합니다.
    running: Mutex<Option<watch::Sender<bool>>>,
}

impl UpdateState {
    /// 받기를 맡습니다. 이미 받는 중이면 `None`.
    fn begin(&self) -> Option<watch::Receiver<bool>> {
        let mut running = self.running.lock();
        if running.is_some() {
            return None;
        }
        let (stop, stopped) = watch::channel(false);
        *running = Some(stop);
        Some(stopped)
    }

    /// 받는 중이면 멈추라고 알립니다.
    fn cancel(&self) {
        if let Some(stop) = self.running.lock().as_ref() {
            stop.send_replace(true);
        }
    }

    fn end(&self) {
        self.running.lock().take();
    }
}

fn dir(node: &Node) -> PathBuf {
    node.cfg.data_dir.join(DIR)
}

/// 지난 업데이트 파일을 지웁니다(설치를 마쳤거나 그만둔 것). 설치 파일이 아직 돌아 못 지우면 다음에 지웁니다.
pub(crate) fn start(node: &Node) {
    if let Err(e) = std::fs::remove_dir_all(dir(node))
        && e.kind() != std::io::ErrorKind::NotFound
    {
        debug!(error = %e, "지난 업데이트 파일을 지우지 못했습니다");
    }
}

fn route(node: &Node, direct: bool) -> Route {
    if !direct && crate::tor::tor_active(node) {
        Route::Tor {
            net: node.net.clone(),
            isolation: TorIsolation::new(),
        }
    } else {
        Route::Direct
    }
}

fn latest_url() -> Url {
    Url::parse(&format!("https://github.com/{REPO}/releases/latest")).expect("고정 주소")
}

pub(crate) async fn check(node: &Arc<Node>) -> Result<UpdateInfo, RpcError> {
    let found = tokio::time::timeout(
        CHECK_TIMEOUT,
        http_location(&route(node, false), &latest_url()),
    )
    .await
    .ok()
    .flatten();
    let latest = found
        .filter(|(status, _)| (300..400).contains(status))
        .and_then(|(_, loc)| tag_version(&loc?))
        .ok_or_else(|| RpcError::network("업데이트를 확인하지 못했습니다"))?;
    let current = env!("CARGO_PKG_VERSION").to_owned();
    Ok(UpdateInfo {
        newer: release::is_newer(&latest, &current),
        current,
        latest,
    })
}

/// `releases/latest`가 넘겨준 주소(`https://github.com/<REPO>/releases/tag/v<판>`)의 판(`x.y.z`).
fn tag_version(location: &str) -> Option<String> {
    let u = latest_url().join(location).ok()?;
    if u.host_str() != Some("github.com") {
        return None;
    }
    let v = u.path().strip_prefix(&format!("/{REPO}/releases/tag/v"))?;
    release::parse_version(v)?;
    Some(v.to_owned())
}

/// 받기를 시작합니다(끝은 `update.progress`로). 이미 받는 중이면 그 진행이 이어집니다.
pub(crate) fn download(node: &Arc<Node>, p: UpdateDownloadParams) -> Result<(), RpcError> {
    if !release::valid_asset(&p.asset, &p.version) {
        return Err(RpcError::invalid_params(
            "릴리스 파일 이름이 올바르지 않습니다",
        ));
    }
    let Some(mut stopped) = node.update.begin() else {
        return Ok(());
    };
    let node = node.clone();
    tokio::spawn(async move {
        let r = tokio::select! {
            r = fetch(&node, &p) => r,
            _ = stopped.wait_for(|stop| *stop) => Err("cancelled"),
        };
        if r == Err("cancelled") {
            // 받던 `.part`를 지웁니다. 아직 닫히지 않아 못 지우면 다음 받기나 데몬 시작 때 지웁니다.
            let _ = tokio::fs::remove_dir_all(dir(&node)).await;
        }
        node.update.end();
        match r {
            Ok(total) => {
                info!("업데이트 파일을 받았습니다");
                publish(&node, &p.version, total, total, true, None);
            }
            Err("cancelled") => {
                info!("업데이트 파일 받기를 멈췄습니다");
                publish(&node, &p.version, 0, 0, false, Some("cancelled"));
            }
            Err(reason) => {
                warn!(reason, "업데이트 파일을 받지 못했습니다");
                publish(&node, &p.version, 0, 0, false, Some(reason));
            }
        }
    });
    Ok(())
}

/// 받는 중이면 멈춥니다(끝은 `update.progress`의 `cancelled`). 받는 중이 아니면 아무것도 하지 않습니다.
pub(crate) fn cancel(node: &Node) {
    node.update.cancel();
}

fn publish(node: &Node, version: &str, done: u64, total: u64, ready: bool, error: Option<&str>) {
    node.notify.publish(Notification::UpdateProgress {
        version: version.to_owned(),
        done,
        total,
        ready,
        error: error.map(str::to_owned),
    });
}

fn allowed(u: &Url) -> bool {
    u.host_str().is_some_and(|h| HOSTS.contains(&h))
}

/// 받은 크기. 실패하면 까닭 코드(`unsigned`·`network`·`hash`·`failed`, 멈추면 `cancelled`. 앱이 문구로 바꿈).
async fn fetch(node: &Arc<Node>, p: &UpdateDownloadParams) -> Result<u64, &'static str> {
    let base = format!(
        "https://github.com/{REPO}/releases/download/v{}/",
        p.version
    );
    let sums = fetch_small(node, p.direct, &format!("{base}{SUMS}"))
        .await
        .ok_or("network")?;
    // 목록은 받았는데 서명이 없으면 서명하지 않은 릴리스입니다(서명 키가 생기기 전 판).
    let sig = fetch_small(node, p.direct, &format!("{base}{SUMS_SIG}"))
        .await
        .ok_or("unsigned")?;
    let want = release::signed_sum(&sums, &sig, &p.asset).ok_or("unsigned")?;
    let dir = dir(node);
    // 지난 판 파일을 지우고 새로 받습니다.
    let _ = tokio::fs::remove_dir_all(&dir).await;
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|_| "failed")?;
    let part = dir.join(format!("{}.part", p.asset));
    let url = Url::parse(&format!("{base}{}", p.asset)).map_err(|_| "failed")?;
    // 시도마다 새 회로: 멈춘 회로나 느린 출구를 다시 쓰지 않게.
    let open = |from| {
        let route = route(node, p.direct);
        let url = url.clone();
        async move { open_body(&route, url, MAX_ASSET, from).await }
    };
    let (got, total) = stream(open, &part, |done, total| {
        publish(node, &p.version, done, total, false, None)
    })
    .await?;
    if got != want {
        let _ = tokio::fs::remove_file(&part).await;
        return Err("hash");
    }
    // 앱은 파일이 제 이름일 때만 설치하므로 목록·서명을 먼저 둡니다.
    for (name, bytes) in [(SUMS, &sums), (SUMS_SIG, &sig)] {
        tokio::fs::write(dir.join(name), bytes)
            .await
            .map_err(|_| "failed")?;
    }
    tokio::fs::rename(&part, dir.join(&p.asset))
        .await
        .map_err(|_| "failed")?;
    Ok(total)
}

/// 목록·서명처럼 작은 파일. 회로가 나쁠 수 있어 새 회로로 몇 번 더 해 봅니다.
async fn fetch_small(node: &Node, direct: bool, url: &str) -> Option<Vec<u8>> {
    let url = Url::parse(url).ok()?;
    for _ in 0..SMALL_TRIES {
        if let Some(b) = small_once(&route(node, direct), url.clone()).await {
            return Some(b);
        }
    }
    None
}

async fn open_body(route: &Route, url: Url, max: u64, from: u64) -> Option<Body> {
    let body = http_open(route, url, allowed, max, from);
    match route {
        Route::Direct => tokio::time::timeout(DIRECT_OPEN, body).await.ok()?,
        Route::Tor { .. } => body.await,
    }
}

async fn small_once(route: &Route, url: Url) -> Option<Vec<u8>> {
    let body = open_body(route, url, MAX_SUMS, 0).await?;
    let mut out = body.rest;
    let more = body.len.saturating_sub(out.len() as u64);
    tokio::time::timeout(IDLE, body.io.take(more).read_to_end(&mut out))
        .await
        .ok()?
        .ok()?;
    out.truncate(usize::try_from(body.len).ok()?);
    (out.len() as u64 == body.len).then_some(out)
}

/// 본문을 `part`에 쓰며 SHA-256(소문자 hex)과 크기를 돌려줍니다. 진행은 `progress(받은, 전체)`로 0.5초마다.
/// 연결이 끊기거나 멈추면 `open(받은 크기)`로 다시 열어 이어 받습니다. Tor로 수백 MB를 받다가 회로가 한 번 멈췄다고
/// 처음부터 다시 받지 않게 하려는 것입니다. 받은 양이 늘지 않은 시도가 `TRIES`번 이어지면 그만둡니다.
async fn stream<F, Fut>(
    mut open: F,
    part: &Path,
    mut progress: impl FnMut(u64, u64),
) -> Result<(String, u64), &'static str>
where
    F: FnMut(u64) -> Fut,
    Fut: Future<Output = Option<Body>>,
{
    let mut file = tokio::fs::File::create(part).await.map_err(|_| "failed")?;
    let mut hash = Sha256::new();
    let mut done = 0u64;
    let mut total = None;
    let mut last = Instant::now();
    let mut fails = 0;
    loop {
        if fails > 0 {
            if fails >= TRIES {
                return Err("network");
            }
            tokio::time::sleep(RETRY_WAIT * fails).await;
        }
        let Some(mut body) = open(done).await else {
            fails += 1;
            continue;
        };
        let size = body.start + body.len;
        if *total.get_or_insert(size) != size {
            // 받는 사이 파일이 바뀌었습니다.
            return Err("network");
        }
        if body.start != done {
            if body.start != 0 {
                fails += 1;
                continue;
            }
            // 서버가 이어 받기를 무시하고 처음부터 줬습니다.
            file.set_len(0).await.map_err(|_| "failed")?;
            file.rewind().await.map_err(|_| "failed")?;
            hash = Sha256::new();
            done = 0;
        }
        let before = done;
        let r = copy(
            &mut body,
            &mut file,
            &mut hash,
            &mut done,
            size,
            &mut progress,
            &mut last,
        )
        .await;
        match r {
            Ok(()) => break,
            Err("failed") => return Err("failed"),
            Err(_) => fails = if done > before { 1 } else { fails + 1 },
        }
        progress(done, size);
        info!(done, size, "업데이트 파일 받기가 끊겨 이어 받습니다");
    }
    file.sync_all().await.map_err(|_| "failed")?;
    let hex = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok((hex, done))
}

/// 응답 하나를 끝(`size`)까지 씁니다. 끊기거나 `IDLE` 동안 아무것도 오지 않으면 `network`.
async fn copy(
    body: &mut Body,
    file: &mut tokio::fs::File,
    hash: &mut Sha256,
    done: &mut u64,
    size: u64,
    progress: &mut impl FnMut(u64, u64),
    last: &mut Instant,
) -> Result<(), &'static str> {
    let rest = std::mem::take(&mut body.rest);
    let mut buf = vec![0u8; 64 * 1024];
    let mut chunk: &[u8] = &rest;
    loop {
        // 길이보다 더 온 것은 버립니다.
        let take = chunk
            .len()
            .min(usize::try_from(size - *done).unwrap_or(usize::MAX));
        hash.update(&chunk[..take]);
        file.write_all(&chunk[..take]).await.map_err(|_| "failed")?;
        *done += take as u64;
        if *done >= size {
            return Ok(());
        }
        if last.elapsed() >= PROGRESS_EVERY {
            progress(*done, size);
            *last = Instant::now();
        }
        let n = tokio::time::timeout(IDLE, body.io.read(&mut buf))
            .await
            .map_err(|_| "network")?
            .map_err(|_| "network")?;
        if n == 0 {
            return Err("network");
        }
        chunk = &buf[..n];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_tag_from_redirect() {
        let ok = format!("https://github.com/{REPO}/releases/tag/v1.2.3");
        assert_eq!(tag_version(&ok).as_deref(), Some("1.2.3"));
        assert_eq!(
            tag_version(&format!("/{REPO}/releases/tag/v1.2.3")).as_deref(),
            Some("1.2.3")
        );
        for bad in [
            format!("https://github.com/{REPO}/releases/tag/v1.2.3-rc.1"),
            format!("https://github.com/{REPO}/releases/tag/1.2.3"),
            format!("https://github.com/{REPO}/releases"),
            format!("https://evil.example/{REPO}/releases/tag/v9.9.9"),
            "https://github.com/someone/else/releases/tag/v9.9.9".to_owned(),
        ] {
            assert_eq!(tag_version(&bad), None, "{bad}");
        }
    }

    #[tokio::test]
    async fn cancel_stops_only_the_running_download() {
        let s = UpdateState::default();
        s.cancel(); // 받는 중이 아니면 아무 일도 없음
        let mut first = s.begin().expect("첫 받기");
        assert!(s.begin().is_none(), "한 번에 하나");
        s.cancel();
        first.wait_for(|stop| *stop).await.expect("멈춤 신호");
        // 멈춘 받기가 정리를 마치기 전에는 새 받기를 맡지 않음.
        assert!(s.begin().is_none());
        s.end();
        let next = s.begin().expect("다음 받기");
        assert!(!*next.borrow(), "지난 멈춤이 다음 받기에 남지 않음");
    }

    #[test]
    fn direct_only_when_asked() {
        let p: UpdateDownloadParams =
            serde_json::from_str(r#"{"version":"1.2.0","asset":"YANGPA_1.2.0_x64-setup.exe"}"#)
                .unwrap();
        assert!(!p.direct);
    }

    #[test]
    fn only_github_hosts() {
        assert!(allowed(&Url::parse("https://github.com/x").unwrap()));
        assert!(allowed(
            &Url::parse("https://release-assets.githubusercontent.com/x").unwrap()
        ));
        assert!(!allowed(
            &Url::parse("https://github.com.evil.example/x").unwrap()
        ));
        assert!(!allowed(&Url::parse("https://example.com/x").unwrap()));
    }

    /// 실제 릴리스 파일(CLI zip 24MB)을 직접 받아 목록의 SHA-256과 맞는지. 네트워크가 필요해 평소에는 돌지 않습니다:
    /// `cargo test -p yangpa-daemon --lib update -- --ignored`
    #[tokio::test]
    #[ignore = "GitHub에 직접 접속"]
    async fn streams_real_release_file() {
        let dir = tempfile::tempdir().unwrap();
        let base = format!("https://github.com/{REPO}/releases/download/v1.0.0/");
        let sums = small_once(
            &Route::Direct,
            Url::parse(&format!("{base}{SUMS}")).unwrap(),
        )
        .await
        .expect("목록");
        let asset = "yangpa-cli-1.0.0-x86_64-pc-windows-msvc.zip";
        let want = std::str::from_utf8(&sums)
            .unwrap()
            .lines()
            .find_map(|l| l.strip_suffix(asset)?.split_whitespace().next())
            .unwrap()
            .to_owned();
        let url = Url::parse(&format!("{base}{asset}")).unwrap();
        // 앞 1MB를 받은 뒤 끊고 이어 받아, 실제 저장소가 Range(206)에 답하는지도 봅니다.
        let mut first = true;
        let open = |from| {
            let url = url.clone();
            let cut = std::mem::take(&mut first);
            async move {
                let mut b = open_body(&Route::Direct, url, MAX_ASSET, from).await?;
                if cut {
                    b.io = Box::new(cut_after(b.io, 1 << 20));
                } else {
                    assert_eq!(b.start, from, "이어 받기(206)");
                }
                Some(b)
            }
        };
        let (got, total) = stream(open, &dir.path().join("a.part"), |_, _| {})
            .await
            .expect("받기");
        assert_eq!(got, want);
        assert_eq!(
            std::fs::metadata(dir.path().join("a.part")).unwrap().len(),
            total
        );
    }

    /// `n`바이트를 준 뒤 끊기는 연결.
    fn cut_after(io: Box<dyn crate::blobs::preview::Io>, n: u64) -> impl crate::blobs::preview::Io {
        tokio::io::join(io.take(n), tokio::io::sink())
    }

    /// `data[start..start+give]`만 주고 끊기는 응답(전체 길이는 `data.len() - start`로 알림).
    async fn body(data: &[u8], start: usize, give: usize) -> Body {
        let (mut w, r) = tokio::io::duplex(data.len().max(1));
        w.write_all(&data[start..start + give]).await.unwrap();
        drop(w);
        Body {
            io: Box::new(r),
            rest: Vec::new(),
            start: start as u64,
            len: (data.len() - start) as u64,
        }
    }

    fn data() -> Vec<u8> {
        (0..200_000u32).map(|i| (i * 7 % 251) as u8).collect()
    }

    fn sha(d: &[u8]) -> String {
        Sha256::digest(d)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    #[tokio::test]
    async fn resumes_where_the_cut_left_off() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("a.part");
        let d = data();
        let mut asked = Vec::new();
        let open = |from: u64| {
            asked.push(from);
            let n = asked.len();
            let d = d.clone();
            async move {
                // 첫 시도는 70,000바이트에서 끊기고, 두 번째는 연결이 안 되고, 세 번째에 받은 데부터 끝까지.
                match n {
                    1 => Some(body(&d, 0, 70_000).await),
                    2 => None,
                    _ => Some(body(&d, 70_000, d.len() - 70_000).await),
                }
            }
        };
        let (hash, size) = stream(open, &part, |_, _| {}).await.expect("받기");
        assert_eq!((hash, size), (sha(&d), d.len() as u64));
        assert_eq!(std::fs::read(&part).unwrap(), d);
        assert_eq!(asked, [0, 70_000, 70_000]);
    }

    #[tokio::test]
    async fn starts_over_when_the_server_ignores_the_range() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("a.part");
        let d = data();
        let open = |from: u64| {
            let d = d.clone();
            async move {
                Some(if from == 0 {
                    body(&d, 0, 50_000).await
                } else {
                    // Range를 무시하고 200으로 전체를 줌.
                    body(&d, 0, d.len()).await
                })
            }
        };
        let (hash, size) = stream(open, &part, |_, _| {}).await.expect("받기");
        assert_eq!((hash, size), (sha(&d), d.len() as u64));
        assert_eq!(std::fs::read(&part).unwrap(), d);
    }

    #[tokio::test]
    async fn gives_up_after_tries_without_progress() {
        let dir = tempfile::tempdir().unwrap();
        let d = data();
        let mut calls = 0;
        let open = |from: u64| {
            calls += 1;
            let d = d.clone();
            // 처음에 조금 받고, 그 뒤로는 한 바이트도 더 오지 않음.
            async move { Some(body(&d, from as usize, if from == 0 { 10 } else { 0 }).await) }
        };
        let r = stream(open, &dir.path().join("a.part"), |_, _| {}).await;
        assert_eq!(r, Err("network"));
        // 조금이라도 받은 첫 시도 뒤로 빈손 시도가 이어져 실패가 TRIES번이 되면 그만둠.
        assert_eq!(calls, TRIES as usize);
    }
}
