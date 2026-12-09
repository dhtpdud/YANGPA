// 크루 만들기·초대로 참가·1대1을 크루로 전환.

import { Info, Users } from 'lucide-react';
import { useState } from 'react';
import { t } from '../i18n';
import { useStore } from '../store/store';
import { promptsOnboarding } from './CrewOnboarding';
import { Field, Modal } from './Modal';

export function CreateCrewModal({ onClose }: { onClose: () => void }) {
  const client = useStore((s) => s.client);
  const call = useStore((s) => s.call);
  const refreshSpaces = useStore((s) => s.refreshSpaces);
  const selectSpace = useStore((s) => s.selectSpace);
  const [name, setName] = useState('');
  const [desc, setDesc] = useState('');
  const [busy, setBusy] = useState(false);
  const submit = async () => {
    if (!client || !name.trim()) return;
    setBusy(true);
    const r = await call(client.call('crew.create', { name: name.trim(), description: desc.trim() || undefined }));
    setBusy(false);
    if (!r) return;
    await refreshSpaces();
    await selectSpace(r.space);
    onClose();
  };
  return (
    <Modal
      title={t('크루 만들기')}
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn ghost" onClick={onClose}>
            {t('취소')}
          </button>
          <button type="button" className="btn primary" disabled={busy || !name.trim()} onClick={() => void submit()}>
            {t('만들기')}
          </button>
        </>
      }
    >
      <p className="muted">{t('크루는 서버 없이 멤버 기기끼리 이어지는 모임입니다. 만든 사람이 소유자가 되고, 역할·채널은 나중에 바꿀 수 있습니다.')}</p>
      <Field label={t('크루 이름')}>
        <input
          className="input"
          value={name}
          maxLength={100}
          placeholder={t('예: 주말 레이드')}
          onChange={(e) => setName(e.target.value)}
          onKeyDown={(e) => e.key === 'Enter' && !e.nativeEvent.isComposing && void submit()}
        />
      </Field>
      <Field label={t('설명(선택)')}>
        <textarea className="input" rows={3} value={desc} maxLength={1000} onChange={(e) => setDesc(e.target.value)} />
      </Field>
    </Modal>
  );
}

/**
 * 초대 링크로 참가합니다. Tor로는 몇십 초 걸릴 수 있어 창은 바로 닫고, 기다리는 동안 레일에 자리 아이콘(`joining`)을
 * 돌립니다. 끝나면 알림으로 알리고, 그사이 다른 곳으로 옮겨 가지 않았으면 크루로 들어갑니다. 온보딩이 있으면 그것부터
 * 띄우고, 채널은 온보딩을 닫은 뒤 맨 위 채널로 들어갑니다(고른 역할에 따라 보이는 채널이 달라짐). 멤버 관리자 기기의
 * 확정을 기다려야 하면(`pending`) 그 크루 아이콘이 확정될 때까지 돌고 들어갈 수 없습니다(`SpaceSummary.joining`).
 */
export async function joinCrew(url: string) {
  const s = useStore.getState();
  if (!s.client) return;
  const from = s.selected;
  useStore.setState((st) => ({ joining: st.joining + 1 }));
  const r = await s.call(s.client.call('invite.join', { url }));
  // 목록을 다시 읽은 뒤에 자리 아이콘을 거둡니다(크루 아이콘이 나오기 전에 자리가 사라졌다 나타나지 않게).
  if (r) await s.refreshSpaces();
  useStore.setState((st) => ({ joining: Math.max(0, st.joining - 1) }));
  // 실패는 call이 알림으로 띄웁니다.
  if (!r) return;
  if (r.status !== 'joined') {
    s.toast('info', t('참가 요청을 보냈습니다. 크루의 멤버 관리자 기기가 처리하면 들어가집니다.'));
    return;
  }
  const view = await s.ensureSpace(r.space, true);
  if (!view) return;
  s.toast('success', t('{name}에 참가했습니다', { name: view.settings.name }));
  const now = useStore.getState();
  if (now.selected !== from) return;
  if (promptsOnboarding(view, now.me, now.prefs.onboarded)) {
    useStore.setState({ selected: { space: r.space, channel: null }, library: false, active: null, mobilePane: 'chat' });
  } else {
    await now.selectSpace(r.space);
  }
}

/** `url`: 웹 초대 페이지에서 연 초대 링크(칸에 채워 두고, 참가는 사용자가 누름). */
export function JoinCrewModal({ url: initial, onClose }: { url?: string; onClose: () => void }) {
  const client = useStore((s) => s.client);
  const [url, setUrl] = useState(initial ?? '');
  const submit = () => {
    if (!client || !url.trim()) return;
    void joinCrew(url.trim());
    onClose();
  };
  return (
    <Modal
      title={t('초대 링크로 참가')}
      onClose={onClose}
      size="sm"
      footer={
        <>
          <button type="button" className="btn ghost" onClick={onClose}>
            {t('취소')}
          </button>
          <button type="button" className="btn primary" disabled={!client || !url.trim()} onClick={submit}>
            {t('참가')}
          </button>
        </>
      }
    >
      <Field label={t('초대 링크')} hint={t('받은 초대 링크(https://…#invite/… 또는 yangpa://invite/…)')}>
        <input className="input mono" value={url} placeholder={t('받은 초대 링크')} onChange={(e) => setUrl(e.target.value)} />
      </Field>
    </Modal>
  );
}

export function ConvertCrewModal({ space, onClose }: { space: string; onClose: () => void }) {
  const client = useStore((s) => s.client);
  const call = useStore((s) => s.call);
  const friends = useStore((s) => s.friends);
  const peer = friends.find((f) => f.space === space);
  const [name, setName] = useState(peer ? t('{name}와(과) 크루', { name: peer.profile.name }) : '');
  const [busy, setBusy] = useState(false);
  const submit = async () => {
    if (!client || !name.trim()) return;
    setBusy(true);
    const r = await call(client.call('crew.convert_request', { space, name: name.trim() }), { ok: t('전환 요청을 보냈습니다. 상대가 동의하면 크루가 됩니다.') });
    setBusy(false);
    if (r !== undefined) onClose();
  };
  return (
    <Modal
      title={t('1대1 대화를 크루로 전환')}
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn ghost" onClick={onClose}>
            {t('취소')}
          </button>
          <button type="button" className="btn primary" disabled={busy || !name.trim()} onClick={() => void submit()}>
            <Users size={15} /> {t('전환 요청')}
          </button>
        </>
      }
    >
      <div className="note">
        <Info size={16} />
        <div>
          <p>{t('두 사람 모두 동의해야 바뀝니다. 바뀌면 다른 사람을 초대하고 역할·채널을 만들 수 있습니다.')}</p>
          <p>{t('지금까지의 기록과 채널은 그대로 남고, 둘 다 관리자 역할을 받습니다. 되돌릴 수는 없습니다.')}</p>
        </div>
      </div>
      <Field label={t('크루 이름')}>
        <input className="input" value={name} maxLength={100} onChange={(e) => setName(e.target.value)} />
      </Field>
    </Modal>
  );
}
