import { useLocation, useNavigate } from 'react-router-dom'

/** 能力档案分栏；与页面内的 tab 序列一一对应，同时是 URL 参数 `tab` 的取值。 */
export type DossierTab = 'overview' | 'definition' | 'versions' | 'approval' | 'calls' | 'audit'

export interface QueryValues {
  [key: string]: string | number | undefined | null
}

/** 只写非空值：空串表示“这一维不筛选”，不出现在 URL 里。 */
export function withQuery(path: string, query: QueryValues = {}): string {
  const params = new URLSearchParams()
  for (const [key, value] of Object.entries(query)) {
    if (value === undefined || value === null || value === '') continue
    params.set(key, String(value))
  }
  const search = params.toString()
  return search === '' ? path : `${path}?${search}`
}

/** 实体页地址的唯一来源：全站链接与“返回来源”都从这里拼，避免各页各写一套路径。 */
export const paths = {
  dashboard: '/',
  tools: (query: QueryValues = {}) => withQuery('/tools', query),
  capability: (id: string, tab?: DossierTab) =>
    withQuery(`/capabilities/${encodeURIComponent(id)}`, { tab }),
  groups: (query: QueryValues = {}) => withQuery('/groups', query),
  group: (code: string) => `/groups/${encodeURIComponent(code)}`,
  tokens: (query: QueryValues = {}) => withQuery('/tokens', query),
  token: (id: string) => `/tokens/${encodeURIComponent(id)}`,
  tokenVisibility: (id: string) => `/tokens/${encodeURIComponent(id)}/visibility`,
  upstreams: (query: QueryValues = {}) => withQuery('/upstreams', query),
  upstream: (id: string) => `/upstreams/${encodeURIComponent(id)}`,
  audit: (query: QueryValues = {}) => withQuery('/audit', query),
}

/** 返回按钮文案按目标路由取页面名，同一份映射也用于侧栏标题。 */
export function routeLabel(path: string): string {
  const clean = path.split('?')[0] ?? ''
  if (clean.startsWith('/capabilities/')) return '工具台账'
  if (clean.startsWith('/groups/')) return '组详情'
  if (clean.startsWith('/tokens/')) return '令牌详情'
  if (clean.startsWith('/upstreams/')) return '上游详情'
  if (clean === '/tools') return '工具台账'
  if (clean === '/groups') return '组维护'
  if (clean === '/tokens') return '访问令牌'
  if (clean === '/upstreams') return 'MCP 接入'
  if (clean === '/audit') return '审计'
  if (clean === '/settings') return '系统设置'
  if (clean === '/admins') return '账户管理'
  return '工作台'
}

/**
 * 详情页返回：链接跳转时带 `state.from`，返回回到真正的来源（含筛选条件）；
 * 直接打开详情页（刷新、分享、新标签）没有来源，回落到该实体列表页。
 */
export function useBackTarget(fallback: string) {
  const navigate = useNavigate()
  const location = useLocation()
  const state = location.state as { from?: string } | null
  const from = state?.from ?? fallback
  return {
    label: `返回${routeLabel(from)}`,
    onClick: () => navigate(from, { replace: true }),
  }
}

export type EntityKind = 'capability' | 'group' | 'token' | 'upstream'

export function entityPath(
  kind: EntityKind,
  id: string,
  options: { tab?: DossierTab | undefined } = {},
): string {
  switch (kind) {
    case 'capability':
      return paths.capability(id, options.tab)
    case 'group':
      return paths.group(id)
    case 'token':
      return paths.token(id)
    case 'upstream':
      return paths.upstream(id)
  }
}
