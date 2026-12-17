// @vitest-environment happy-dom
// 왼쪽 레일 맨 아래 Tor 표시 바로 위의 전체 전송 속도: ↑ 올리기(초록), ↓ 받기(빨강). transfer.rates를 받기 전에는 그리지 않습니다.
// 초대로 들어온 크루: 멤버 관리자 기기의 확정 전에는 돌기만 하고 들어갈 수 없고, 확정 뒤 첫 동기화 동안은 진행 고리와 툴팁.

import { act } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { SpaceSummary } from '../api/types';
import { useStore } from '../store/store';
import { cleanup, render } from '../test/dom';
import { Rail, TransferSpeed, crewSyncView } from './Rail';

const initial = useStore.getState();

afterEach(async () => {
  await cleanup();
  useStore.setState({ rates: null, spaces: [], selectSpace: initial.selectSpace, ensureSpace: initial.ensureSpace });
});

const crew = (p: Partial<SpaceSummary>): SpaceSummary => ({
  space: 'c1',
  kind: 'crew',
  name: '게임 모임',
  unread: 0,
  mention: 0,
  dormant: false,
  member_count: 3,
  ...p,
});

describe('크루 첫 동기화', () => {
  it('단계마다 같은 몫을 주고, 셀 수 있는 단계는 남은 수를 적는다', () => {
    expect(crewSyncView({ step: 'history', done: 0, total: 1 })).toEqual({ pct: 0, text: '첫 동기화 1/3단계: 멤버 기기와 크루 기록을 맞추는 중…' });
    expect(crewSyncView({ step: 'profiles', done: 5, total: 20 })).toEqual({
      pct: 42,
      text: '첫 동기화 2/3단계: 멤버 프로필을 받는 중…\n5/20 받음 · 15개 남음',
    });
    expect(crewSyncView({ step: 'icons', done: 1, total: 1 }).pct).toBe(100);
  });

  it('확정을 기다리는 크루는 돌기만 하고 눌러도 들어가지 않는다', async () => {
    const selectSpace = vi.fn(async () => {});
    useStore.setState({ spaces: [crew({ joining: true })], selectSpace });
    const { el } = await render(<Rail />);
    const btn = el.querySelector<HTMLButtonElement>('.rail-btn.joining')!;
    expect(btn.getAttribute('aria-disabled')).toBe('true');
    expect(btn.title).toContain('멤버 관리자 기기가 가입을 확정하기를 기다리는 중입니다');
    await act(async () => btn.click());
    expect(selectSpace).not.toHaveBeenCalled();
    expect(el.querySelector('.rail-ring')).toBeNull();
  });

  it('상태를 못 푼 가입 대기는 이름 없이 기본 크루 아이콘으로 돈다', async () => {
    useStore.setState({ spaces: [crew({ name: '', joining: true })] });
    const { el } = await render(<Rail />);
    expect(el.querySelector('.rail-btn.joining svg')).not.toBeNull();
  });

  it('확정 뒤에는 들어갈 수 있고 진행 고리와 툴팁에 남은 것이 보인다', async () => {
    const selectSpace = vi.fn(async () => {});
    useStore.setState({ spaces: [crew({ first_sync: { step: 'profiles', done: 1, total: 2 } })], selectSpace });
    const { el } = await render(<Rail />);
    const ring = el.querySelector('.rail-ring')!;
    expect(ring.getAttribute('aria-valuenow')).toBe('50');
    const btn = el.querySelector<HTMLButtonElement>('.rail-item.syncing .rail-btn')!;
    expect(btn.title).toBe('게임 모임\n첫 동기화 2/3단계: 멤버 프로필을 받는 중…\n1/2 받음 · 1개 남음');
    await act(async () => btn.click());
    expect(selectSpace).toHaveBeenCalledWith('c1');
  });

  it('0%에서도 고리에 찬 부분이 보인다', async () => {
    useStore.setState({ spaces: [crew({ first_sync: { step: 'history', done: 0, total: 1 } })] });
    const { el } = await render(<Rail />);
    const ring = el.querySelector('.rail-ring')!;
    expect(ring.getAttribute('aria-valuenow')).toBe('0');
    expect(ring.querySelector('.track')).not.toBeNull();
    const bar = ring.querySelector('.bar')!;
    expect(Number(bar.getAttribute('stroke-dashoffset'))).toBeLessThan(Number(bar.getAttribute('stroke-dasharray')));
  });

  it('스토어도 확정 전 크루로는 들어가지 않는다(알림·검색 등 다른 길)', async () => {
    const ensureSpace = vi.fn(async () => undefined);
    useStore.setState({ spaces: [crew({ joining: true })], ensureSpace });
    await useStore.getState().selectSpace('c1');
    expect(ensureSpace).not.toHaveBeenCalled();
  });
});

describe('전체 전송 속도', () => {
  it('값이 없으면 그리지 않는다', async () => {
    useStore.setState({ rates: null });
    const { el } = await render(<TransferSpeed />);
    expect(el.querySelector('.rail-rates')).toBeNull();
  });

  it('올리기는 ↑ 초록, 받기는 ↓ 빨강으로 보이고 알림이 오면 바뀐다', async () => {
    useStore.setState({ rates: { up_bps: 1536, down_bps: 3 * 1024 * 1024 } });
    const { el } = await render(<TransferSpeed />);
    expect(el.querySelector('.rate-up')?.textContent).toBe('↑ 1.5 KiB/s');
    expect(el.querySelector('.rate-down')?.textContent).toBe('↓ 3.0 MiB/s');
    expect(el.querySelector('[role="status"]')?.getAttribute('aria-label')).toBe('올리기 1.5 KiB/s, 받기 3.0 MiB/s');
    await act(async () => useStore.setState({ rates: { up_bps: 0, down_bps: 512 } }));
    expect(el.querySelector('.rate-up')?.textContent).toBe('↑ 0 B/s');
    expect(el.querySelector('.rate-down')?.textContent).toBe('↓ 512 B/s');
  });
});
