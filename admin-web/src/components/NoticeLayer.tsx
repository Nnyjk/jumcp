import { createPortal } from 'react-dom'
import { InfoBar } from './InfoBar'
import type { Notice } from '../notice'

/**
 * 页面级提示浮层：portal 到最后一个打开的原生 <dialog>，否则 body。
 * <dialog> 在浏览器 top layer，页面流里的提示会被它整体盖住；
 * 弹窗内触发的写失败提示必须投进该弹窗，才能浮在弹窗之上可见。
 */
export function NoticeLayer({
  notice,
  onDismiss,
}: {
  notice: Notice | undefined
  onDismiss: () => void
}) {
  if (notice === undefined) return null

  const openDialogs = document.querySelectorAll<HTMLDialogElement>('dialog[open]')
  const target = openDialogs.item(openDialogs.length - 1) ?? document.body

  return createPortal(
    <div className="notice-layer">
      <InfoBar
        severity={notice.severity}
        title={notice.title}
        description={notice.description}
        meta={notice.meta}
      >
        <button type="button" className="btn btn-subtle btn-sm" onClick={onDismiss}>
          关闭
        </button>
      </InfoBar>
    </div>,
    target,
  )
}
