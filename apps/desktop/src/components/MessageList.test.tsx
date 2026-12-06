// @vitest-environment happy-dom
// 메시지 목록: 이 앱에서 보낸 메시지는 보던 위치와 상관없이 맨 아래로 내립니다.
// 가상 스크롤은 가짜로 바꿔 맨 아래로 내리는 호출만 셉니다(실제 배치는 웹뷰에서 손으로 확인).

import { act } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { MessageView } from '../api/types';
import { emptyChannel } from '../store/apply';
import { useStore } from '../store/store';
import { cleanup, render } from '../test/dom';
import { MessageList } from './MessageList';

const fake = vi.hoisted(() => {
  // 행마다 40px.
  const state = { count: 0, key: (i: number): string | number => i };
  const item = (i: number) => ({ index: i, key: state.key(i), start: i * 40, size: 40, end: (i + 1) * 40, lane: 0 });
  const v = {
    scrollToEnd: vi.fn(),
    scrollToIndex: vi.fn(),
    scrollToOffset: vi.fn(),
    getVirtualItems: () => Array.from({ length: state.count }, (_, i) => item(i)),
    get measurementsCache() {
      return Array.from({ length: state.count }, (_, i) => item(i));
    },
    getTotalSize: () => state.count * 40,
    isAtEnd: () => false,
    measureElement: () => undefined,
  };
  return { state, v };
});

vi.mock('@tanstack/react-virtual', () => ({
  useVirtualizer: (o: { count: number; getItemKey: (i: number) => string | number }) => {
    fake.state.count = o.count;
    fake.state.key = o.getItemKey;
    return fake.v;
  },
}));

vi.mock('./MessageItem', () => ({
  MessageItem: ({ m }: { m: MessageView }) => <div className="m">{m.text}</div>,
}));

const m = (id: string, lamport: number) =>
  ({ id, lamport, author: 'O', created_at: lamport * 1000, text: id, attachments: [], embeds: [], reactions: [], deleted: false, volatile: false }) as unknown as MessageView;

function setMessages(messages: MessageView[]) {
  act(() => useStore.setState({ channels: { 'S/A': { ...emptyChannel(), loaded: true, reachedStart: true, messages } } }));
}

beforeEach(() => {
  useStore.setState({ views: {}, me: 'M', sent: null, channels: {} });
});

afterEach(async () => {
  await cleanup();
  fake.v.scrollToEnd.mockClear();
  fake.v.scrollToOffset.mockClear();
  useStore.setState({ sent: null, channels: {} });
});

describe('보낸 메시지로 내리기', () => {
  it('응답이 먼저 오면 신호에 한 번, 내 메시지가 들어올 때 한 번 더 내리고, 남의 메시지에는 더 내리지 않는다', async () => {
    setMessages([m('m1', 1)]);
    await render(<MessageList space="S" channel="A" />);
    fake.v.scrollToEnd.mockClear();
    act(() => useStore.setState({ sent: { key: 'S/A', id: 'm2', at: Date.now() } }));
    expect(fake.v.scrollToEnd).toHaveBeenCalledTimes(1);
    setMessages([m('m1', 1), m('m2', 2)]);
    expect(fake.v.scrollToEnd).toHaveBeenCalledTimes(2);
    setMessages([m('m1', 1), m('m2', 2), m('m3', 3)]);
    expect(fake.v.scrollToEnd).toHaveBeenCalledTimes(2);
  });

  it('알림이 먼저 와서 이미 목록에 있으면 한 번만 내린다', async () => {
    setMessages([m('m1', 1), m('m2', 2)]);
    await render(<MessageList space="S" channel="A" />);
    fake.v.scrollToEnd.mockClear();
    act(() => useStore.setState({ sent: { key: 'S/A', id: 'm2', at: Date.now() } }));
    expect(fake.v.scrollToEnd).toHaveBeenCalledTimes(1);
    setMessages([m('m1', 1), m('m2', 2), m('m3', 3)]);
    expect(fake.v.scrollToEnd).toHaveBeenCalledTimes(1);
  });

  it('위로 지난 기록이 끼어들면 맨 아래에 있던 화면은 맨 아래에 둔다', async () => {
    setMessages([m('m3', 3)]);
    await render(<MessageList space="S" channel="A" />);
    fake.v.scrollToEnd.mockClear();
    setMessages([m('m1', 1), m('m2', 2), m('m3', 3)]);
    expect(fake.v.scrollToEnd).toHaveBeenCalledTimes(1);
  });

  it('위로 올려 보던 중이면 보던 메시지를 같은 자리에 다시 둔다', async () => {
    setMessages([m('m3', 3), m('m4', 4)]);
    const { el: root } = await render(<MessageList space="S" channel="A" />);
    // 행: 시작(0) · 날짜(40) · m3(80) · m4(120). 맨 아래가 아닌 50px에서 m3이 위에서 30px 아래에 보임.
    const el = root.querySelector<HTMLElement>('.msg-scroll')!;
    Object.defineProperty(el, 'scrollHeight', { configurable: true, value: 1000 });
    el.scrollTop = 50;
    act(() => {
      el.dispatchEvent(new Event('scroll'));
    });
    fake.v.scrollToEnd.mockClear();
    // m1·m2가 m3 위에 끼면 m3은 160px로 갑니다.
    setMessages([m('m1', 1), m('m2', 2), m('m3', 3), m('m4', 4)]);
    expect(fake.v.scrollToOffset).toHaveBeenCalledWith(130);
    expect(fake.v.scrollToEnd).not.toHaveBeenCalled();
  });

  it('다른 채널·글타래에서 보낸 신호나 오래된 신호로는 움직이지 않는다', async () => {
    setMessages([m('m1', 1)]);
    await render(<MessageList space="S" channel="A" />);
    fake.v.scrollToEnd.mockClear();
    act(() => useStore.setState({ sent: { key: 'S/A/T', id: 'x', at: Date.now() } }));
    act(() => useStore.setState({ sent: { key: 'S/B', id: 'y', at: Date.now() } }));
    act(() => useStore.setState({ sent: { key: 'S/A', id: 'z', at: Date.now() - 6000 } }));
    expect(fake.v.scrollToEnd).not.toHaveBeenCalled();
  });
});
