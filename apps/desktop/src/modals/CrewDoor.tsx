// 네트워크 탭의 크루 문(`net.crew_door`, 기본 켬). 켜면 이 기기가 멤버인 크루마다 문 onion을 하나 띄워, 초대 링크를 만든
// 기기가 꺼져 있어도 그 링크로 오는 사람을 받아 줍니다. 끄면 이 기기는 남의 가입을 받지 않습니다.

import { useCallback, useEffect, useState } from 'react';
import { Toggle } from '../components/common';
import { t } from '../i18n';
import { useStore } from '../store/store';

/** 스위치 아래 설명. */
export const CREW_DOOR_HELP = t(
  '초대 링크를 만든 기기가 꺼져 있어도, 이 기기가 멤버인 크루에 그 링크로 들어오는 사람을 이 기기가 받아 줍니다. 크루마다 onion 서비스를 하나씩 더 띄우므로 배터리와 데이터를 조금 더 씁니다.',
);

export function CrewDoorSection() {
  const client = useStore((s) => s.client);
  const call = useStore((s) => s.call);
  const [enabled, setEnabled] = useState<boolean | null>(null);
  const refresh = useCallback(async () => {
    if (!client) return;
    const r = await client.call('net.crew_door', {}).catch(() => null);
    setEnabled(r ? r.enabled : null);
  }, [client]);
  useEffect(() => {
    void refresh();
  }, [refresh]);

  const change = async (v: boolean) => {
    if (!client || enabled === null || v === enabled) return;
    await call(client.call('net.set_crew_door', { enabled: v }), {
      ok: v ? t('크루 문을 켰습니다') : t('크루 문을 껐습니다'),
    });
    await refresh();
  };

  return (
    <div className="card row between">
      <div>
        <strong>{t('이 기기로 크루 가입 받아 주기')}</strong>
        <div className="muted small">{CREW_DOOR_HELP}</div>
      </div>
      <Toggle checked={!!enabled} disabled={enabled === null} label={t('크루 문')} onChange={(v) => void change(v)} />
    </div>
  );
}
