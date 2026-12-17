//! 크루 문(protocol.md "크루 문"): 초대 링크를 만든 기기가 꺼져 있어도 온라인인 멤버 기기가 가입을 받아 줍니다.
//!
//! - 문 시드는 크루 상태(`CrewDoorSet`)에만 있고, 링크에는 문 공개키와 링크 비밀만 들어갑니다(`DoorLink`). 그래서
//!   크루가 커져도 링크 길이는 그대로입니다.
//! - 멤버 기기마다 문의 칸 하나를 onion으로 띄웁니다(설정 `net.crew_door`, 기본 켬). 칸은 사용자 ID로 흩고 같은 사용자의
//!   기기는 기기 목록 순서로 이웃 칸을 씁니다. Tor 디렉터리는 한 주소에 마지막으로 올린 설명서만 두므로 칸을 나눕니다.
//! - 문은 봉인된 초대 링크만 내주고(`Get`), 가입 요청(`Redeem`)은 libp2p로 온 초대 가입과 같은 검사
//!   ([`crews::accept_invite`])를 거칩니다. 멤버는 토큰을 보지 못해 남의 초대로 사람을 들이지 못합니다. 문 연결에는
//!   기기의 libp2p 신원을 쓰지 않고, 받아 준 기기의 연락처는 가입을 받은 뒤에만 알려 줍니다.
//! - 문 시드·칸 키·링크 비밀은 로그에 남기지 않습니다.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use futures::StreamExt;
use futures::stream::FuturesUnordered;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Notify, Semaphore, mpsc};
use tokio::task::{AbortHandle, JoinSet};
use tracing::{debug, warn};
use yangpa_core::body::{EventBody, Secret32};
use yangpa_core::event::SignedEvent;
use yangpa_core::ids::{DeviceId, SpaceId, StateKeyId, UserId};
use yangpa_core::links::{ContactInfo, DoorLink, MAX_LINK_CHARS};
use yangpa_core::model::{SpaceKind, SpaceState};
use yangpa_core::time::Timestamp;
use yangpa_core::wire::{DoorRequest, DoorResponse, InviteRedeem, MAX_WIRE_MESSAGE, WireErrorCode};
use yangpa_crypto::door as keys;
use yangpa_net::{TorIsolation, read_frame, write_frame};

use crate::author::{self, KeyChoice};
use crate::crews;
use crate::error::{Error, Result};
use crate::node::Node;

/// 이 기기가 크루 문을 띄울지(기본 켬).
pub(crate) const SETTING: &str = "net.crew_door";
/// 추방·밴으로 바뀐 옛 문 기록(`door.past.<크루>`, [`remember_past`]).
const PAST_PREFIX: &str = "door.past.";
/// 문 onion의 가상 포트.
const DOOR_PORT: u16 = 443;
/// 문 onion 이름 앞머리(Arti 키 저장소의 서비스 이름).
const NICK_PREFIX: &str = "door-";
/// 요청 한 개의 크기 한도(가입 요청에는 기기 목록·프로필이 실림).
const MAX_REQUEST: usize = 1024 * 1024;
/// 스트림 하나에서 받는 요청 수(`Get` 뒤 `Redeem`, 여유 하나).
const MAX_REQUESTS: usize = 3;
/// 스트림 하나를 붙잡아 두는 시간.
const STREAM_DEADLINE: Duration = Duration::from_secs(120);
/// 이 기기가 한꺼번에 처리하는 문 스트림 수(모든 칸 합).
const MAX_STREAMS: usize = 16;
/// 칸 하나에서 받아 두는 스트림 수.
const SLOT_QUEUE: usize = 8;
/// 상태가 바뀌었다는 알림 없이도 다시 맞추는 간격.
const RECONCILE_EVERY: Duration = Duration::from_secs(60);
/// 노드를 띄운 뒤 첫 문을 띄우기까지(기기 onion이 먼저 뜨게).
const FIRST_DELAY: Duration = Duration::from_secs(20);
/// 한 번에 여러 칸을 띄울 때 사이 간격(회로·설명서 올리기가 몰리지 않게).
const STAGGER: Duration = Duration::from_secs(10);
/// 받는 쪽: 모르는 봉인을 찾을 때 기다리는 시간과 확인 간격(멤버 사이 전파는 대개 몇 초 안).
const SEAL_WAIT: Duration = Duration::from_secs(10);
const SEAL_POLL: Duration = Duration::from_millis(250);
/// 모르는 봉인을 함께 기다리는 요청 수. 나머지는 바로 거절해, 문 주소만 아는 사람이 스트림을 붙잡아 두지 못하게.
const SEAL_WAITERS: usize = 2;
/// 활성 기기가 이보다 많은 크루는 기기마다 정해진 확률로만 지금 문을 띄워 칸마다 32대 꼴로 둡니다(수만 대가 칸
/// 8개의 설명서를 서로 덮어쓰며 HSDir에 몰리지 않게).
const MAX_HOSTS: usize = 32 * keys::DOOR_SLOTS as usize;
/// 한 기기가 띄우는 지금 문 수. 넘으면 기기가 적은 크루부터 띄웁니다(큰 크루는 띄울 다른 기기가 많음).
const MAX_DOORS: usize = 16;
/// 가입자: 문을 여는 전체 시간. 답이 없는 칸은 이 안에서 다시 두드립니다.
const DIAL_LIMIT: Duration = Duration::from_secs(150);
/// 가입자: 답이 없는 칸을 다시 두드리는 간격(처음과 최대. 0·15·45·75·105초에 두드림). 실제 Tor에서 닿는 칸은 대개
/// 7~25초에 답해, 보통은 한두 번 두드려 끝납니다.
const KNOCK_FIRST: Duration = Duration::from_secs(15);
const KNOCK_MAX: Duration = Duration::from_secs(30);
/// 시험용 이음(`door_loopback`)의 전체 시간과 간격(처음, 최대). 답이 곧바로 나므로 짧게 둡니다.
const LOOPBACK_PACE: (Duration, Duration, Duration) = (
    Duration::from_secs(30),
    Duration::from_millis(50),
    Duration::from_millis(500),
);
/// 가입자: 가입 요청의 답(받아 준 기기가 키 갱신을 낸 뒤 묶음을 줌).
const REDEEM_LIMIT: Duration = Duration::from_secs(120);
/// 추방·밴 뒤 문을 바꾸기 전에 그 사람을 뺀 크루 키 갱신을 기다리는 시간과 확인 간격.
const ROTATE_WAIT: Duration = Duration::from_secs(60 * 60);
const ROTATE_POLL: Duration = Duration::from_secs(5);

/// 문 스트림(실제는 Tor, 시험은 같은 프로세스 안의 이음).
pub(crate) trait DoorIo: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> DoorIo for T {}
type DoorStream = Box<dyn DoorIo>;

pub(crate) struct DoorState {
    kick: Notify,
    /// 지금 띄운 칸 수(진단·시험용).
    hosting: std::sync::atomic::AtomicUsize,
    seal_waiters: Semaphore,
}

impl Default for DoorState {
    fn default() -> Self {
        Self {
            kick: Notify::new(),
            hosting: Default::default(),
            seal_waiters: Semaphore::new(SEAL_WAITERS),
        }
    }
}

/// 지금 띄운 문 칸 수.
pub(crate) fn hosting(node: &Node) -> usize {
    node.door.hosting.load(std::sync::atomic::Ordering::Relaxed)
}

/// 문 호스팅을 다시 맞추게 합니다(크루 상태·설정이 바뀜).
pub(crate) fn kick(node: &Node) {
    node.door.kick.notify_one();
}

pub(crate) fn enabled(node: &Node) -> bool {
    match node.store.get_setting::<bool>(SETTING) {
        Ok(v) => v.unwrap_or(true),
        Err(e) => {
            warn!(error = %e, "크루 문 설정을 읽지 못함");
            true
        }
    }
}

pub(crate) fn set_enabled(node: &Node, on: bool) -> Result<()> {
    node.store.put_setting(SETTING, &on)?;
    kick(node);
    Ok(())
}

/// 이 노드가 문을 띄우고 열 수 있는지(Tor 스웜, 시험이면 같은 프로세스 이음). 못 하면 초대는 예전 짧은 링크를 씁니다.
pub(crate) fn available(node: &Node) -> bool {
    node.cfg.door_loopback || node.net.tor_share().is_some()
}

// ───────────── 호스팅 ─────────────

pub(crate) fn start(node: &Arc<Node>) {
    node.spawn_detached(|node| async move {
        if !node.cfg.door_loopback {
            tokio::time::sleep(FIRST_DELAY).await;
        }
        // 칸 작업은 이 작업이 가진 JoinSet 안에서 돌아, 노드를 내리면 함께 멈춥니다.
        let mut slots: JoinSet<()> = JoinSet::new();
        let mut running: HashMap<String, AbortHandle> = HashMap::new();
        let streams = Arc::new(Semaphore::new(MAX_STREAMS));
        loop {
            reconcile(&node, &mut slots, &mut running, &streams);
            tokio::select! {
                _ = node.door.kick.notified() => {}
                _ = tokio::time::sleep(RECONCILE_EVERY) => {}
                Some(_) = slots.join_next(), if !slots.is_empty() => {}
            }
        }
    });
}

/// 띄울 칸 하나.
struct Want {
    space: SpaceId,
    seed: Secret32,
    slot: u8,
}

fn nickname(slot_public: &[u8; 32]) -> String {
    let tail: String = slot_public[..10]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("{NICK_PREFIX}{tail}")
}

/// 이 기기의 칸: 사용자 ID로 흩은 자리에서 기기 목록 순서만큼 옮깁니다(같은 사용자의 기기끼리 겹치지 않게).
fn my_slot(state: &SpaceState, door: &[u8; 32], user: &UserId, device: &DeviceId) -> u8 {
    let mut h = blake3::Hasher::new_derive_key("yangpa door host slot v1");
    h.update(door);
    h.update(&user.0);
    let base = usize::from(h.finalize().as_bytes()[0]);
    let idx = state
        .devices
        .get(user)
        .and_then(|l| l.active().position(|d| d.device == *device))
        .unwrap_or(0);
    ((base + idx) % usize::from(keys::DOOR_SLOTS)) as u8
}

fn wanted(node: &Node) -> HashMap<String, Want> {
    let mut out = HashMap::new();
    if !available(node) || !enabled(node) {
        return out;
    }
    let Ok(me) = node.me() else { return out };
    let (user, device) = (me.user(), me.device_id());
    let mut add = |state: &SpaceState, space: SpaceId, seed: &Secret32, offsets: &[u8]| {
        let door = keys::door_public(&seed.0);
        let base = my_slot(state, &door, &user, &device);
        for off in offsets {
            let slot = (base + off) % keys::DOOR_SLOTS;
            if let Some(public) = keys::slot_public(&door, slot) {
                out.entry(nickname(&public)).or_insert(Want {
                    space,
                    seed: seed.clone(),
                    slot,
                });
            }
        }
    };
    let mut current = Vec::new();
    for space in node.space_ids() {
        let Some(state) = node.space_state(&space) else {
            continue;
        };
        if state.kind != SpaceKind::Crew || !state.is_member(&user) || state.disbanded {
            continue;
        }
        // 지금 문과, 추방·밴 전 링크가 아직 쓰는 옛 문(링크를 만든 기기가 꺼져 있어도 열리게). 둘 다 같은 확률·상한을 따릅니다.
        let active = state.active_devices().count();
        let pasts = live_pasts(node, &space, &state)
            .into_iter()
            .map(|s| (true, s));
        for (past, seed) in state.door.iter().map(|s| (false, s.clone())).chain(pasts) {
            if picked(&keys::door_public(&seed.0), &device, active) {
                current.push((past, active, space, seed, state.clone()));
            }
        }
        // 추방·밴으로 바뀌기 전 문으로 이 기기가 만든 링크는 이 기기가 그 문의 칸을 띄워 계속 열어 줍니다. 그 문은
        // 봉인을 다 받지 못한 채 쫓겨난 기기도 아직 띄울 수 있어(같은 칸이면 마지막 설명서가 이김) 떨어진 두 칸에 띄웁니다.
        for seed in crate::shortlink::door_seeds(node, &space) {
            if state.door.as_ref() != Some(&seed) {
                add(&state, space, &seed, &[0, keys::DOOR_SLOTS / 2]);
            }
        }
    }
    // 지금 문을 먼저(옛 문이 많아도 다른 크루의 지금 문을 밀어내지 않게), 그 안에서는 기기가 적은 크루부터.
    current.sort_by_key(|(past, active, ..)| (*past, *active));
    for (_, _, space, seed, state) in current.into_iter().take(MAX_DOORS) {
        add(&state, space, &seed, &[0]);
    }
    out
}

/// 바뀌기 전 문 하나와, 그 문이 지금이던 동안 봉인된 초대의 토큰 해시.
#[derive(Serialize, Deserialize)]
struct Past {
    seed: Secret32,
    tokens: Vec<[u8; 32]>,
}

fn past_key(space: &SpaceId) -> String {
    format!("{PAST_PREFIX}{space}")
}

fn pasts(node: &Node, space: &SpaceId) -> Vec<Past> {
    node.store
        .get_setting(&past_key(space))
        .ok()
        .flatten()
        .unwrap_or_default()
}

fn save_pasts(node: &Node, space: &SpaceId, list: &[Past]) {
    let r = if list.is_empty() {
        node.store.delete_setting(&past_key(space)).map(|_| ())
    } else {
        node.store.put_setting(&past_key(space), &list)
    };
    if let Err(e) = r {
        warn!(error = %e, "옛 크루 문 기록을 저장하지 못함");
    }
}

/// 봉인이 남아 있고 만료·횟수 소진 전인 초대인지.
fn live_token(state: &SpaceState, token: &[u8; 32], now: Timestamp) -> bool {
    state.invite_seals.iter().any(|s| s.token_hash == *token)
        && state
            .invites
            .iter()
            .any(|i| i.info.token_hash == *token && i.usable_at(now))
}

/// 문이 바뀐 상태를 적용한 직후(적용 잠금 안, 내가 멤버일 때). 바뀌기 전 시드와 그때 쓸 수 있던 봉인된 초대를 이 기기에
/// 기억해, 링크를 만든 기기가 꺼져 있어도 이 기기가 옛 문의 칸을 띄워 추방·밴 전 링크를 열어 줍니다. 앞서 기억한 옛 문의
/// 초대는 빼서 초대마다 그 초대를 봉인할 때의 문 하나에만 둡니다. 쫓겨난 사람은 옛 시드를 이미 알아 더 드러나는 것은 없습니다.
pub(crate) fn remember_past(node: &Node, space: &SpaceId, old: &SpaceState, new: &SpaceState) {
    let Some(seed) = old.door.as_ref().filter(|_| old.door != new.door) else {
        return;
    };
    let mut list = pasts(node, space);
    if list.iter().any(|p| p.seed == *seed) {
        return;
    }
    let taken: HashSet<[u8; 32]> = list.iter().flat_map(|p| p.tokens.iter().copied()).collect();
    let now = Timestamp::now();
    let tokens: Vec<[u8; 32]> = old
        .invite_seals
        .iter()
        .map(|s| s.token_hash)
        .filter(|t| !taken.contains(t) && live_token(old, t, now))
        .collect();
    if tokens.is_empty() {
        return;
    }
    list.push(Past {
        seed: seed.clone(),
        tokens,
    });
    save_pasts(node, space, &list);
}

/// 아직 쓸 수 있는 초대가 남은 옛 문 시드. 남은 초대가 없는 기록은 지웁니다.
fn live_pasts(node: &Node, space: &SpaceId, state: &SpaceState) -> Vec<Secret32> {
    let list = pasts(node, space);
    if list.is_empty() {
        return Vec::new();
    }
    let now = Timestamp::now();
    let n = list.len();
    let keep: Vec<Past> = list
        .into_iter()
        .filter(|p| p.tokens.iter().any(|t| live_token(state, t, now)))
        .collect();
    if keep.len() != n {
        save_pasts(node, space, &keep);
    }
    keep.into_iter().map(|p| p.seed).collect()
}

/// 지운 크루의 옛 문 기록을 지웁니다.
pub(crate) fn forget_space(node: &Node, space: &SpaceId) {
    save_pasts(node, space, &[]);
}

/// 큰 크루에서 이 기기가 지금 문을 띄울 차례인지. 문과 기기로 정해져 다시 맞출 때마다 바뀌지 않고, 크루 전체로는
/// 활성 기기 `active`대 가운데 `MAX_HOSTS`대 꼴이 됩니다.
fn picked(door: &[u8; 32], device: &DeviceId, active: usize) -> bool {
    if active <= MAX_HOSTS {
        return true;
    }
    let mut h = blake3::Hasher::new_derive_key("yangpa door host pick v1");
    h.update(door);
    h.update(&device.0);
    let mut x = [0u8; 8];
    x.copy_from_slice(&h.finalize().as_bytes()[..8]);
    // x / 2^64 < MAX_HOSTS / active
    (u128::from(u64::from_le_bytes(x)) * active as u128) < ((MAX_HOSTS as u128) << 64)
}

fn reconcile(
    node: &Arc<Node>,
    slots: &mut JoinSet<()>,
    running: &mut HashMap<String, AbortHandle>,
    streams: &Arc<Semaphore>,
) {
    let want = wanted(node);
    // 끝난 칸 작업은 띄울 목록에서 빠질 때까지 그대로 둡니다(곧바로 다시 띄워 헛돌지 않게. 칸 작업은 스스로 다시 시도함).
    running.retain(|nick, h| {
        let keep = want.contains_key(nick);
        if !keep {
            h.abort();
        }
        keep
    });
    // 내린 칸의 키는 다음 차례에 지웁니다(멈추는 서비스와 엇갈리지 않게 지금 띄운 것과 띄울 것은 남김).
    let keep: HashSet<String> = running.keys().chain(want.keys()).cloned().collect();
    if !node.cfg.door_loopback {
        node.net.forget_doors_except(&keep);
    }
    let mut delay = Duration::ZERO;
    for (nick, w) in want {
        if running.contains_key(&nick) {
            continue;
        }
        let node2 = node.clone();
        let streams = streams.clone();
        let task = slots.spawn(host_slot(node2, nick.clone(), w, delay, streams));
        running.insert(nick, task);
        if !node.cfg.door_loopback {
            delay += STAGGER;
        }
    }
    node.door
        .hosting
        .store(running.len(), std::sync::atomic::Ordering::Relaxed);
}

async fn host_slot(
    node: Arc<Node>,
    nick: String,
    w: Want,
    delay: Duration,
    streams: Arc<Semaphore>,
) {
    tokio::time::sleep(delay).await;
    let door = keys::door_public(&w.seed.0);
    let (tx, mut rx) = mpsc::channel::<DoorStream>(SLOT_QUEUE);
    let _onion = if node.cfg.door_loopback {
        let Some(public) = keys::slot_public(&door, w.slot) else {
            return;
        };
        loopback::host(public, tx);
        None
    } else {
        let (ttx, mut trx) = mpsc::channel(SLOT_QUEUE);
        let secret = keys::slot_secret(&w.seed.0, w.slot);
        let Some(h) = node.net.host_door(nick, secret, DOOR_PORT, ttx) else {
            return;
        };
        tokio::spawn(async move {
            while let Some(st) = trx.recv().await {
                if tx.send(Box::new(st) as DoorStream).await.is_err() {
                    return;
                }
            }
        });
        Some(AbortOnDrop(h))
    };
    let mut serving = JoinSet::new();
    loop {
        tokio::select! {
            st = rx.recv() => {
                let Some(st) = st else { return };
                let Ok(permit) = streams.clone().try_acquire_owned() else {
                    // 바쁠 때는 스트림을 닫습니다(가입자는 다른 칸이나 다시 시도로 넘어감).
                    continue;
                };
                let node = node.clone();
                serving.spawn(async move {
                    let _ = tokio::time::timeout(STREAM_DEADLINE, serve(&node, w.space, door, st)).await;
                    drop(permit);
                });
            }
            Some(_) = serving.join_next(), if !serving.is_empty() => {}
        }
    }
}

struct AbortOnDrop(AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn serve(node: &Arc<Node>, space: SpaceId, door: [u8; 32], mut io: DoorStream) {
    for _ in 0..MAX_REQUESTS {
        let req = match read_frame::<_, DoorRequest>(&mut io, MAX_REQUEST).await {
            Ok(r) => r,
            Err(_) => return,
        };
        let resp = answer(node, &space, &door, req).await;
        let done = matches!(resp, DoorResponse::Accepted { .. });
        if write_frame(&mut io, &resp, MAX_WIRE_MESSAGE).await.is_err() || done {
            return;
        }
    }
}

fn refuse(code: WireErrorCode, message: &str) -> DoorResponse {
    DoorResponse::Error {
        code,
        message: message.into(),
    }
}

async fn answer(
    node: &Arc<Node>,
    space: &SpaceId,
    door: &[u8; 32],
    req: DoorRequest,
) -> DoorResponse {
    match req {
        DoorRequest::Get { lookup } => {
            let seal = || {
                node.space_state(space).map(|st| {
                    st.invite_seals
                        .iter()
                        .find(|s| s.lookup == lookup)
                        .map(|s| s.sealed.clone())
                })
            };
            match seal() {
                None => return refuse(WireErrorCode::NotFound, "모르는 공간"),
                Some(Some(s)) => return DoorResponse::Sealed(s),
                Some(None) => {}
            }
            // 같은 칸을 띄운 다른 멤버가 방금 만든 링크면 봉인이 아직 오는 중일 수 있어 잠깐 기다립니다.
            let Ok(_waiting) = node.door.seal_waiters.try_acquire() else {
                return refuse(WireErrorCode::InvalidToken, "쓸 수 없는 링크");
            };
            let deadline = tokio::time::Instant::now() + SEAL_WAIT;
            while tokio::time::Instant::now() < deadline {
                tokio::time::sleep(SEAL_POLL).await;
                if let Some(Some(s)) = seal() {
                    return DoorResponse::Sealed(s);
                }
            }
            refuse(WireErrorCode::InvalidToken, "쓸 수 없는 링크")
        }
        DoorRequest::Redeem { peer, redeem } => {
            // 들어온 문의 크루만 받습니다(한 기기가 여러 크루의 문을 띄워도 다른 크루로 새지 않게).
            if redeem.space != *space {
                return refuse(WireErrorCode::BadRequest, "다른 크루의 문");
            }
            if redeem
                .auth
                .verify(&peer, door, crews::MAX_AUTH_SKEW_MS)
                .is_err()
            {
                return refuse(WireErrorCode::Unauthenticated, "인증이 올바르지 않음");
            }
            match crews::accept_invite(node, &redeem, None).await {
                Ok(events) => DoorResponse::Accepted {
                    space: *space,
                    events,
                    host: crews::my_contact(node).await,
                },
                Err((code, message)) => refuse(code, message),
            }
        }
    }
}

// ───────────── 추방·밴 뒤 문 바꾸기 ─────────────

/// 지금 상태 키(추방·밴을 내기 전에 잡아 [`rotate_after_removal`]에 넘김).
pub(crate) fn state_key_now(node: &Node, space: &SpaceId) -> Option<StateKeyId> {
    crate::keys::current_state_key(node, space)
        .ok()
        .flatten()
        .map(|(id, _)| id)
}

/// 내가 추방·밴한 뒤 크루 문을 바꿉니다. 쫓겨난 사람이 가진 상태 키(`before`)로 새 시드를 암호화하면 소용없으므로, 그
/// 사람을 뺀 크루 키 갱신이 적용돼 지금 상태 키가 바뀌고 남은 제거가 없을 때 냅니다. 바뀌기 전 문으로 만든 링크는
/// 만든 기기(`shortlink::door_seeds`)와 교체를 받은 멤버 기기([`remember_past`])가 옛 문의 칸을 띄워 계속 열어 줍니다.
pub(crate) fn rotate_after_removal(node: &Arc<Node>, space: SpaceId, before: Option<StateKeyId>) {
    let Some(before) = before else { return };
    if node.space_state(&space).is_none_or(|s| s.door.is_none()) {
        return;
    }
    node.spawn_detached(move |node| async move {
        let start = tokio::time::Instant::now();
        loop {
            tokio::time::sleep(ROTATE_POLL).await;
            let moved = state_key_now(&node, &space).is_some_and(|k| k != before);
            if moved && !crate::keygroup::crew_removal_pending(&node, &space) {
                break;
            }
            if start.elapsed() > ROTATE_WAIT {
                // 옛 키로 바꾸면 쫓겨난 사람도 새 시드를 읽으므로 바꾸지 않습니다.
                warn!(space = %space.short(), "제거를 반영한 크루 키 갱신이 없어 크루 문을 바꾸지 못함");
                return;
            }
        }
        let Some(state) = node.space_state(&space) else {
            return;
        };
        let Some(cur) = &state.door else { return };
        let body = EventBody::CrewDoorSet {
            prev: Some(cur.door_id()),
            seed: Secret32::random(),
        };
        if let Err(e) = author::publish(&node, space, None, &body, KeyChoice::State).await {
            // 다른 관리자가 먼저 바꿨으면(이전 문 확인으로 거부) 그 문을 씁니다.
            debug!(error = %e, "크루 문을 바꾸지 못함");
        }
    });
}

// ───────────── 가입하는 쪽 ─────────────

/// 문에서 받은 긴 링크와, 이어서 가입 요청을 보낼 스트림.
pub(crate) struct Opened {
    pub(crate) long: String,
    io: DoorStream,
}

/// 문 링크의 칸을 모두 한꺼번에 두드려 봉인된 긴 링크를 받아 엽니다(`yangpa://invite/…`). 어느 칸에도 닿지 못했으면
/// `Error::Network`, 닿은 칸이 모두 모르는 링크라 했으면 만료·폐기 오류입니다.
///
/// 답이 없는 칸은 전체 시간 안에서 간격을 늘려 가며 다시 두드립니다. 켜진 기기가 띄운 칸도 한 번에 안 닿을 때가 많습니다:
/// 한 칸을 여러 기기가 띄우면 Tor 디렉터리마다 마지막에 올린 설명서만 남는데, 그 가운데 꺼졌거나 다시 켜진 기기의 옛
/// 설명서(소개 지점이 사라짐)를 받은 두드림은 30~50초 뒤에 실패합니다(2026-12-17 신고·실측: 켜진 기기의 칸이 여섯 번에
/// 세 번 실패해, 한 번씩만 두드리던 가입이 실패함). 두드림마다 새 회로로 설명서를 새로 받으므로 다시 두드리면 다른
/// 디렉터리의 설명서를 받습니다.
pub(crate) async fn open(node: &Arc<Node>, link: &DoorLink) -> Result<Opened> {
    if !available(node) {
        return Err(Error::Network("Tor 없이 크루 문에 닿을 수 없음".into()));
    }
    let lookup = keys::invite_lookup(&link.secret);
    let (limit, first, longest) = if node.cfg.door_loopback {
        LOOPBACK_PACE
    } else {
        (DIAL_LIMIT, KNOCK_FIRST, KNOCK_MAX)
    };
    let deadline = tokio::time::Instant::now() + limit;
    // 다음 두드림까지 잠든 칸. 깨면 칸과 잔 시간을 냅니다.
    let nap = |public: [u8; 32], pause: Duration| async move {
        tokio::time::sleep(pause).await;
        (public, pause)
    };
    let mut tries = FuturesUnordered::new();
    let mut naps = FuturesUnordered::new();
    for slot in 0..keys::DOOR_SLOTS {
        let public = keys::slot_public(&link.door, slot)
            .ok_or_else(|| Error::invalid("링크의 문 주소가 잘못됨"))?;
        tries.push(ask(node, public, lookup, deadline));
        naps.push(nap(public, first));
    }
    let mut refused = false;
    // 기본 로그에 남길 진단: 닿지 못한 횟수와 까닭들(종류만 담긴 문구라 몇 가지뿐).
    let (mut missed, mut whys) = (0u32, Vec::<String>::new());
    loop {
        tokio::select! {
            Some(r) = tries.next() => match r {
                Ok((io, sealed)) => {
                    let long = keys::open_invite(&link.secret, &sealed)
                        .map_err(|_| Error::invalid("문이 준 링크를 열 수 없습니다"))?;
                    if long.len() > MAX_LINK_CHARS || !long.starts_with("yangpa://invite/") {
                        return Err(Error::invalid("문이 준 링크를 열 수 없습니다"));
                    }
                    return Ok(Opened { long, io });
                }
                // 막 만든 링크는 아직 봉인을 받지 못한 멤버도 있어 다른 칸을 마저 기다립니다.
                Err(Error::InvalidInput(_)) => refused = true,
                Err(e) => {
                    debug!(error = %e, "크루 문 칸에 닿지 못함");
                    missed += 1;
                    let why = e.to_string();
                    if !whys.contains(&why) {
                        whys.push(why);
                    }
                }
            },
            // 앞선 두드림이 끝나기를 기다리지 않습니다(옛 설명서를 받은 두드림은 오래 뒤에야 실패함). 켜진 멤버 기기가
            // 모르는 링크라 했으면 더 두드리지 않습니다(만료·폐기된 링크는 다시 물어도 같음).
            Some((public, pause)) = naps.next(), if !refused => {
                tries.push(ask(node, public, lookup, deadline));
                let next = (pause * 2).min(longest);
                // 답을 받을 시간(첫 간격)이 남을 때만 다음 두드림을 잡습니다.
                if tokio::time::Instant::now() + next + first < deadline {
                    naps.push(nap(public, next));
                }
            }
            else => break,
        }
    }
    if refused {
        Err(Error::invalid("링크가 만료됐거나 폐기됐습니다"))
    } else {
        Err(Error::Network(format!(
            "크루 문에 닿지 못함({missed}번: {})",
            whys.join(", ")
        )))
    }
}

/// 칸 하나에 한 번 묻습니다.
async fn ask(
    node: &Arc<Node>,
    public: [u8; 32],
    lookup: [u8; 16],
    deadline: tokio::time::Instant,
) -> Result<(DoorStream, Vec<u8>)> {
    let fut = async {
        let mut io = connect(node, public).await?;
        write_frame(&mut io, &DoorRequest::Get { lookup }, MAX_REQUEST)
            .await
            .map_err(|e| Error::Network(e.to_string()))?;
        let resp = read_frame::<_, DoorResponse>(&mut io, MAX_WIRE_MESSAGE)
            .await
            .map_err(|e| Error::Network(e.to_string()))?;
        match resp {
            DoorResponse::Sealed(b) => Ok((io, b)),
            DoorResponse::Error {
                code: WireErrorCode::InvalidToken | WireErrorCode::Expired,
                ..
            } => Err(Error::invalid("모르는 링크")),
            _ => Err(Error::Network("문이 답하지 않음".into())),
        }
    };
    tokio::time::timeout_at(deadline, fut)
        .await
        .map_err(|_| Error::Network("문 시간 초과".into()))?
}

async fn connect(node: &Arc<Node>, public: [u8; 32]) -> Result<DoorStream> {
    if node.cfg.door_loopback {
        // 방금 놓은 문은 칸 작업이 아직 등록 전일 수 있습니다(다시 두드릴 때 닿음. Tor라면 onion이 뜨기를 기다리는 셈).
        return loopback::connect(public).ok_or_else(|| Error::Network("문이 꺼져 있음".into()));
    }
    let host = yangpa_net::addr::onion_host(public)
        .ok_or_else(|| Error::invalid("문 주소를 만들 수 없음"))?;
    // 칸마다 새 회로: 한 칸이 막혀도 다른 칸이 같은 회로를 기다리지 않고, 출구·HSDir이 칸들을 묶어 보지 못하게.
    let st = node
        .net
        .tor_connect(&host, DOOR_PORT, TorIsolation::new())
        .await?;
    Ok(Box::new(st))
}

/// 문에서 연 스트림으로 가입을 요청합니다. 받아 준 기기의 이벤트 묶음과 연락처를 돌려줍니다.
pub(crate) async fn redeem(
    node: &Arc<Node>,
    mut opened: Opened,
    door: &[u8; 32],
    make: impl FnOnce(&[u8], &[u8]) -> Result<InviteRedeem>,
) -> Result<(Vec<SignedEvent>, ContactInfo)> {
    let peer = node.peer_id().to_bytes();
    let redeem = make(&peer, door)?;
    let space = redeem.space;
    let req = DoorRequest::Redeem {
        peer,
        redeem: Box::new(redeem),
    };
    let io = &mut opened.io;
    let fut = async {
        write_frame(io, &req, MAX_REQUEST)
            .await
            .map_err(|e| Error::Network(e.to_string()))?;
        read_frame::<_, DoorResponse>(io, MAX_WIRE_MESSAGE)
            .await
            .map_err(|e| Error::Network(e.to_string()))
    };
    let resp = tokio::time::timeout(REDEEM_LIMIT, fut)
        .await
        .map_err(|_| Error::Network("문 시간 초과".into()))??;
    match resp {
        DoorResponse::Accepted {
            space: s,
            events,
            host,
        } if s == space => Ok((events, host)),
        DoorResponse::Error { code, message } => Err(crews::redeem_error(code, &message)),
        _ => Err(Error::internal("예상하지 못한 응답")),
    }
}

/// 문 링크인지 보고 열 칸 공개키를 돌려줍니다(시험이 쓰는 칸 주소 계산 확인용).
#[cfg(test)]
fn slots_of(door: &[u8; 32]) -> Vec<[u8; 32]> {
    (0..keys::DOOR_SLOTS)
        .filter_map(|s| keys::slot_public(door, s))
        .collect()
}

/// 같은 프로세스 문에서 이 문 링크의 칸 가운데 받는 쪽이 살아 있는 것이 있는지(시험용).
pub(crate) fn loopback_reachable(url: &str) -> bool {
    yangpa_core::links::InviteLink::parse_door(url).is_some_and(|l| {
        (0..keys::DOOR_SLOTS)
            .filter_map(|s| keys::slot_public(&l.door, s))
            .any(loopback::live)
    })
}

/// 시험용 같은 프로세스 안의 문(`NodeConfig::door_loopback`). 칸 공개키마다 받는 쪽을 두고, 노드를 내리면 받는 쪽이
/// 닫혀 그 칸은 곧바로 닿지 않습니다.
mod loopback {
    use super::*;

    type Registry = Mutex<HashMap<[u8; 32], Vec<mpsc::Sender<DoorStream>>>>;
    static REGISTRY: LazyLock<Registry> = LazyLock::new(Default::default);

    pub(super) fn host(public: [u8; 32], tx: mpsc::Sender<DoorStream>) {
        let mut g = REGISTRY.lock();
        let list = g.entry(public).or_default();
        list.retain(|t| !t.is_closed());
        list.push(tx);
    }

    pub(super) fn live(public: [u8; 32]) -> bool {
        REGISTRY
            .lock()
            .get(&public)
            .is_some_and(|l| l.iter().any(|t| !t.is_closed()))
    }

    pub(super) fn connect(public: [u8; 32]) -> Option<DoorStream> {
        let tx = {
            let mut g = REGISTRY.lock();
            let list = g.get_mut(&public)?;
            list.retain(|t| !t.is_closed());
            list.last()?.clone()
        };
        let (a, b) = tokio::io::duplex(64 * 1024);
        tx.try_send(Box::new(b)).ok()?;
        Some(Box::new(a))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_are_spread_and_stable() {
        let door = keys::door_public(&[5; 32]);
        let all = slots_of(&door);
        assert_eq!(all.len(), usize::from(keys::DOOR_SLOTS));
        let names: HashSet<String> = all.iter().map(nickname).collect();
        assert_eq!(names.len(), all.len(), "칸마다 다른 이름");
        assert!(names.iter().all(|n| n.starts_with(NICK_PREFIX)));
    }

    #[test]
    fn big_crews_pick_about_max_hosts() {
        let door = keys::door_public(&[7; 32]);
        let dev = |i: u32| {
            let mut d = [0u8; 32];
            d[..4].copy_from_slice(&i.to_le_bytes());
            DeviceId(d)
        };
        // 작은 크루는 모두 띄웁니다.
        assert!((0..MAX_HOSTS as u32).all(|i| picked(&door, &dev(i), MAX_HOSTS)));
        // 큰 크루는 MAX_HOSTS대 꼴만(±25%).
        let active = 20_000usize;
        let n = (0..active as u32)
            .filter(|&i| picked(&door, &dev(i), active))
            .count();
        assert!(
            n > MAX_HOSTS * 3 / 4 && n < MAX_HOSTS * 5 / 4,
            "{n}대가 뽑힘"
        );
        // 같은 기기는 늘 같은 답.
        assert_eq!(
            picked(&door, &dev(3), active),
            picked(&door, &dev(3), active)
        );
    }
}
