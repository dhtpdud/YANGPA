// @vitest-environment happy-dom
// 크루 설정 → 멤버 관리자 기기: 소유자만 고르고, 바꾸기 전에 확인을 받으며, 다른 멤버에게는 목록만 보입니다. 소유자는 멤버에게
// 맡아 달라고 제안할 수 있고, 제안받은 멤버가 수락·거절합니다.

import { act } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { RpcError, type ApiClient } from '../api/client';
import { ErrorCode, type CommitterCandidate, type CommitterOffer, type MemberView, type SpaceView } from '../api/types';
import { useStore } from '../store/store';
import { button, cleanup, click, render } from '../test/dom';
import { CommitterOfferNote, CommitterSection, deviceLabel } from './Committer';

const OWNER = 'O'.repeat(44);
const ADMIN = 'A'.repeat(44);
const PLAIN = 'P'.repeat(44);
const SPACE = 'S'.repeat(22);
const MINE: CommitterCandidate = { user: OWNER, device: 'D'.repeat(44), name: '내 노트북', online: true, current: true, mine: true };
const SEEDER: CommitterCandidate = { user: ADMIN, device: 'E'.repeat(44), name: '', online: false, current: false, mine: false };

const member = (user: string, name: string): MemberView => ({
  user,
  profile: { version: 1, name, bio: '', avatar: null, banner: null, theme_color: null, status: '' },
  roles: [],
  online: true,
  automation: false,
});

function setup(me: string, opts: { unsupported?: boolean; failOnce?: boolean; offers?: CommitterOffer[] } = {}) {
  let list = [MINE, SEEDER];
  let fail = !!opts.failOnce;
  const call = vi.fn(async (method: string, params?: { device?: string }) => {
    if (opts.unsupported) throw new RpcError(ErrorCode.MethodNotFound, '없는 메서드');
    if (fail) {
      fail = false;
      throw new RpcError(ErrorCode.Internal, '데몬 연결이 끊겼습니다');
    }
    if (method === 'crew.committer_candidates') return list;
    if (method === 'crew.set_committer') {
      list = list.map((c) => ({ ...c, current: c.device === params?.device }));
      return {};
    }
    return {};
  });
  const view = {
    space: SPACE,
    owner: OWNER,
    committer: MINE.device,
    members: [member(OWNER, '세영'), member(ADMIN, '시더'), member(PLAIN, '보리')],
    committer_offers: opts.offers,
  } as unknown as SpaceView;
  useStore.setState({ client: { call } as unknown as ApiClient, me, views: { [SPACE]: view }, modal: null, toasts: [] });
  return call;
}

/** 지금 뜬 확인 창을 확인합니다. */
async function confirm(title: string, bodyHas: string) {
  const m = useStore.getState().modal;
  expect(m).toMatchObject({ kind: 'confirm', title });
  if (m?.kind !== 'confirm') throw new Error('확인 창이 없음');
  expect(m.body).toContain(bodyHas);
  await act(async () => {
    await m.onConfirm();
  });
}

afterEach(async () => {
  await cleanup();
  useStore.setState({ client: null, modal: null, views: {}, me: null });
});

describe('CommitterSection', () => {
  it('이름 없는 기기는 ID 앞부분으로 보인다', () => {
    expect(deviceLabel(MINE)).toBe('내 노트북');
    expect(deviceLabel(SEEDER)).toBe(`기기 ${'E'.repeat(8)}`);
  });

  it('소유자는 다른 기기를 골라 확인한 뒤 멤버 관리자 기기로 정한다', async () => {
    const call = setup(OWNER);
    const { el } = await render(<CommitterSection space={SPACE} />);
    await vi.waitFor(() => expect(el.textContent).toContain('내 노트북'));
    expect(el.textContent).toContain('지금 멤버 관리자 기기');
    expect(el.textContent).toContain('이 기기');
    expect(button(el, '멤버 관리자 기기로 정하기').disabled).toBe(true);

    const radios = el.querySelectorAll<HTMLInputElement>('input[type="radio"]');
    expect(radios).toHaveLength(2);
    await click(radios[1]);
    expect(button(el, '멤버 관리자 기기로 정하기').disabled).toBe(false);
    await click(button(el, '멤버 관리자 기기로 정하기'));
    expect(call).not.toHaveBeenCalledWith('crew.set_committer', expect.anything());
    const m = useStore.getState().modal;
    expect(m).toMatchObject({ kind: 'confirm', title: '멤버 관리자 기기 바꾸기' });
    if (m?.kind !== 'confirm') return;
    expect(m.body).toContain('시더');
    expect(m.body).toContain('연결돼 있지 않습니다');
    await act(async () => {
      await m.onConfirm();
    });
    expect(call).toHaveBeenCalledWith('crew.set_committer', { space: SPACE, device: SEEDER.device });
    await vi.waitFor(() => expect(el.querySelectorAll('.tag.ok')).toHaveLength(1));
    expect(el.querySelectorAll('.committer-row')[1].textContent).toContain('지금 멤버 관리자 기기');
  });

  it('소유자가 아니면 목록만 보이고 바꿀 수 없다', async () => {
    const call = setup(ADMIN);
    const { el } = await render(<CommitterSection space={SPACE} />);
    await vi.waitFor(() => expect(el.textContent).toContain('내 노트북'));
    expect([...el.querySelectorAll<HTMLInputElement>('input[type="radio"]')].every((r) => r.disabled)).toBe(true);
    expect(el.querySelectorAll('button')).toHaveLength(0);
    expect(call).toHaveBeenCalledTimes(1);
  });

  it('잠깐의 오류는 숨기지 않고 알린 뒤 다시 읽을 수 있다', async () => {
    const call = setup(OWNER, { failOnce: true });
    const { el } = await render(<CommitterSection space={SPACE} />);
    await vi.waitFor(() => expect(el.textContent).toContain('데몬 연결이 끊겼습니다'));
    await click(button(el, '다시 읽기'));
    await vi.waitFor(() => expect(el.textContent).toContain('내 노트북'));
    expect(el.textContent).not.toContain('데몬 연결이 끊겼습니다');
    expect(call).toHaveBeenCalledTimes(2);
  });

  it('후보 목록을 모르는 데몬이면 그리지 않는다', async () => {
    setup(OWNER, { unsupported: true });
    const { el } = await render(<CommitterSection space={SPACE} />);
    await vi.waitFor(() => expect(el.textContent).toBe(''));
  });

  it('소유자는 후보가 아닌 멤버에게 제안하고, 한 제안을 거둔다', async () => {
    const call = setup(OWNER, { offers: [{ user: PLAIN, accepted: true }] });
    const { el } = await render(<CommitterSection space={SPACE} />);
    await vi.waitFor(() => expect(el.textContent).toContain('내 노트북'));
    // 후보(소유자·관리자)와 이미 제안받은 멤버는 고르는 목록에 없습니다.
    const select = el.querySelector('select')!;
    expect([...select.options].map((o) => o.value)).toEqual(['']);
    expect(el.textContent).toContain('수락함');
    await click(button(el, '거두기'));
    await confirm('제안 거두기', '보리');
    expect(call).toHaveBeenCalledWith('crew.offer_committer', { space: SPACE, user: PLAIN, on: false });

    await act(async () => {
      useStore.setState((s) => ({ views: { [SPACE]: { ...s.views[SPACE], committer_offers: undefined } } }));
    });
    await vi.waitFor(() => expect([...el.querySelector('select')!.options].map((o) => o.value)).toEqual(['', PLAIN]));
    expect(button(el, '제안하기').disabled).toBe(true);
    await act(async () => {
      const s = el.querySelector('select')!;
      s.value = PLAIN;
      s.dispatchEvent(new Event('change', { bubbles: true }));
    });
    await click(button(el, '제안하기'));
    // 수락한 멤버의 기기가 모든 채널 키를 받는다는 것을 보내기 전에 알립니다.
    await confirm('멤버 관리자 기기 제안', '모든 채널 키');
    expect(call).toHaveBeenCalledWith('crew.offer_committer', { space: SPACE, user: PLAIN, on: true });
  });

  it('제안받은 멤버는 확인한 뒤 수락하거나 바로 거절하고, 수락한 뒤 그만둘 수 있다', async () => {
    const call = setup(PLAIN, { offers: [{ user: PLAIN, accepted: false }] });
    const note = await render(<CommitterOfferNote space={useStore.getState().views[SPACE]} />);
    await click(button(note.el, '수락'));
    expect(call).not.toHaveBeenCalledWith('crew.answer_committer', expect.anything());
    await confirm('멤버 관리자 기기 제안', '모든 채널 키');
    expect(call).toHaveBeenCalledWith('crew.answer_committer', { space: SPACE, accept: true });
    await click(button(note.el, '거절'));
    expect(call).toHaveBeenCalledWith('crew.answer_committer', { space: SPACE, accept: false });
    await cleanup();

    // 수락한 뒤에는 사이드바 안내가 사라지고, 크루 설정에서 그만둘 수 있습니다.
    setup(PLAIN, { offers: [{ user: PLAIN, accepted: true }] });
    expect((await render(<CommitterOfferNote space={useStore.getState().views[SPACE]} />)).el.textContent).toBe('');
    const { el } = await render(<CommitterSection space={SPACE} />);
    await vi.waitFor(() => expect(el.textContent).toContain('내 노트북'));
    expect(el.querySelector('select')).toBeNull();
    await click(button(el, '그만두기'));
    expect(useStore.getState().client!.call).toHaveBeenCalledWith('crew.answer_committer', { space: SPACE, accept: false });
  });

  it('관리자가 누구인지 볼 수 없는 멤버에게는 받은 제안만 보인다', async () => {
    setup(PLAIN);
    useStore.setState((s) => ({ views: { [SPACE]: { ...s.views[SPACE], admins_hidden: true } } }));
    const hidden = await render(<CommitterSection space={SPACE} />);
    expect(hidden.el.textContent).toBe('');
    await cleanup();

    setup(PLAIN, { offers: [{ user: PLAIN, accepted: false }] });
    useStore.setState((s) => ({ views: { [SPACE]: { ...s.views[SPACE], admins_hidden: true } } }));
    const { el } = await render(<CommitterSection space={SPACE} />);
    expect(button(el, '수락')).toBeTruthy();
    expect(el.querySelector('.committer-list')).toBeNull();
  });
});
