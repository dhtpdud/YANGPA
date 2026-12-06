// 시작 화면: Tor가 준비될 때까지 진행을 보이고, 준비되면 연다(친구 연결은 친구마다 '연결 중').

import { describe, expect, it } from 'vitest';
import type { NetStatus } from './api/types';
import { startupProgress, syncProgressView } from './App';

const net = (p: Partial<NetStatus>): NetStatus => ({
  peer_id: 'p',
  mode: 'tor',
  listen_addrs: [],
  relay_addrs: [],
  nat: 'disabled',
  connections: 0,
  external_addrs: [],
  peers: 0,
  ...p,
});

describe('시작 화면 진행', () => {
  it('Tor 준비 중이면 그 진행률', () => {
    expect(startupProgress(net({ bootstrap_progress: 40, connecting: ['u'] }))).toEqual({ pct: 40, text: 'Tor 회로 만드는 중… 40%' });
  });
  it('Tor가 준비되면 친구 연결을 기다리지 않고 연다', () => {
    expect(startupProgress(net({ bootstrap_progress: 100, connecting: ['u'] }))).toBeNull();
    expect(startupProgress(net({ mode: 'normal' }))).toBeNull();
  });
  it('오프라인 모드는 Tor를 기다리지 않는다', () => {
    expect(startupProgress(net({ offline: true }))).toBeNull();
  });
  it('상태를 아직 못 읽었거나 Arti가 시작 전이면 기다린다', () => {
    expect(startupProgress(null)?.pct).toBe(0);
    expect(startupProgress(net({}))?.pct).toBe(0);
  });
});

describe('첫 동기화 진행', () => {
  it('첫 알림 전에는 막대 없이 돈다', () => {
    expect(syncProgressView(null)).toBeNull();
  });
  it('단계마다 같은 몫, 단계 안은 받은 수로 채우고 문구에 셈을 붙인다', () => {
    expect(syncProgressView({ step: 'connect', done: 0, total: 1 })).toEqual({ pct: 0, text: '내 기기에 연결하는 중…' });
    expect(syncProgressView({ step: 'history', done: 1, total: 2 })).toEqual({ pct: 50, text: '채팅 기록을 받는 중… 1/2' });
    expect(syncProgressView({ step: 'icons', done: 0, total: 3 })?.pct).toBe(80);
    expect(syncProgressView({ step: 'finishing', done: 0, total: 0 })).toEqual({ pct: 100, text: '마무리하는 중…' });
  });
  it('셀 것이 아직 없으면(목록을 기다림) 셈을 붙이지 않는다', () => {
    expect(syncProgressView({ step: 'spaces', done: 0, total: 0 })).toEqual({ pct: 20, text: '크루와 친구 목록을 받는 중…' });
  });
});
