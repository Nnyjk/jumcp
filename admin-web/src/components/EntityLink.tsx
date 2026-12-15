import type { ReactNode } from 'react'
import { Link, useLocation } from 'react-router-dom'
import { entityPath, type DossierTab, type EntityKind } from '../navigation'

/**
 * 实体引用链接：表格里的裸 ID 一律用它替换。
 * 带上 `from`，详情页的返回按钮才知道回到哪个页面（含当前筛选）。
 */
export function EntityLink({
  kind,
  id,
  tab,
  title,
  className,
  ariaLabel,
  children,
}: {
  kind: EntityKind
  id: string
  tab?: DossierTab | undefined
  title?: string | undefined
  className?: string | undefined
  ariaLabel?: string | undefined
  children?: ReactNode
}) {
  const location = useLocation()
  const to = entityPath(kind, id, { tab })
  return (
    <Link
      to={to}
      state={{ from: location.pathname + location.search }}
      title={title ?? to}
      className={className}
      aria-label={ariaLabel}
    >
      {children ?? id}
    </Link>
  )
}
