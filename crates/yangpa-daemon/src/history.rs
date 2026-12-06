//! 지난 기록 미루기(protocol.md "따라잡기").
//!
//! 새로 볼 수 있게 된 채널(역할을 받음·크루에 처음 들어옴)의 지난 기록은 바로 받지 않습니다. 그 채널에 처음 들어갈 때
//! (`channel.mark_read`·`message.list`) 최근 것부터 받습니다. 그때까지 따라잡기는 볼 수 있게 된 뒤의 글(경계 논리 시계
//! 이상)만 맞추므로 새 글과 알림은 그대로 옵니다. 큰 크루에 들어가자마자 모든 채널의 기록을 내려받지 않게 하려는 것입니다.

use std::collections::BTreeMap;
use std::sync::Arc;

use tracing::{debug, warn};
use yangpa_core::event::StreamId;
use yangpa_core::ids::{ChannelId, SpaceId};
use yangpa_rpc::api::Notification;

use crate::node::Node;

/// 공간마다 미룬 채널 → 경계 논리 시계(이보다 이른 이벤트는 들어갈 때 받음). 채널 ID와 숫자뿐입니다.
const PREFIX: &str = "history.later.";

/// 들어갈 때 차례로 물어볼 멤버 기기 수.
const BACKFILL_PEERS: usize = 3;

fn key(space: &SpaceId) -> String {
    format!("{PREFIX}{space}")
}

fn load(node: &Node, space: &SpaceId) -> BTreeMap<ChannelId, u64> {
    node.store
        .get_setting(&key(space))
        .ok()
        .flatten()
        .unwrap_or_default()
}

fn save(node: &Node, space: &SpaceId, later: &BTreeMap<ChannelId, u64>) {
    let r = if later.is_empty() {
        node.store.delete_setting(&key(space)).map(drop)
    } else {
        node.store.put_setting(&key(space), later)
    };
    if let Err(e) = r {
        warn!(error = %e, "지난 기록을 미룬 채널을 저장하지 못함");
    }
}

/// 이 채널 스트림의 따라잡기 경계. 미루지 않은 채널은 0.
pub(crate) fn floor(node: &Node, space: &SpaceId, channel: &ChannelId) -> u64 {
    load(node, space).get(channel).copied().unwrap_or(0)
}

/// 채널들의 지난 기록을 미룹니다(`crews::on_state_applied`). 경계는 지금 아는 공간 스트림의 끝입니다: 볼 수 있게 한 상태
/// 이벤트(역할 부여·가입)가 거기 있으므로, 그 뒤에 쓴 글의 논리 시계는 경계보다 큽니다.
pub(crate) fn defer(node: &Node, space: &SpaceId, channels: Vec<ChannelId>) {
    if channels.is_empty() {
        return;
    }
    // shortcut: 권한 변경을 아직 모르던 멤버가 그사이 쓴 글은 논리 시계가 경계보다 작을 수 있어, 들어가기 전에는 받지 않고
    // 알림도 없습니다. 불만이 나오면 경계를 볼 수 있게 한 상태 이벤트의 논리 시계로 좁힙니다.
    let floor = node
        .store
        .stream_max_lamport(space, StreamId::Space)
        .unwrap_or(0)
        .max(1);
    let mut later = load(node, space);
    for c in channels {
        later.insert(c, floor);
    }
    save(node, space, &later);
    debug!(space = %space.short(), n = later.len(), "지난 기록을 들어갈 때 받도록 미룸");
}

/// 공간을 지울 때.
pub(crate) fn forget(node: &Node, space: &SpaceId) {
    let _ = node.store.delete_setting(&key(space));
    node.sync.opened.lock().retain(|(s, _), _| s != space);
}

/// 들어가서 받은 지난 기록인지: 이번 실행에서 연 미룬 채널의 경계 아래 글(`NotifyView::history`). 받기가 실패해 다음 따라잡기가
/// 받아도 같습니다. 재시작 뒤에는 앱의 '온라인이 된 뒤 쓴 글만 알림'이 막습니다.
/// shortcut: 권한 변경을 늦게 안 작성자가 경계 뒤에 쓴 새 글도 논리 시계가 경계보다 작으면 조용합니다. 불만이 나오면 채널마다
/// 보이게 된 때의 머리를 적습니다.
pub(crate) fn is_old(node: &Node, space: &SpaceId, channel: &ChannelId, lamport: u64) -> bool {
    node.sync
        .opened
        .lock()
        .get(&(*space, *channel))
        .is_some_and(|f| lamport < *f)
}

/// 지난 기록을 받는 중인지(`ChannelView::history_syncing`).
pub(crate) fn syncing(node: &Node, space: &SpaceId, channel: &ChannelId) -> bool {
    node.sync.backfilling.lock().contains(&(*space, *channel))
}

/// 채널에 들어갔습니다. 미룬 채널이면 경계를 지우고 지난 기록을 받습니다. 아니면 아무것도 하지 않습니다(읽음 표시와 목록
/// 읽기마다 불림).
pub(crate) fn open(node: &Arc<Node>, space: &SpaceId, channel: &ChannelId) {
    {
        // 거의 동시에 온 두 호출이 둘 다 받기를 띄우지 않게 표 읽기·쓰기를 이 잠금 안에서 합니다.
        let mut busy = node.sync.backfilling.lock();
        let mut later = load(node, space);
        let Some(floor) = later.remove(channel) else {
            return;
        };
        save(node, space, &later);
        busy.insert((*space, *channel));
        node.sync.opened.lock().insert((*space, *channel), floor);
    }
    node.notify
        .publish(Notification::SpaceUpdated { space: *space });
    let (space, channel) = (*space, *channel);
    node.spawn_detached(move |node| async move {
        backfill(&node, space, channel).await;
        node.sync.backfilling.lock().remove(&(space, channel));
        node.notify.publish(Notification::SpaceUpdated { space });
    });
}

/// 연결된 멤버 기기에게 차례로 묻습니다. 아무도 없거나 모두 실패하면 경계를 지웠으므로 다음 따라잡기가 받습니다.
async fn backfill(node: &Arc<Node>, space: SpaceId, channel: ChannelId) {
    let (Some(state), Ok(me)) = (node.space_state(&space), node.me()) else {
        return;
    };
    let mut peers: Vec<_> = node
        .peers
        .authed_peers()
        .into_iter()
        .filter(|(_, u, d)| state.is_member(u) && state.device_belongs(u, d))
        .collect();
    // 내 다른 기기도 같이 미뤘을 수 있어 다른 멤버부터 묻습니다.
    peers.sort_by_key(|(_, u, _)| *u == me.user());
    for (peer, _, _) in peers.into_iter().take(BACKFILL_PEERS) {
        match crate::sync_service::backfill_channel(node, space, peer, channel).await {
            Ok(()) => return,
            Err(e) => debug!(space = %space.short(), error = %e, "지난 기록 받기 실패(다음 기기)"),
        }
    }
}
