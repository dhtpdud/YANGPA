//! `invite.*`: 초대 링크 만들기·목록·다시 복사·폐기·참가.
//!
//! 사람에게는 짧은 링크를 주고(`shortlink`), 그 링크가 가리키는 긴 링크는 만든 기기에만 둡니다. 긴 링크에는 공간 ID, 시작 이벤트(가입자가 고정), 토큰, 만료·사용 횟수, 이 노드에 닿는 방법(PeerId·릴레이 경유 주소,
//! 자기 IP 없음)만 들어갑니다. 크루 이름 힌트는 넣지 않습니다(링크가 새도 어느 크루인지 드러나지 않게).
//! 상태에는 토큰 원문 대신 해시(식별)와 토큰에서 만든 서명 키의 공개 키(가입 증명 확인)만 기록합니다. 가입자는
//! 토큰을 보내지 않고 그 키로 서명한 증명을 보내므로, 상태를 읽는 멤버도 남을 그 초대로 들이지 못합니다.

use std::sync::Arc;
use std::time::Duration;

use yangpa_core::body::{EventBody, InviteInfo, Secret32};
use yangpa_core::ids::{LinkToken, RoleId, SpaceId};
use yangpa_core::links::{DoorLink, InviteLink, SCHEME, invite_verify_key, token_hash};
use yangpa_core::model::{InviteSeal, MAX_INVITE_SEAL, Permissions};
use yangpa_core::time::Timestamp;
use yangpa_crypto::door;
use yangpa_rpc::RpcError;
use yangpa_rpc::api::serde_util::TokenHash;
use yangpa_rpc::api::{InviteJoinResult, InviteJoinStatus, InviteView, UrlResult, m};

use super::{CallCtx, P, R, empty, rpc};

/// 만료를 주지 않은 초대의 수명(링크가 새도 오래 쓰이지 않게). 더 길게 쓰려면 `expires_in_secs`를 줍니다.
const DEFAULT_INVITE_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
use crate::author::{self, KeyChoice};
use crate::error::Error;
use crate::node::Node;
use crate::{crews, friends, shortlink, spaces};

pub(crate) async fn create(
    node: &Arc<Node>,
    _ctx: &CallCtx,
    p: P<m::InviteCreate>,
) -> R<m::InviteCreate> {
    let (state, me) = rpc(crews::crew_state(node, &p.space))?;
    rpc(crews::need(&state, &me, Permissions::CREATE_INVITE))?;
    if p.max_uses == Some(0) {
        return Err(RpcError::invalid_input("max_uses는 1 이상이어야 합니다"));
    }
    if p.expires_in_secs == Some(0) {
        return Err(RpcError::invalid_input(
            "expires_in_secs는 1 이상이어야 합니다",
        ));
    }
    let mut roles: Vec<RoleId> = Vec::new();
    for r in &p.roles {
        if *r == RoleId::EVERYONE || !state.roles.contains_key(r) {
            return Err(RpcError::invalid_input("없는 역할입니다"));
        }
        if !roles.contains(r) {
            roles.push(*r);
        }
    }
    if !roles.is_empty() {
        // 가입 때 줄 역할은 지금 내가 줄 수 있는 것이어야 합니다(해소기 규칙과 같음).
        rpc(crews::need(&state, &me, Permissions::MANAGE_ROLES))?;
        let my_rank = state.rank_of(&me);
        if roles
            .iter()
            .any(|r| state.roles.get(r).is_some_and(|x| x.level() >= my_rank))
        {
            return Err(RpcError::forbidden(
                "자기보다 순위가 높거나 같은 역할은 초대에 넣을 수 없습니다",
            ));
        }
    }
    let ttl = p
        .expires_in_secs
        .map_or(DEFAULT_INVITE_TTL, Duration::from_secs);
    let expires_at = Some(Timestamp::now().saturating_add(ttl));
    let genesis = rpc(spaces::load_genesis(node, &p.space))?
        .ok_or_else(|| RpcError::conflict("이 공간의 시작 이벤트를 아직 모릅니다"))?;
    // 짧은 링크에는 onion이 있어야 하므로, Tor 부트스트랩 전에도 키에서 나오는 onion을 씁니다.
    let contact = friends::my_contact(node).await;
    let mut link = InviteLink::new(p.space, genesis, contact, expires_at, p.max_uses);
    // 지금 바탕 체크포인트를 고정해, 가입자가 받아 준 노드의 체크포인트 사슬을 그 고정에서 확인하게 합니다.
    link.checkpoint = crate::checkpoint::saved_base(node, &p.space).map(|b| b.pin);
    let long = link.to_url().map_err(|e| RpcError::from(Error::from(e)))?;
    let invite = InviteInfo {
        token_hash: token_hash(&link.token),
        verify_key: invite_verify_key(&link.token),
        expires_at,
        max_uses: p.max_uses,
        roles,
    };
    rpc(author::publish(
        node,
        p.space,
        None,
        &EventBody::InviteCreate { invite },
        KeyChoice::State,
    )
    .await)?;
    if let Some(url) = door_link(node, p.space, &long, &link.token, expires_at).await {
        return Ok(UrlResult { url });
    }
    let url = rpc(shortlink::save(
        node,
        &long,
        &link.contact,
        &link.token,
        Some(p.space),
        expires_at,
    ))?;
    Ok(UrlResult { url })
}

/// 크루 문으로 여는 링크를 만듭니다(protocol.md "크루 문"): 긴 링크를 링크에만 있는 비밀로 봉인해 상태에 싣고, 문
/// 공개키와 그 비밀만 링크에 담습니다. 이 기기가 문을 띄우거나 열 수 없거나 봉인을 싣지 못하면 `None`(예전 짧은 링크).
async fn door_link(
    node: &Arc<Node>,
    space: SpaceId,
    long: &str,
    token: &LinkToken,
    expires_at: Option<Timestamp>,
) -> Option<String> {
    if !crate::door::available(node) {
        return None;
    }
    let seed = ensure_door(node, space).await?;
    let mut secret = [0u8; door::INVITE_SECRET_LEN];
    secret.copy_from_slice(&Secret32::random().0[..door::INVITE_SECRET_LEN]);
    let sealed = door::seal_invite(&secret, &format!("{SCHEME}{}", shortlink::fragment(long)));
    if sealed.len() > MAX_INVITE_SEAL {
        return None;
    }
    let seal = InviteSeal {
        token_hash: token_hash(token),
        lookup: door::invite_lookup(&secret),
        sealed,
    };
    let body = EventBody::InviteSeal { seal };
    if let Err(e) = author::publish(node, space, None, &body, KeyChoice::State).await {
        tracing::debug!(error = %e, "봉인된 초대를 싣지 못해 짧은 링크를 줌");
        return None;
    }
    let url = DoorLink {
        door: door::door_public(&seed.0),
        secret,
    }
    .url();
    if let Err(e) = shortlink::save_door(node, long, url.clone(), token, space, expires_at, seed) {
        tracing::warn!(error = %e, "문 링크를 남기지 못해 짧은 링크를 줌");
        return None;
    }
    crate::door::kick(node);
    Some(url)
}

/// 크루 문 시드. 없으면 새로 놓고, 같은 때 다른 멤버가 먼저 놓았으면(내 것은 거부됨) 그 문을 씁니다.
async fn ensure_door(node: &Arc<Node>, space: SpaceId) -> Option<Secret32> {
    if let Some(d) = node.space_state(&space)?.door.clone() {
        return Some(d);
    }
    let body = EventBody::CrewDoorSet {
        prev: None,
        seed: Secret32::random(),
    };
    if let Err(e) = author::publish(node, space, None, &body, KeyChoice::State).await {
        tracing::debug!(error = %e, "크루 문을 놓지 못함");
    }
    node.space_state(&space)?.door.clone()
}

/// 이 기기에서 만든 초대 링크를 다시 돌려줍니다. 링크를 가지면 들어올 수 있으므로 목록(`Read`)에 싣지 않고 만들기와 같은
/// 범위로 따로 둡니다.
pub(crate) async fn url(node: &Arc<Node>, _ctx: &CallCtx, p: P<m::InviteUrl>) -> R<m::InviteUrl> {
    let (state, _) = rpc(crews::crew_state(node, &p.space))?;
    let url = state
        .invites
        .iter()
        .any(|i| i.info.token_hash == p.token_hash.0)
        .then(|| shortlink::url_of(node, &p.token_hash.0))
        .flatten()
        .ok_or_else(|| RpcError::not_found("없는 초대"))?;
    Ok(UrlResult { url })
}

pub(crate) async fn list(
    node: &Arc<Node>,
    _ctx: &CallCtx,
    p: P<m::InviteList>,
) -> R<m::InviteList> {
    let (state, me) = rpc(crews::crew_state(node, &p.space))?;
    // 초대를 만들 수 없는 멤버에게는 자기가 만든 초대만 보입니다.
    let all = state
        .base_permissions(&me)
        .contains(Permissions::CREATE_INVITE);
    let made = shortlink::made(node);
    Ok(state
        .invites
        .iter()
        .filter(|i| all || i.created_by == me)
        .map(|i| InviteView {
            token_hash: TokenHash(i.info.token_hash),
            expires_at: i.info.expires_at,
            max_uses: i.info.max_uses,
            uses: i.uses,
            roles: i.info.roles.clone(),
            created_by: i.created_by,
            copyable: made.contains(&i.info.token_hash)
                && i.info.max_uses.is_none_or(|max| i.uses < max),
        })
        .collect())
}

pub(crate) async fn revoke(
    node: &Arc<Node>,
    _ctx: &CallCtx,
    p: P<m::InviteRevoke>,
) -> R<m::InviteRevoke> {
    let (state, me) = rpc(crews::crew_state(node, &p.space))?;
    let inv = state
        .invites
        .iter()
        .find(|i| i.info.token_hash == p.token_hash.0)
        .ok_or_else(|| RpcError::not_found("없는 초대"))?;
    if inv.created_by != me {
        rpc(crews::need(&state, &me, Permissions::CREATE_INVITE))?;
    }
    rpc(author::publish(
        node,
        p.space,
        None,
        &EventBody::InviteRevoke {
            token_hash: p.token_hash.0,
        },
        KeyChoice::State,
    )
    .await)?;
    shortlink::forget(node, &p.token_hash.0);
    Ok(empty())
}

pub(crate) async fn join(
    node: &Arc<Node>,
    _ctx: &CallCtx,
    p: P<m::InviteJoin>,
) -> R<m::InviteJoin> {
    let door = InviteLink::parse_door(&p.url).is_some();
    let (space, joined) = crews::join(node, &p.url).await.map_err(|e| match e {
        // 문 링크는 크루 멤버 기기가 띄운 문 칸 가운데 하나에 닿으면 됩니다. 모두 꺼졌거나 링크가 막 만들어져
        // 아직 문을 띄운(봉인을 받은) 기기가 없는 때입니다.
        Error::Network(why) if door => {
            tracing::debug!(%why, "크루 문에 닿지 못함");
            RpcError::network(
                "크루에서 지금 켜져 있는 기기에 닿지 못했습니다. 크루 멤버의 기기가 하나라도 켜져 있어야 하고, 방금 만든 링크라면 몇 분 뒤 같은 링크로 다시 시도하세요",
            )
        }
        // 짧은 링크는 만든 기기만 열고 받아 줍니다. 그 기기가 꺼졌거나, 막 켜서 onion이 몇 분 동안 안 열리는 때입니다.
        Error::Network(why) => {
            tracing::debug!(%why, "초대 링크를 만든 기기에 닿지 못함");
            RpcError::network(
                "초대 링크를 만든 기기에 닿지 못했습니다. 그 기기가 켜져 있어야 하고, 방금 켰다면 몇 분 뒤 같은 링크로 다시 시도하세요",
            )
        }
        e => e.into(),
    })?;
    Ok(InviteJoinResult {
        space,
        status: if joined {
            InviteJoinStatus::Joined
        } else {
            InviteJoinStatus::Pending
        },
    })
}
