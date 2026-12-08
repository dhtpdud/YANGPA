//! 기본 로그 파일: 데이터 폴더의 `logs/yangpad.log`. 앱이 띄운 데몬(데스크톱)과 앱 안의 데몬(Android)은 표준 출력이
//! 어디에도 남지 않아, 오류를 나중에 볼 수 있게 경고 이상을 여기에 씁니다. 크기가 상한을 넘으면 `yangpad.log.1`로
//! 돌리고 새로 씁니다(둘을 합쳐 상한의 두 배까지). 사용자는 설정 › 진단의 로그 내보내기(`diag.log_export`)로 꺼냅니다.
//!
//! 로그에는 메시지 내용·키·주소를 남기지 않는다는 규칙은 그대로이고, 이 파일도 `diag.leakcheck`가 데이터 폴더와 함께
//! 훑습니다.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use parking_lot::Mutex;
use yangpa_core::Timestamp;

/// 기본 로그 파일의 수준: 이 저장소의 크레이트만 경고 이상. 다른 라이브러리(libp2p·Arti 등)의 경고는 주소가 실릴 수
/// 있어 파일에 남기지 않습니다.
pub const DEFAULT_FILTER: &str = concat!(
    "off,yangpa_core=warn,yangpa_crypto=warn,yangpa_daemon=warn,yangpa_net=warn,",
    "yangpa_rpc=warn,yangpa_sfu=warn,yangpa_store=warn,yangpa_sync=warn,yangpa_zl=warn",
);

/// 자세한 로그(`diag.log_verbose`)의 수준: 이 저장소 크레이트만 debug. 다른 라이브러리는 켜도 그대로 끕니다.
pub const VERBOSE_FILTER: &str = concat!(
    "off,yangpa_core=debug,yangpa_crypto=debug,yangpa_daemon=debug,yangpa_net=debug,",
    "yangpa_rpc=debug,yangpa_sfu=debug,yangpa_store=debug,yangpa_sync=debug,yangpa_zl=debug",
);

/// 자세한 로그를 켜 두는 시간. 끄기를 잊어도 기본 수준으로 돌아옵니다.
pub const VERBOSE_FOR: Duration = Duration::from_secs(60 * 60);

/// 파일 하나의 크기 상한.
pub const MAX_BYTES: u64 = 4 * 1024 * 1024;

type Apply = Box<dyn Fn(bool) -> Result<(), String> + Send + Sync>;

/// 로그 수준 스위치. 구독자는 프로세스에 하나라 [`LEVEL`] 하나를 씁니다. 구독자를 세운 쪽(앱이 띄운 yangpad, Android
/// 앱)이 [`LevelSwitch::install`]로 바꾸는 방법을 알려야 켤 수 있습니다.
pub struct LevelSwitch {
    apply: OnceLock<Apply>,
    until: std::sync::Mutex<Option<Timestamp>>,
}

/// 이 프로세스의 로그 수준 스위치.
pub static LEVEL: LevelSwitch = LevelSwitch::new();

impl LevelSwitch {
    pub const fn new() -> LevelSwitch {
        LevelSwitch {
            apply: OnceLock::new(),
            until: std::sync::Mutex::new(None),
        }
    }

    /// `apply(true)`는 자세한 수준, `apply(false)`는 원래 수준으로 바꿉니다. 처음 한 번만 받습니다.
    pub fn install(&self, apply: impl Fn(bool) -> Result<(), String> + Send + Sync + 'static) {
        let _ = self.apply.set(Box::new(apply));
    }

    /// 이 실행에서 켤 수 있는지(직접 띄운 yangpad는 `--log`로 정합니다).
    pub fn available(&self) -> bool {
        self.apply.get().is_some()
    }

    /// 켜져 있으면 저절로 꺼지는 시각.
    pub fn until(&self) -> Option<Timestamp> {
        *self.until.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 켜면 꺼질 시각(`now` + [`VERBOSE_FOR`])을, 끄면 `None`을 돌려줍니다. 다시 켜면 시간이 새로 시작합니다.
    pub fn set(&self, on: bool, now: Timestamp) -> Result<Option<Timestamp>, String> {
        let apply = self.apply.get().ok_or("수준을 바꿀 수 없는 실행")?;
        let mut until = self.until.lock().unwrap_or_else(|e| e.into_inner());
        // 끈 뒤에는 info가 남지 않으므로, 끄는 줄은 바꾸기 전에 남깁니다.
        if !on && until.is_some() {
            tracing::info!("자세한 로그를 끔");
        }
        apply(on)?;
        *until = on.then(|| now.saturating_add(VERBOSE_FOR));
        if on {
            tracing::info!(minutes = VERBOSE_FOR.as_secs() / 60, "자세한 로그를 켬");
        }
        Ok(*until)
    }

    /// 시간 제한: `until`에 꺼지도록 켠 것이 그대로면 끕니다. 그 사이 다시 켜거나 껐으면 둡니다.
    pub fn expire(&self, until: Timestamp) {
        if self.until() == Some(until) {
            let _ = self.set(false, Timestamp::now());
        }
    }
}

impl Default for LevelSwitch {
    fn default() -> Self {
        LevelSwitch::new()
    }
}

/// 데이터 폴더의 기본 로그 파일 경로.
pub fn default_path(data_dir: &Path) -> PathBuf {
    data_dir.join("logs").join("yangpad.log")
}

/// 상한을 넘어 돌린 앞 파일(`yangpad.log.1`).
fn rotated(path: &Path) -> PathBuf {
    let mut old = path.as_os_str().to_owned();
    old.push(".1");
    old.into()
}

/// 기본 로그 파일을 지웁니다(계정 지우기). 열려 있는 파일은 윈도에서 닫힐 때(데몬이 다시 뜰 때) 사라지고, 그때까지
/// 쓰는 줄은 함께 사라집니다.
pub fn remove(data_dir: &Path) {
    let path = default_path(data_dir);
    let _ = std::fs::remove_file(rotated(&path));
    let _ = std::fs::remove_file(path);
}

/// 로그 내보내기: 앞 파일(`.1`)부터 지금 파일까지 시간 순서로 `dest` 한 파일에 이어 씁니다. 남은 로그가 없으면
/// `dest`를 만들지 않고 `Ok(false)`. `dest`가 이미 있으면 덮어쓰지 않고(`AlreadyExists`), 쓰다 실패하면 만든 파일을
/// 지웁니다. 데몬이 쓰는 중인 파일도 읽을 수 있습니다(윈도 std도 공유 모드로 엶).
pub fn export(data_dir: &Path, dest: &Path) -> io::Result<bool> {
    let path = default_path(data_dir);
    // 데몬은 시작할 때 빈 파일을 먼저 만들어 두므로, 경고가 한 줄도 없던 기기에서도 파일은 있습니다. 빈 파일은 없는 것으로
    // 봐야 빈 내보내기 대신 "남은 로그가 없습니다"를 알립니다.
    let sources: Vec<File> = [rotated(&path), path]
        .iter()
        .filter_map(|p| File::open(p).ok())
        .filter(|f| f.metadata().is_ok_and(|m| m.len() > 0))
        .collect();
    if sources.is_empty() {
        return Ok(false);
    }
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)?;
    let written = sources
        .into_iter()
        .try_for_each(|mut f| io::copy(&mut f, &mut out).map(drop))
        .and_then(|()| out.sync_all());
    if let Err(e) = written {
        drop(out);
        let _ = std::fs::remove_file(dest);
        return Err(e);
    }
    Ok(true)
}

struct Open {
    path: PathBuf,
    /// 돌리는 동안만 비어 있습니다.
    file: Option<File>,
    len: u64,
    max: u64,
}

impl Open {
    fn new(path: &Path, max: u64) -> io::Result<Open> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = open_append(path)?;
        let len = file.metadata()?.len();
        let mut o = Open {
            path: path.to_owned(),
            file: Some(file),
            len,
            max,
        };
        if o.len >= max {
            o.rotate()?;
        }
        Ok(o)
    }

    fn rotate(&mut self) -> io::Result<()> {
        let old = rotated(&self.path);
        // 열린 채로는 이름을 바꿀 수 없는 OS(윈도)가 있어 먼저 닫습니다. 실패해도 지금 파일을 다시 열어 계속 씁니다.
        self.file = None;
        let renamed = std::fs::rename(&self.path, &old);
        self.file = Some(open_append(&self.path)?);
        renamed?;
        self.len = 0;
        Ok(())
    }
}

fn open_append(path: &Path) -> io::Result<File> {
    let mut o = std::fs::OpenOptions::new();
    o.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(path)
}

/// `tracing_subscriber`의 쓰기 대상. 열기 전(Android에서 데이터 폴더를 정하기 전)에 온 줄은 버립니다. 복제본은 같은
/// 파일을 씁니다.
#[derive(Clone, Default)]
pub struct LogWriter(Arc<Mutex<Option<Open>>>);

impl LogWriter {
    /// 이 파일에 쓰기 시작합니다(이미 열려 있으면 바꿈).
    pub fn open(&self, path: &Path) -> io::Result<()> {
        self.open_with_max(path, MAX_BYTES)
    }

    fn open_with_max(&self, path: &Path, max: u64) -> io::Result<()> {
        *self.0.lock() = Some(Open::new(path, max)?);
        Ok(())
    }
}

impl Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut g = self.0.lock();
        let Some(o) = g.as_mut() else {
            return Ok(buf.len());
        };
        if o.len > 0 && o.len.saturating_add(buf.len() as u64) > o.max {
            // 돌리지 못하면(다른 프로그램이 잡고 있는 등) 지금 파일에 계속 씁니다.
            let _ = o.rotate();
        }
        let Some(f) = o.file.as_mut() else {
            return Ok(buf.len());
        };
        f.write_all(buf)?;
        o.len = o.len.saturating_add(buf.len() as u64);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.0.lock().as_mut().and_then(|o| o.file.as_mut()) {
            Some(f) => f.flush(),
            None => Ok(()),
        }
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogWriter {
    type Writer = LogWriter;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_filter_is_valid() {
        for f in [DEFAULT_FILTER, VERBOSE_FILTER] {
            assert!(!f.contains(char::is_whitespace));
            assert!(tracing_subscriber::EnvFilter::try_new(f).is_ok());
        }
        // 자세한 수준도 같은 크레이트만 켭니다(다른 라이브러리의 주소가 실리지 않게).
        assert_eq!(
            DEFAULT_FILTER.replace("=warn", ""),
            VERBOSE_FILTER.replace("=debug", "")
        );
    }

    #[test]
    fn level_switch_turns_on_for_a_while_and_expires_only_its_own_turn() {
        let s = LevelSwitch::new();
        assert!(!s.available());
        assert!(
            s.set(true, Timestamp(0)).is_err(),
            "구독자가 알리지 않으면 못 켬"
        );
        let calls = Arc::new(Mutex::new(Vec::new()));
        let c = calls.clone();
        s.install(move |v| {
            c.lock().push(v);
            Ok(())
        });
        assert!(s.available());
        let first = s.set(true, Timestamp(1_000)).expect("켜기").expect("시각");
        assert_eq!(first, Timestamp(1_000).saturating_add(VERBOSE_FOR));
        // 다시 켜면 시간이 새로 시작하고, 앞서 켠 것의 시간 제한은 아무것도 끄지 않습니다.
        let second = s.set(true, Timestamp(2_000)).expect("켜기").expect("시각");
        s.expire(first);
        assert_eq!(s.until(), Some(second));
        s.expire(second);
        assert_eq!(s.until(), None);
        assert_eq!(*calls.lock(), vec![true, true, false]);
        // 이미 꺼졌으면 시간 제한은 아무것도 하지 않습니다.
        s.expire(second);
        assert_eq!(calls.lock().len(), 3);
    }

    /// yangpad·Android가 세우는 것과 같은 구독자로, 켠 동안의 debug 줄만 파일에 남는지 봅니다.
    #[test]
    fn verbose_reload_changes_what_reaches_the_file() {
        use tracing_subscriber::EnvFilter;
        let dir = tempfile::tempdir().expect("임시 폴더");
        let path = default_path(dir.path());
        let w = LogWriter::default();
        w.open(&path).expect("열기");
        let builder = tracing_subscriber::fmt()
            .with_env_filter(EnvFilter::new(DEFAULT_FILTER))
            .with_ansi(false)
            .with_writer(w)
            .with_filter_reloading();
        let handle = builder.reload_handle();
        let s = LevelSwitch::new();
        s.install(move |v| {
            let f = if v { VERBOSE_FILTER } else { DEFAULT_FILTER };
            handle.reload(EnvFilter::new(f)).map_err(|e| e.to_string())
        });
        tracing::subscriber::with_default(builder.finish(), || {
            tracing::debug!("before-on");
            s.set(true, Timestamp(0)).expect("켜기");
            tracing::debug!("while-on");
            s.set(false, Timestamp(0)).expect("끄기");
            tracing::debug!("after-off");
        });
        let log = std::fs::read_to_string(&path).expect("로그");
        assert!(log.contains("while-on"), "{log}");
        assert!(
            !log.contains("before-on") && !log.contains("after-off"),
            "{log}"
        );
        assert!(log.contains("자세한 로그를 켬") && log.contains("자세한 로그를 끔"));
    }

    #[test]
    fn writes_nothing_before_open_and_rotates_at_the_cap() {
        let dir = tempfile::tempdir().expect("임시 폴더");
        let path = default_path(dir.path());
        let mut w = LogWriter::default();
        w.write_all(b"before open\n").expect("버림");
        assert!(!path.exists());
        w.open_with_max(&path, 32).expect("열기");
        w.write_all(b"0123456789abcdef0123\n").expect("쓰기");
        w.write_all(b"second line over cap\n").expect("쓰기");
        let old = std::fs::read_to_string(path.with_extension("log.1")).expect("돌린 파일");
        let cur = std::fs::read_to_string(&path).expect("지금 파일");
        assert_eq!(old, "0123456789abcdef0123\n");
        assert_eq!(cur, "second line over cap\n");
        // 다시 열 때 이미 상한을 넘었으면 돌리고 시작합니다.
        w.write_all(b"third line goes past it\n").expect("쓰기");
        drop(w);
        let w = LogWriter::default();
        std::fs::write(&path, vec![b'x'; 40]).expect("부풀리기");
        w.open_with_max(&path, 32).expect("다시 열기");
        assert_eq!(std::fs::metadata(&path).expect("파일").len(), 0);
    }

    #[test]
    fn export_joins_old_then_current_and_never_overwrites() {
        let dir = tempfile::tempdir().expect("임시 폴더");
        let dest = dir.path().join("out.log");
        assert!(!export(dir.path(), &dest).expect("빈 폴더"));
        assert!(!dest.exists(), "남은 로그가 없으면 파일을 만들지 않음");

        // 데몬이 시작할 때 만든 빈 파일만 있으면 남은 로그가 없는 것입니다(0바이트 파일을 내보내지 않음).
        let path = default_path(dir.path());
        LogWriter::default().open(&path).expect("빈 파일 열기");
        assert!(path.exists());
        assert!(!export(dir.path(), &dest).expect("빈 파일만"));
        assert!(!dest.exists(), "빈 로그만 있으면 파일을 만들지 않음");

        std::fs::write(&path, "new\n").expect("지금 파일");
        assert!(export(dir.path(), &dest).expect("지금 파일만"));
        assert_eq!(std::fs::read_to_string(&dest).expect("결과"), "new\n");

        std::fs::write(rotated(&path), "old\n").expect("앞 파일");
        let err = export(dir.path(), &dest).expect_err("이미 있는 파일");
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&dest).expect("그대로"), "new\n");

        let both = dir.path().join("both.log");
        assert!(export(dir.path(), &both).expect("둘 다"));
        assert_eq!(std::fs::read_to_string(&both).expect("결과"), "old\nnew\n");
    }
}
