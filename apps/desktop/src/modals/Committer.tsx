// 크루 설정 → 개요 → 멤버 관리자 기기(소유자만 바꿈). 멤버 관리자 기기는 멤버·기기·역할이 바뀔 때 키 그룹 갱신(KeyUpdate)을
// 내는 기기입니다(코드 이름 committer). 후보는 데몬(crew.committer_candidates)이 소유자·관리자, 그리고 소유자의 제안을 수락한
// 멤버의 활성 기기로 좁혀 주고, 바꾸기 전에 확인을 받습니다. 제안(crew.offer_committer)과 답(crew.answer_committer)도 여기서 합니다.

import { Crown, Server } from 'lucide-react';
import { useCallback, useEffect, useState } from 'react';
import { ErrorCode, type CommitterCandidate, type SpaceView } from '../api/types';
import { Spinner } from '../components/common';
import { t } from '../i18n';
import { displayName } from '../lib/misc';
import { useStore } from '../store/store';

/** 화면에 보일 기기 이름(이름이 없으면 ID 앞부분). */
export function deviceLabel(c: CommitterCandidate): string {
  return c.name.trim() || t('기기 {id}', { id: c.device.slice(0, 8) });
}

/** 내가 받은 제안에 답하기: 수락은 무엇을 맡는지 확인을 받고, 거절·그만두기는 바로 보냅니다. */
function useOfferAnswer(space: string) {
  const client = useStore((s) => s.client);
  const call = useStore((s) => s.call);
  const openModal = useStore((s) => s.openModal);
  const decline = (ok: string) => client && void call(client.call('crew.answer_committer', { space, accept: false }), { ok });
  const accept = () =>
    openModal({
      kind: 'confirm',
      title: t('멤버 관리자 기기 제안'),
      body: t(
        '수락하면 소유자가 이 계정의 기기를 이 크루의 멤버 관리자 기기로 고를 수 있습니다. 멤버 관리자 기기는 멤버·기기·역할이 바뀔 때 크루의 키를 새로 나눠 주는 기기라, 그 기기가 켜져 있는 동안에만 변경이 반영됩니다. 이 계정의 기기는 내가 볼 수 없는 채널을 포함해 이 크루의 모든 채널 키를 받습니다(채널은 지금처럼 권한대로만 보입니다). 크루 설정 → 개요에서 언제든 그만둘 수 있습니다.',
      ),
      confirmLabel: t('수락'),
      onConfirm: async () => {
        if (client) await call(client.call('crew.answer_committer', { space, accept: true }), { ok: t('제안을 수락했습니다') });
      },
    });
  return { accept, decline };
}

/** 사이드바 안내: 소유자가 나에게 멤버 관리자 기기를 제안했고 아직 답하지 않았습니다. */
export function CommitterOfferNote({ space }: { space: SpaceView }) {
  const me = useStore((s) => s.me);
  const { accept, decline } = useOfferAnswer(space.space);
  const mine = space.committer_offers?.find((o) => o.user === me);
  if (!mine || mine.accepted) return null;
  return (
    <div className="sb-note">
      {t('소유자가 이 크루의 멤버 관리자 기기를 맡아 달라고 제안했습니다')}
      <div className="row gap-s">
        <button type="button" className="btn small primary" onClick={accept}>
          {t('수락')}
        </button>
        <button type="button" className="btn small" onClick={() => decline(t('제안을 거절했습니다'))}>
          {t('거절')}
        </button>
      </div>
    </div>
  );
}

export function CommitterSection({ space }: { space: string }) {
  const view = useStore((s) => s.views[space]);
  const client = useStore((s) => s.client);
  const call = useStore((s) => s.call);
  const me = useStore((s) => s.me);
  const openModal = useStore((s) => s.openModal);
  const { accept, decline } = useOfferAnswer(space);
  const [list, setList] = useState<CommitterCandidate[] | null>(null);
  const [unsupported, setUnsupported] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [sel, setSel] = useState('');
  const [target, setTarget] = useState('');

  const load = useCallback(async () => {
    if (!client) return;
    try {
      const r = await client.call('crew.committer_candidates', { space });
      setError(null);
      setList(r);
      setSel(r.find((c) => c.current)?.device ?? '');
    } catch (e) {
      // 메서드를 모르는 예전 데몬일 때만 칸을 숨깁니다. 잠깐의 오류(연결 끊김 등)는 보여 주고 다시 읽게 합니다.
      if ((e as { code?: number }).code === ErrorCode.MethodNotFound) setUnsupported(true);
      else setError((e as Error).message || t('읽지 못했습니다'));
    }
  }, [client, space]);

  // 멤버 관리자 기기가 바뀌거나 제안의 답이 오면(space.updated → 보기 갱신) 다시 읽습니다.
  const committer = view?.committer;
  const offers = view?.committer_offers;
  const offerKey = offers?.map((o) => `${o.user}:${o.accepted}`).join();
  useEffect(() => {
    void load();
  }, [load, committer, offerKey]);

  if (!view || unsupported) return null;
  const owner = view.owner === me;
  const mine = offers?.find((o) => o.user === me);
  // 관리자가 누구인지 볼 수 없는 멤버에게는 후보(곧 관리자 목록)를 숨기고, 받은 제안이 있을 때만 그 답을 보입니다.
  if (view.admins_hidden && !mine) return null;
  const member = (user: string) => view.members.find((m) => m.user === user);

  const choose = (c: CommitterCandidate) =>
    openModal({
      kind: 'confirm',
      title: t('멤버 관리자 기기 바꾸기'),
      body:
        t(
          '{who}의 ‘{device}’을(를) 이 크루의 멤버 관리자 기기로 정합니다. 멤버 관리자 기기가 꺼져 있는 동안에는 멤버·기기·역할 변경이 다시 켜질 때까지 미뤄집니다. 새 멤버 관리자 기기가 아직 들지 않은 비공개 채널은 그 기기가 그룹을 다시 세워 이어 갑니다.',
          { who: displayName(member(c.user)), device: deviceLabel(c) },
        ) + (c.online ? '' : ' ' + t('이 기기는 지금 연결돼 있지 않습니다.')),
      confirmLabel: t('정하기'),
      onConfirm: async () => {
        if (!client) return;
        const r = await call(client.call('crew.set_committer', { space, device: c.device }), { ok: t('멤버 관리자 기기를 바꿨습니다') });
        if (r !== undefined) await load();
      },
    });

  const offer = (user: string) =>
    openModal({
      kind: 'confirm',
      title: t('멤버 관리자 기기 제안'),
      body: t(
        '{who} 님에게 이 크루의 멤버 관리자 기기를 맡아 달라고 제안합니다. 수락하면 그 멤버의 기기를 멤버 관리자 기기로 고를 수 있습니다. 수락한 멤버의 기기는 그 멤버가 볼 수 없는 채널을 포함해 이 크루의 모든 채널 키를 받습니다(채널은 권한대로만 보입니다). 믿을 수 있는 멤버에게만 제안하세요.',
        { who: displayName(member(user)) },
      ),
      confirmLabel: t('제안하기'),
      onConfirm: async () => {
        if (!client) return;
        const r = await call(client.call('crew.offer_committer', { space, user, on: true }), { ok: t('제안을 보냈습니다') });
        if (r !== undefined) setTarget('');
      },
    });

  const withdraw = (user: string) =>
    openModal({
      kind: 'confirm',
      title: t('제안 거두기'),
      body: t('{who} 님에게 한 제안을 거둡니다. 그 멤버의 기기는 더는 멤버 관리자 기기가 될 수 없고, 그 기기가 받은 채널 키는 새 키로 바뀝니다.', {
        who: displayName(member(user)),
      }),
      danger: true,
      confirmLabel: t('거두기'),
      onConfirm: async () => {
        if (client) await call(client.call('crew.offer_committer', { space, user, on: false }), { ok: t('제안을 거뒀습니다') });
      },
    });

  const current = list?.find((c) => c.current);
  const picked = list?.find((c) => c.device === sel);
  // 제안할 수 있는 멤버: 이미 후보(소유자·관리자·수락한 멤버)이거나 제안받은 멤버는 뺍니다.
  const offerable = view.members.filter((m) => m.user !== view.owner && !list?.some((c) => c.user === m.user) && !offers?.some((o) => o.user === m.user));
  return (
    <div className="card">
      <strong className="row gap-s">
        <Server size={15} /> {t('멤버 관리자 기기')}
      </strong>
      <p className="muted small">
        {t(
          '멤버·기기·역할이 바뀔 때 크루의 그룹 키 변경을 확정하는 기기입니다. 늘 켜져 있는 기기(예: 헤드리스 시더)로 정하면 변경이 빨리 반영됩니다. 소유자와 관리자의 기기, 그리고 소유자의 제안을 수락한 멤버의 기기를 고를 수 있고, 소유자만 바꿀 수 있습니다.',
        )}
      </p>
      {mine && (
        <div className="row gap">
          <span className="grow small">
            {mine.accepted
              ? t('소유자의 제안을 수락했습니다. 소유자가 이 계정의 기기를 멤버 관리자 기기로 고를 수 있습니다.')
              : t('소유자가 이 크루의 멤버 관리자 기기를 맡아 달라고 제안했습니다')}
          </span>
          {mine.accepted ? (
            <button type="button" className="btn small" onClick={() => decline(t('멤버 관리자 기기를 그만뒀습니다'))}>
              {t('그만두기')}
            </button>
          ) : (
            <>
              <button type="button" className="btn small primary" onClick={accept}>
                {t('수락')}
              </button>
              <button type="button" className="btn small" onClick={() => decline(t('제안을 거절했습니다'))}>
                {t('거절')}
              </button>
            </>
          )}
        </div>
      )}
      {view.admins_hidden ? null : error && !list ? (
        <div className="row gap-s">
          <span className="muted small">{t('멤버 관리자 기기 후보를 읽지 못했습니다: {error}', { error })}</span>
          <button type="button" className="btn small" onClick={() => void load()}>
            {t('다시 읽기')}
          </button>
        </div>
      ) : !list ? (
        <Spinner />
      ) : (
        <div className="committer-list" role="radiogroup" aria-label={t('멤버 관리자 기기')}>
          {list.map((c) => (
            <label key={c.device} className="committer-row">
              <input
                type="radio"
                name={`committer-${space}`}
                value={c.device}
                checked={sel === c.device}
                disabled={!owner}
                onChange={() => setSel(c.device)}
              />
              <span className={c.online ? 'dot on' : 'dot'} title={c.online ? t('연결됨') : t('연결 안 됨')} />
              <span className="grow">
                <span>{deviceLabel(c)}</span>
                <span className="muted small">
                  {' '}
                  · {displayName(member(c.user))}
                  {c.user === view.owner && (
                    <>
                      {' '}
                      <Crown size={11} />
                    </>
                  )}
                </span>
              </span>
              {c.mine && <span className="tag">{t('이 기기')}</span>}
              {c.current && <span className="tag ok">{t('지금 멤버 관리자 기기')}</span>}
            </label>
          ))}
        </div>
      )}
      {owner && list && (
        <div className="row gap">
          <button type="button" className="btn small primary" disabled={!picked || picked.current} onClick={() => picked && choose(picked)}>
            {t('멤버 관리자 기기로 정하기')}
          </button>
          {current && !current.online && <span className="muted small">{t('지금 멤버 관리자 기기가 연결돼 있지 않습니다.')}</span>}
        </div>
      )}
      {owner && list && (
        <>
          <div className="row gap">
            <select className="select grow" aria-label={t('멤버 관리자 기기를 제안할 멤버')} value={target} onChange={(e) => setTarget(e.target.value)}>
              <option value="">{t('멤버 고르기')}</option>
              {offerable.map((m) => (
                <option key={m.user} value={m.user}>
                  {displayName(m)}
                </option>
              ))}
            </select>
            <button type="button" className="btn small" disabled={!target} onClick={() => offer(target)}>
              {t('제안하기')}
            </button>
          </div>
          {offers?.map((o) => (
            <div key={o.user} className="row gap">
              <span className="grow">{displayName(member(o.user))}</span>
              <span className={o.accepted ? 'tag ok' : 'tag'}>{o.accepted ? t('수락함') : t('답을 기다리는 중')}</span>
              <button type="button" className="btn small" onClick={() => withdraw(o.user)}>
                {t('거두기')}
              </button>
            </div>
          ))}
        </>
      )}
    </div>
  );
}
