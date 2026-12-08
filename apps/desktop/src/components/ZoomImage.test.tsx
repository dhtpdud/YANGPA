// @vitest-environment happy-dom
// 이미지 크게 보기: 확대는 커서 아래 점을 그 자리에 두고, 메시지 하나의 이미지를 ←/→로 넘겨 보며, 넘겼다고 원본을 받지 않습니다.

import { act } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ApiClient } from '../api/client';
import type { AttachmentView, MessageView } from '../api/types';
import { ImageModal, messageImages } from '../modals/Misc';
import type { ChannelMsgs } from '../store/apply';
import { useStore } from '../store/store';
import { cleanup, render } from '../test/dom';
import { zoomAround, ZOOM_MAX } from './ZoomImage';

function att(blob: string, mime: string, downloaded = true): AttachmentView {
  return { blob, name: `${blob}.bin`, mime, size: 2048, downloaded };
}

afterEach(async () => {
  await cleanup();
  useStore.setState({ client: null, channels: {}, blobProgress: {} });
});

describe('zoomAround', () => {
  it('커서 아래 이미지 점이 그 자리에 머물고 배율은 범위 안', () => {
    const v = { scale: 1, x: 10, y: -20 };
    const z = zoomAround(v, 2, 100, 50);
    // 이미지 좌표 (p - 위치) / 배율이 확대 전후로 같음.
    expect([(100 - z.x) / z.scale, (50 - z.y) / z.scale]).toEqual([(100 - v.x) / v.scale, (50 - v.y) / v.scale]);
    expect(zoomAround(v, 1000, 0, 0).scale).toBe(ZOOM_MAX);
  });
});

describe('ImageModal 넘겨 보기', () => {
  it('그릴 수 있는 이미지만 올린 순서로 한 번씩, 받지 않은 이미지는 누를 때만 받음', async () => {
    const list = [att('a', 'image/png'), att('doc', 'application/pdf'), att('raw', 'image/x-raw'), att('c', 'image/jpeg', false), att('a', 'image/png')];
    expect(messageImages(list).map((a) => a.blob)).toEqual(['a', 'c']);

    const call = vi.fn(async () => ({}));
    const m = { id: 'm1', attachments: list, deleted: false } as unknown as MessageView;
    useStore.setState({
      client: { call, transport: { blobSrc: (_s: string, b: string) => `yangpa-blob://localhost/${b}` } } as unknown as ApiClient,
      channels: { k: { messages: [m], loaded: true } as unknown as ChannelMsgs },
      blobProgress: {},
    });
    const r = await render(
      <ImageModal att={{ space: 's', blob: 'a', keyFrom: 'm1', mime: 'image/png', name: 'a.bin', volatile: false, msgKey: 'k', messageId: 'm1' }} onClose={() => undefined} />,
    );
    const counter = () => r.el.querySelector('.zoom-counter')?.textContent;
    expect(counter()).toBe('1 / 2');
    expect(r.el.querySelector('.zoom-img')?.getAttribute('src')).toBe('yangpa-blob://localhost/a');

    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight' }));
    });
    expect(counter()).toBe('2 / 2');
    expect(r.el.querySelector('.zoom-img')).toBeNull();
    expect(r.el.querySelector('.zoom-pending button')?.textContent).toContain('2.0 KiB');
    expect(call).not.toHaveBeenCalled();

    // 끝에서 다음은 처음으로(↓도 다음, ↑는 이전).
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown' }));
    });
    expect(counter()).toBe('1 / 2');
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowUp' }));
    });
    expect(counter()).toBe('2 / 2');
  });
});
