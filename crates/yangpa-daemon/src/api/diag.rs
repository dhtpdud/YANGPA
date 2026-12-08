//! `diag.*`: 지표·휘발성 누출 검사·로그 내보내기.
//!
//! 담당: B2(진단). 실제 일은 `crate::diag`·`crate::logfile`이 합니다.

use std::path::PathBuf;
use std::sync::Arc;

use yangpa_core::Timestamp;
use yangpa_rpc::RpcError;
use yangpa_rpc::api::m;

use super::{CallCtx, P, R};
use crate::node::Node;
use crate::{diag, logfile};

pub(crate) async fn metrics(
    node: &Arc<Node>,
    _ctx: &CallCtx,
    _p: P<m::DiagMetricsGet>,
) -> R<m::DiagMetricsGet> {
    Ok(diag::metrics(node))
}

pub(crate) async fn leakcheck(
    node: &Arc<Node>,
    _ctx: &CallCtx,
    p: P<m::DiagLeakcheck>,
) -> R<m::DiagLeakcheck> {
    diag::leakcheck(node, p.marker).await
}

/// 기본 로그 파일을 고른 경로에 씁니다. 경로 규칙과 오류 문구는 `blob.save`와 같습니다(절대 경로, 덮어쓰지 않음).
pub(crate) async fn log_export(
    node: &Arc<Node>,
    _ctx: &CallCtx,
    p: P<m::DiagLogExport>,
) -> R<m::DiagLogExport> {
    let dest = PathBuf::from(p.path);
    if !dest.is_absolute() {
        return Err(RpcError::invalid_input("저장 경로는 절대 경로여야 합니다"));
    }
    let dir = node.cfg.data_dir.clone();
    let wrote = tokio::task::spawn_blocking(move || logfile::export(&dir, &dest))
        .await
        .map_err(|_| RpcError::internal("저장 작업이 멈췄습니다"))?
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => {
                RpcError::conflict("이미 있는 파일은 덮어쓰지 않습니다")
            }
            _ => RpcError::invalid_input("저장할 파일을 만들 수 없습니다"),
        })?;
    if !wrote {
        return Err(RpcError::not_found("남은 로그가 없습니다"));
    }
    Ok(super::empty())
}

/// 자세한 로그를 켜고 끕니다. 켜면 [`logfile::VERBOSE_FOR`] 뒤에 저절로 끕니다(다시 시작해도 꺼짐).
pub(crate) async fn log_verbose(
    _node: &Arc<Node>,
    _ctx: &CallCtx,
    p: P<m::DiagLogVerbose>,
) -> R<m::DiagLogVerbose> {
    let until = logfile::LEVEL
        .set(p.on, Timestamp::now())
        .map_err(|_| RpcError::invalid_input("이 실행에서는 로그 수준을 바꿀 수 없습니다"))?;
    if let Some(until) = until {
        tokio::spawn(async move {
            tokio::time::sleep(logfile::VERBOSE_FOR).await;
            logfile::LEVEL.expire(until);
        });
    }
    Ok(super::empty())
}
