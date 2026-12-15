import type { ReactNode } from 'react'
import type { AuditObjectType } from '../api/types'
import { EntityLink } from './EntityLink'

/**
 * 审计对象引用：把 object_type + object_id 映射到对应实体页。
 * 无实体页的对象类型（catalog/request/admin_user/session）原样显示文本，不做假链接。
 */
export function AuditObjectLink({
  type,
  id,
  children,
}: {
  type: AuditObjectType | undefined
  id: string
  children: ReactNode
}) {
  switch (type) {
    case 'capability':
    case 'template':
    case 'tool':
      return (
        <EntityLink kind="capability" id={id}>
          {children}
        </EntityLink>
      )
    case 'group':
      return (
        <EntityLink kind="group" id={id}>
          {children}
        </EntityLink>
      )
    case 'token':
      return (
        <EntityLink kind="token" id={id}>
          {children}
        </EntityLink>
      )
    case 'upstream':
      return (
        <EntityLink kind="upstream" id={id}>
          {children}
        </EntityLink>
      )
    default:
      return <>{children}</>
  }
}
