// 이미지 크게 보기(첨부 이미지·프로필 사진): 확대·축소·끌어 옮기기, 메시지 하나의 이미지 넘겨 보기(←/→, 콘텐츠 뷰어처럼 ↑/↓도).
// 처음에는 원본 크기(100%)로, 화면보다 크면 화면에 맞춰 보입니다(프로필 사진은 늘 100%). 휠·두 손가락은 그 자리를 중심으로 확대합니다.

import { ChevronLeft, ChevronRight, Maximize, Minus, Plus, X } from 'lucide-react';
import { useEffect, useRef, useState, type PointerEvent, type ReactNode } from 'react';
import { t } from '../i18n';
import { clamp } from '../lib/misc';

/** 배율과 이미지 가운데의 위치(무대 가운데 기준, px). */
export interface ZoomView {
  scale: number;
  x: number;
  y: number;
}

export const ZOOM_MIN = 0.05;
export const ZOOM_MAX = 16;
const STEP = 1.25;

/** 무대 가운데 기준 (px, py) 아래의 이미지 점이 그 자리에 머물게 배율을 factor배 합니다. */
export function zoomAround(v: ZoomView, factor: number, px: number, py: number): ZoomView {
  const scale = clamp(v.scale * factor, ZOOM_MIN, ZOOM_MAX);
  const k = scale / v.scale;
  return { scale, x: px - (px - v.x) * k, y: py - (py - v.y) * k };
}

export function ZoomImage({
  src,
  alt,
  caption,
  counter,
  onPrev,
  onNext,
  onClose,
  onError,
  actualSize,
  children,
}: {
  /** 없으면 가운데에 `children`(받기 단추·불러오는 중)을 그립니다. */
  src?: string;
  alt: string;
  caption?: ReactNode;
  /** 넘겨 보기 위치('2 / 5'). */
  counter?: string;
  onPrev?: () => void;
  onNext?: () => void;
  onClose: () => void;
  onError?: () => void;
  /** 화면보다 커도 처음부터 100%로(프로필 사진). 주지 않으면 화면보다 큰 이미지는 맞춰서 엽니다. */
  actualSize?: boolean;
  children?: ReactNode;
}) {
  const stageRef = useRef<HTMLDivElement>(null);
  // 원본 크기는 그 주소의 이미지를 다 불러온 뒤에 압니다(넘기면 새로 맞춤).
  const [nat, setNat] = useState<{ src: string; w: number; h: number } | null>(null);
  const [view, setView] = useState<ZoomView>({ scale: 1, x: 0, y: 0 });
  const loaded = !!src && nat?.src === src ? nat : null;
  const pointers = useRef(new Map<number, { x: number; y: number }>());
  /** 누른 뒤 움직인 거리. 빈 곳을 움직이지 않고 누르면 닫습니다(끌어 옮기기와 구분). */
  const press = useRef({ moved: 0, onImage: false });

  const fit = (w: number, h: number) => {
    const el = stageRef.current;
    return el && el.clientWidth && el.clientHeight ? Math.min(el.clientWidth / w, el.clientHeight / h) : 1;
  };
  /** 무대 가운데 기준 좌표. */
  const at = (clientX: number, clientY: number) => {
    const r = stageRef.current!.getBoundingClientRect();
    return [clientX - r.left - r.width / 2, clientY - r.top - r.height / 2] as const;
  };
  const zoomBy = (factor: number) => setView((v) => zoomAround(v, factor, 0, 0));
  const actual = () => setView((v) => zoomAround(v, 1 / v.scale, 0, 0));
  const fitScreen = () => loaded && setView({ scale: fit(loaded.w, loaded.h), x: 0, y: 0 });

  // React의 onWheel은 passive라 막을 수 없어서 직접 겁니다(터치패드 집기는 ctrl+휠이라 막지 않으면 앱 화면 전체가 커짐).
  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      const [px, py] = at(e.clientX, e.clientY);
      setView((v) => zoomAround(v, Math.exp(-e.deltaY * (e.ctrlKey ? 0.01 : 0.002)), px, py));
    };
    el.addEventListener('wheel', onWheel, { passive: false });
    return () => el.removeEventListener('wheel', onWheel);
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.altKey || e.ctrlKey || e.metaKey || e.isComposing) return;
      // 위에 다른 창이 떠 있으면 그 창 몫입니다(Esc는 Modal이 닫음).
      const overlays = document.querySelectorAll('.overlay');
      if (overlays[overlays.length - 1] !== stageRef.current?.closest('.overlay')) return;
      if (e.target instanceof HTMLElement && e.target.closest('input, textarea, select, [contenteditable="true"]')) return;
      if (e.key === '+' || e.key === '=') zoomBy(STEP);
      else if (e.key === '-' || e.key === '_') zoomBy(1 / STEP);
      else if (e.key === '0') actual();
      else if ((e.key === 'ArrowLeft' || e.key === 'ArrowUp') && onPrev) onPrev();
      else if ((e.key === 'ArrowRight' || e.key === 'ArrowDown') && onNext) onNext();
      else return;
      e.preventDefault();
      e.stopPropagation();
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  });

  const onPointerDown = (e: PointerEvent<HTMLDivElement>) => {
    // 무대 안 단추(원본 받기)는 그대로 누르게 둡니다(잡으면 click이 무대로 감).
    if (e.button !== 0 || (e.target as HTMLElement).closest('button, a')) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    if (pointers.current.size === 0) press.current = { moved: 0, onImage: (e.target as HTMLElement).tagName === 'IMG' };
    pointers.current.set(e.pointerId, { x: e.clientX, y: e.clientY });
  };
  const onPointerMove = (e: PointerEvent<HTMLDivElement>) => {
    const last = pointers.current.get(e.pointerId);
    if (!last) return;
    const now = { x: e.clientX, y: e.clientY };
    const other = [...pointers.current].find(([id]) => id !== e.pointerId)?.[1];
    pointers.current.set(e.pointerId, now);
    press.current.moved += Math.abs(now.x - last.x) + Math.abs(now.y - last.y);
    if (!other) {
      setView((v) => ({ ...v, x: v.x + now.x - last.x, y: v.y + now.y - last.y }));
      return;
    }
    // 두 손가락: 가운데가 움직인 만큼 옮기고, 거리가 변한 만큼 그 가운데를 중심으로 확대합니다.
    const d0 = Math.hypot(last.x - other.x, last.y - other.y);
    const d1 = Math.hypot(now.x - other.x, now.y - other.y);
    const [px, py] = at((now.x + other.x) / 2, (now.y + other.y) / 2);
    const dx = (now.x - last.x) / 2;
    const dy = (now.y - last.y) / 2;
    setView((v) => zoomAround({ ...v, x: v.x + dx, y: v.y + dy }, d0 > 0 ? d1 / d0 : 1, px, py));
  };
  const onPointerUp = (e: PointerEvent<HTMLDivElement>) => {
    if (!pointers.current.delete(e.pointerId)) return;
    if (e.type === 'pointerup' && pointers.current.size === 0 && !press.current.onImage && press.current.moved < 4) onClose();
  };

  return (
    <div className="zoom-view">
      <div
        ref={stageRef}
        className="zoom-stage"
        onPointerDown={onPointerDown}
        onPointerMove={onPointerMove}
        onPointerUp={onPointerUp}
        onPointerCancel={onPointerUp}
        onDoubleClick={(e) => {
          if (!loaded) return;
          // 100%면 화면에 맞추고, 아니면 누른 자리를 100%로.
          const [px, py] = at(e.clientX, e.clientY);
          setView((v) => (Math.abs(v.scale - 1) < 0.01 ? { scale: fit(loaded.w, loaded.h), x: 0, y: 0 } : zoomAround(v, 1 / v.scale, px, py)));
        }}
      >
        {src && (
          <img
            key={src}
            className="zoom-img"
            src={src}
            alt={alt}
            decoding="async"
            draggable={false}
            style={
              loaded
                ? {
                    width: loaded.w,
                    height: loaded.h,
                    transform: `translate(${view.x - (loaded.w * view.scale) / 2}px, ${view.y - (loaded.h * view.scale) / 2}px) scale(${view.scale})`,
                  }
                : { visibility: 'hidden' }
            }
            onLoad={(e) => {
              const w = e.currentTarget.naturalWidth || 1;
              const h = e.currentTarget.naturalHeight || 1;
              setNat({ src, w, h });
              setView({ scale: actualSize ? 1 : Math.min(1, fit(w, h)), x: 0, y: 0 });
            }}
            onError={onError}
          />
        )}
        {!loaded && <div className="zoom-center">{children}</div>}
      </div>
      <div className="zoom-tools">
        <button type="button" className="icon-btn" title={`${t('축소')} (-)`} disabled={!loaded} onClick={() => zoomBy(1 / STEP)}>
          <Minus size={18} />
        </button>
        <button type="button" className="zoom-percent" title={`${t('실제 크기')} (0)`} disabled={!loaded} onClick={actual}>
          {loaded ? `${Math.round(view.scale * 100)}%` : '–'}
        </button>
        <button type="button" className="icon-btn" title={`${t('확대')} (+)`} disabled={!loaded} onClick={() => zoomBy(STEP)}>
          <Plus size={18} />
        </button>
        <button type="button" className="icon-btn" title={t('화면에 맞추기')} disabled={!loaded} onClick={fitScreen}>
          <Maximize size={18} />
        </button>
        <button type="button" className="icon-btn" title={t('닫기')} onClick={onClose}>
          <X size={20} />
        </button>
      </div>
      {onPrev && (
        <button type="button" className="zoom-nav prev" title={`${t('이전 이미지')} (← ↑)`} onClick={onPrev}>
          <ChevronLeft size={28} />
        </button>
      )}
      {onNext && (
        <button type="button" className="zoom-nav next" title={`${t('다음 이미지')} (→ ↓)`} onClick={onNext}>
          <ChevronRight size={28} />
        </button>
      )}
      {(caption || counter) && (
        <div className="zoom-caption">
          {counter && <span className="zoom-counter">{counter}</span>}
          {caption}
        </div>
      )}
    </div>
  );
}
