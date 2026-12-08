// 작은 모달: 확인, 이미지 크게 보기. (포럼 새 글은 포럼 화면 안의 작성 페이지: components/ForumCompose.tsx)

import { Download, Flame, ImageOff } from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';
import { isRenderableMime } from '../api/client';
import type { AttachmentView } from '../api/types';
import { useMediaSave, useSaveAttachment } from '../components/Attachment';
import { Spinner } from '../components/common';
import { ZoomImage } from '../components/ZoomImage';
import { useBlobUrl, useThumbUrl } from '../hooks/media';
import { t } from '../i18n';
import { formatBytes } from '../lib/format';
import { cx } from '../lib/misc';
import { plainName } from '../lib/text';
import { useStore, type AttachmentRef } from '../store/store';
import { Modal } from './Modal';

export function ConfirmModal({
  title,
  body,
  danger,
  confirmLabel,
  onConfirm,
  onClose,
}: {
  title: string;
  body: string;
  danger?: boolean;
  confirmLabel?: string;
  onConfirm: () => void | Promise<void>;
  onClose: () => void;
}) {
  const [busy, setBusy] = useState(false);
  return (
    <Modal
      title={title}
      onClose={onClose}
      size="sm"
      footer={
        <>
          <button type="button" className="btn ghost" onClick={onClose}>
            {t('취소')}
          </button>
          <button
            type="button"
            className={cx('btn', danger ? 'danger' : 'primary')}
            disabled={busy}
            onClick={async () => {
              setBusy(true);
              try {
                await onConfirm();
              } finally {
                setBusy(false);
                onClose();
              }
            }}
          >
            {busy && <Spinner size={14} />} {confirmLabel ?? t('확인')}
          </button>
        </>
      }
    >
      <p className="pre">{body}</p>
    </Modal>
  );
}

/** 메시지 하나의 넘겨 볼 이미지(올린 순서, 같은 블롭은 한 번). 첨부 카드가 그리는 이미지와 같은 규칙. */
export function messageImages(attachments: AttachmentView[]): AttachmentView[] {
  const seen = new Set<string>();
  return attachments.filter((a) => {
    if (!a.mime.startsWith('image/') || !isRenderableMime(a.mime) || seen.has(a.blob)) return false;
    seen.add(a.blob);
    return true;
  });
}

/**
 * 이미지 크게 보기(확대·축소·끌어 옮기기). 같은 메시지에 이미지가 여럿이면 ←/→로 넘겨 봅니다(후원 없이도). 휘발성이면 자기
 * blob: URL을 따로 만들고, 원본 메시지가 만료되면 스스로 닫힙니다.
 */
export function ImageModal({ att, onClose }: { att: AttachmentRef; onClose: () => void }) {
  // 채널 목록에 없는 곳(검색 결과)에서 연 일반 메시지 이미지는 그대로 둡니다. 휘발성은 목록에 있을 때만 보여 줍니다.
  const exists = useStore((s) => {
    const ch = s.channels[att.msgKey];
    return ch ? ch.messages.some((m) => m.id === att.messageId && !m.deleted) : !att.volatile;
  });
  const attachments = useStore((s) => s.channels[att.msgKey]?.messages.find((m) => m.id === att.messageId)?.attachments);
  const list = useMemo(() => messageImages(attachments ?? []), [attachments]);
  const [blob, setBlob] = useState(att.blob);
  // 그리지 못한 이미지(받은 줄 알았는데 지워짐 등)는 끝없이 돌지 않고 알립니다.
  const [broken, setBroken] = useState<string | null>(null);
  const index = list.findIndex((a) => a.blob === blob);
  // 목록에 없으면(검색 결과) 누른 이미지 하나만. 누를 수 있었으니 받아 둔 것입니다.
  const cur = index >= 0 ? list[index] : undefined;
  const progress = useStore((s) => s.blobProgress[blob]);
  const downloaded = !cur || cur.downloaded || (!!progress && progress.total > 0 && progress.have >= progress.total);
  const name = cur ? plainName(cur.name) : att.name;
  const src = useBlobUrl(exists && downloaded ? { space: att.space, blob, keyFrom: att.keyFrom, mime: cur?.mime ?? att.mime, volatile: att.volatile } : null);
  // 크게 본 이미지의 "다른 이름으로 저장"도 앱의 저장으로 잇습니다(첨부 카드와 같음).
  useMediaSave(src.url, useSaveAttachment(att.space, blob, att.keyFrom, name, att.volatile));
  // 메시지가 만료·삭제되면 바로 닫습니다.
  useEffect(() => {
    if (!exists) onClose();
  }, [exists, onClose]);
  if (!exists) return null;
  const many = cur && list.length > 1;
  const go = (d: number) => setBlob(list[(index + d + list.length) % list.length].blob);
  return (
    <Modal onClose={onClose} size="full" bare className="image-modal">
      <ZoomImage
        src={src.url}
        alt={name}
        counter={many ? `${index + 1} / ${list.length}` : undefined}
        onPrev={many ? () => go(-1) : undefined}
        onNext={many ? () => go(1) : undefined}
        onClose={onClose}
        onError={() => setBroken(blob)}
        caption={
          <>
            {att.volatile && (
              <span className="badge volatile">
                <Flame size={11} /> {t('휘발성')}
              </span>
            )}
            {name}
          </>
        }
      >
        {cur && !downloaded ? <PendingImage key={cur.blob} space={att.space} att={cur} volatile={att.volatile} /> : src.error || broken === blob ? <p>{src.error ?? t('불러오지 못했습니다')}</p> : <Spinner size={32} />}
      </ZoomImage>
    </Modal>
  );
}

/** 넘겨 온 이미지를 아직 받지 않았으면 썸네일과 '원본 받기'. 넘겼다는 이유로 받지 않습니다(보는 첨부가 멤버 기기에 드러나지 않게). */
function PendingImage({ space, att, volatile }: { space: string; att: AttachmentView; volatile: boolean }) {
  const client = useStore((s) => s.client);
  const call = useStore((s) => s.call);
  const progress = useStore((s) => s.blobProgress[att.blob]);
  const thumb = useThumbUrl(att.thumbnail_base64, volatile);
  const [asked, setAsked] = useState(false);
  const fetching = asked || (!!progress && progress.have < progress.total);
  const percent = progress && progress.total > 0 ? Math.round((progress.have / progress.total) * 100) : 0;
  const fetchBlob = async () => {
    if (client && (await call(client.call('blob.fetch', { space, blob: att.blob, priority: 200 }))) !== undefined) setAsked(true);
  };
  return (
    <div className="zoom-pending">
      {thumb ? <img src={thumb} alt="" draggable={false} /> : <ImageOff size={40} />}
      {fetching ? (
        <span>{t('받는 중 {percent}%{speed}', { percent, speed: '' })}</span>
      ) : (
        <button type="button" className="btn primary" onClick={() => void fetchBlob()}>
          <Download size={14} /> {t('원본 받기 · {size}', { size: formatBytes(att.size) })}
        </button>
      )}
    </div>
  );
}
