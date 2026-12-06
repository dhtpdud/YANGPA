//! 기본 로그 파일: 데이터 폴더의 `logs/yangpad.log`. 앱이 띄운 데몬(데스크톱)과 앱 안의 데몬(Android)은 표준 출력이
//! 어디에도 남지 않아, 오류를 나중에 볼 수 있게 경고 이상을 여기에 씁니다. 크기가 상한을 넘으면 `yangpad.log.1`로
//! 돌리고 새로 씁니다(둘을 합쳐 상한의 두 배까지). 사용자는 설정 › 진단의 로그 내보내기(`diag.log_export`)로 꺼냅니다.
//!
//! 로그에는 메시지 내용·키·주소를 남기지 않는다는 규칙은 그대로이고, 이 파일도 `diag.leakcheck`가 데이터 폴더와 함께
//! 훑습니다.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::Mutex;

/// 기본 로그 파일의 수준: 이 저장소의 크레이트만 경고 이상. 다른 라이브러리(libp2p·Arti 등)의 경고는 주소가 실릴 수
/// 있어 파일에 남기지 않습니다.
pub const DEFAULT_FILTER: &str = concat!(
    "off,yangpa_core=warn,yangpa_crypto=warn,yangpa_daemon=warn,yangpa_net=warn,",
    "yangpa_rpc=warn,yangpa_sfu=warn,yangpa_store=warn,yangpa_sync=warn,yangpa_zl=warn",
);

/// 파일 하나의 크기 상한.
pub const MAX_BYTES: u64 = 4 * 1024 * 1024;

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
    let sources: Vec<File> = [rotated(&path), path]
        .iter()
        .filter_map(|p| File::open(p).ok())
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
        assert!(!DEFAULT_FILTER.contains(char::is_whitespace));
        assert!(tracing_subscriber::EnvFilter::try_new(DEFAULT_FILTER).is_ok());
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

        let path = default_path(dir.path());
        std::fs::create_dir_all(path.parent().expect("logs")).expect("폴더");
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
