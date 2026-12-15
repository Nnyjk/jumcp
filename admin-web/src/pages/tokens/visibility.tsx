import { Link, useParams } from 'react-router-dom'
import { useQueries, useQuery } from '@tanstack/react-query'
import {
  fetchAccessTokens,
  fetchCapabilities,
  fetchGroupExposure,
  fetchToolStats,
  fetchUpstreams,
} from '../../api/admin'
import { useGroupsQuery, useRolesQuery, indexGroups, indexRoles, groupLabel, roleLabel } from '../../api/queries'
import type { CapabilityItem, ToolStatsRow } from '../../api/types'
import { Badge } from '../../components/Badge'
import { BackButton } from '../../components/BackButton'
import { Card } from '../../components/Card'
import { DataTable } from '../../components/DataTable'
import { DetailField, DetailGrid } from '../../components/DetailGrid'
import { EntityLink } from '../../components/EntityLink'
import { EmptyState, ErrorState, LoadingState, PageShell } from '../../components/PageShell'
import { DASH, formatDateTime } from '../../format'
import { STATUS_LABEL, STATUS_TONE, TOKEN_STATUS_LABEL } from '../../labels'
import { paths, useBackTarget } from '../../navigation'
import '../../styles/visibility.css'

/**
 * 令牌可见性预览：按「令牌状态 → 组 → 上游启用/暴露 → 能力生命周期 → discoverable/callable」
 * 逐门解释当前能看到什么。读取管理面台账与组暴露缓存，不触发上游探测。
 */
export default function TokenVisibilityPage() {
  const { id = '' } = useParams()
  const back = useBackTarget(paths.token(id))
  const tokensQuery = useQuery({
    queryKey: ['access-tokens'],
    queryFn: ({ signal }) => fetchAccessTokens(signal),
  })
  const groupsQuery = useGroupsQuery()
  const rolesQuery = useRolesQuery()
  const upstreamsQuery = useQuery({
    queryKey: ['upstreams'],
    queryFn: ({ signal }) => fetchUpstreams(signal),
  })
  const token = tokensQuery.data?.items.find((item) => item.id === id)
  const tokenGroups = token?.groups ?? []
  const groupIndex = indexGroups(groupsQuery.data)
  const roleIndex = indexRoles(rolesQuery.data)

  const exposureQueries = useQueries({
    queries: tokenGroups.map((code) => ({
      queryKey: ['group-exposure', code],
      queryFn: ({ signal }: { signal: AbortSignal }) => fetchGroupExposure(code, signal),
      enabled: token !== undefined,
    })),
  })
  const capabilitiesQuery = useQuery({
    queryKey: ['capabilities', { scope: 'visibility', token: id }],
    queryFn: ({ signal }) => fetchAllCapabilities(signal),
    enabled: token !== undefined,
  })
  const statsQuery = useQuery({
    queryKey: ['tool-stats', { window: 1, scope: 'visibility' }],
    queryFn: ({ signal }) => fetchToolStats(1, signal),
    enabled: token !== undefined,
  })
  const exposureError = exposureQueries.find((query) => query.isError)?.error

  if (tokensQuery.isPending) {
    return (
      <PageShell>
        <LoadingState rows={6} label="正在加载访问令牌" />
      </PageShell>
    )
  }

  if (tokensQuery.isError) {
    return (
      <PageShell>
        <Card title="可见性预览">
          <ErrorState error={tokensQuery.error} />
        </Card>
      </PageShell>
    )
  }

  if (token === undefined) {
    return (
      <PageShell>
        <Link className="btn btn-secondary btn-sm" to={paths.tokens()}>
          ← 返回访问令牌
        </Link>
        <Card title="可见性预览">
          <EmptyState hint={`访问令牌 ${id} 不存在，或已被删除。`} />
        </Card>
      </PageShell>
    )
  }

  const upstreamEnabled = new Map(
    (upstreamsQuery.data?.items ?? []).map((item) => [item.id, item.enabled]),
  )
  const builtinRows: ToolStatsRow[] = (statsQuery.data?.tools ?? []).filter(
    (row) => row.source === 'builtin' && tokenGroups.includes(row.group),
  )
  const builtinIds = new Set(builtinRows.map((row) => row.id))
  const managedInScope = (capabilitiesQuery.data ?? []).filter(
    (capability) => tokenGroups.includes(capability.group) && !builtinIds.has(capability.id),
  )
  const visibleCapabilities = managedInScope.filter(
    (capability) => capability.status === 'published' && capability.discoverable,
  )
  const blockedCapabilities = managedInScope.filter(
    (capability) => !(capability.status === 'published' && capability.discoverable),
  )

  const upstreamRows: UpstreamVisibilityRow[] = []
  const seenUpstreamTools = new Set<string>()
  tokenGroups.forEach((group, index) => {
    const exposure = exposureQueries[index]?.data
    for (const tool of exposure?.tools ?? []) {
      if (!tool.visible || tool.orphaned) continue
      if (tool.admin_only && group !== 'admin') continue
      if (upstreamEnabled.get(tool.upstream_id) !== true) continue
      if (seenUpstreamTools.has(tool.exposed)) continue
      seenUpstreamTools.add(tool.exposed)
      upstreamRows.push({
        id: tool.exposed,
        upstreamId: tool.upstream_id,
        exposed: tool.exposed,
        group,
        tool: tool.tool,
      })
    }
  })

  const rows: VisibilityRow[] = [
    ...builtinRows.map((row) => ({ kind: 'builtin' as const, row })),
    ...visibleCapabilities.map((capability) => ({ kind: 'capability' as const, capability })),
    ...upstreamRows.map((row) => ({ kind: 'upstream' as const, row })),
  ]
  const tokenReady = token.status === 'active'
  const groupsReady = tokenGroups.length > 0

  const columns = [
    {
      key: 'tool',
      header: '工具',
      mono: true,
      cell: (row: VisibilityRow) => {
        if (row.kind === 'builtin') {
          return <EntityLink kind="capability" id={row.row.id}>{row.row.id}</EntityLink>
        }
        if (row.kind === 'capability') {
          return <EntityLink kind="capability" id={row.capability.id}>{row.capability.id}</EntityLink>
        }
        return <EntityLink kind="upstream" id={row.row.upstreamId}>{row.row.exposed}</EntityLink>
      },
    },
    {
      key: 'source',
      header: '来源',
      width: '92px',
      cell: (row: VisibilityRow) =>
        row.kind === 'builtin' ? (
          <Badge tone="neutral">内置</Badge>
        ) : row.kind === 'capability' ? (
          <Badge tone="accent">受管能力</Badge>
        ) : (
          <Badge tone="success">上游工具</Badge>
        ),
    },
    {
      key: 'group',
      header: '组',
      width: '150px',
      cell: (row: VisibilityRow) => {
        const code =
          row.kind === 'builtin'
            ? row.row.group
            : row.kind === 'capability'
              ? row.capability.group
              : row.row.group
        return <EntityLink kind="group" id={code}>{groupLabel(groupIndex, code)}</EntityLink>
      },
    },
    {
      key: 'callable',
      header: '可调用',
      width: '100px',
      cell: (row: VisibilityRow) => {
        const callable =
          row.kind === 'builtin'
            ? true
            : row.kind === 'capability'
              ? row.capability.callable
              : true
        return (
          <Badge tone={callable ? 'success' : 'warning'}>
            {callable ? '可调用' : '仅发现'}
          </Badge>
        )
      },
    },
    {
      key: 'detail',
      header: '说明',
      wrap: true,
      cell: (row: VisibilityRow) => {
        if (row.kind === 'builtin') {
          return `${row.row.category ?? '内置'} · 组 basic/admin 按令牌组显式放行`
        }
        if (row.kind === 'capability') {
          return `${STATUS_LABEL[row.capability.status]} · discoverable=true${
            row.capability.callable ? ' · callable=true' : ' · callable=false'
          }`
        }
        return `上游原始工具 ${row.row.tool} · 组暴露矩阵命中`
      },
    },
  ]

  const blockedColumns = [
    {
      key: 'id',
      header: '能力',
      mono: true,
      cell: (capability: CapabilityItem) => (
        <EntityLink kind="capability" id={capability.id}>{capability.id}</EntityLink>
      ),
    },
    {
      key: 'group',
      header: '组',
      width: '150px',
      cell: (capability: CapabilityItem) => (
        <EntityLink kind="group" id={capability.group}>
          {groupLabel(groupIndex, capability.group)}
        </EntityLink>
      ),
    },
    {
      key: 'status',
      header: '生命周期',
      width: '110px',
      cell: (capability: CapabilityItem) => (
        <Badge tone={STATUS_TONE[capability.status] ?? 'neutral'}>
          {STATUS_LABEL[capability.status] ?? capability.status}
        </Badge>
      ),
    },
    {
      key: 'reason',
      header: '被挡原因',
      wrap: true,
      cell: (capability: CapabilityItem) => capabilityBlockReason(capability),
    },
  ]

  return (
    <PageShell>
      <BackButton label={back.label} onClick={back.onClick} />

      <Card
        title={`可见性预览 · ${token.name}`}
        subtitle={`${token.token_prefix} · 组 ${tokenGroups.length} 个 · 可见工具 ${rows.length} 个`}
        actions={
          <Link className="btn btn-secondary btn-sm" to={paths.token(token.id)}>
            令牌详情
          </Link>
        }
      >
        <DetailGrid>
          <DetailField label="令牌 ID" mono title={token.id}>
            {token.id}
          </DetailField>
          <DetailField label="状态" title={token.status}>
            <Badge tone={STATUS_TONE[token.status] ?? 'neutral'} dot>
              {TOKEN_STATUS_LABEL[token.status] ?? token.status}
            </Badge>
          </DetailField>
          <DetailField label="角色" title={token.role}>
            {roleLabel(roleIndex, token.role)}
          </DetailField>
          <DetailField label="授权组" title={token.groups.join(', ')}>
            {token.groups.length === 0 ? (
              DASH
            ) : (
              <span className="visibility-groups">
                {token.groups.map((code) => (
                  <EntityLink kind="group" id={code} key={code}>
                    {groupLabel(groupIndex, code)}
                  </EntityLink>
                ))}
              </span>
            )}
          </DetailField>
          <DetailField label="调用者" mono>
            {token.caller}
          </DetailField>
          <DetailField label="最近使用">
            {formatDateTime(token.last_used_at)}
          </DetailField>
          <DetailField label="到期时间">
            {token.expires_at === null ? '永不过期' : formatDateTime(token.expires_at)}
          </DetailField>
        </DetailGrid>
      </Card>

      <Card title="五道门" subtitle="按顺序解析；任何一道不通过，工具就不会出现在该令牌的 tools/list 里">
        <ol className="visibility-gates">
          <Gate
            ok={tokenReady}
            label="① 令牌状态"
            value={TOKEN_STATUS_LABEL[token.status] ?? token.status}
            hint="已撤销或已过期的令牌不能调用任何工具；预览仍展示授权范围。"
          />
          <Gate
            ok={groupsReady}
            label="② 授权组"
            value={`${tokenGroups.length} 个组`}
            hint="令牌组是硬上限；请求头只能在其中收窄，角色默认组不会把组扩回来。"
          />
          <Gate
            ok={upstreamRows.length > 0}
            empty={upstreamRows.length === 0 && !upstreamsQuery.isPending}
            label="③ 上游启用与组暴露"
            value={`${upstreamRows.length} 个上游工具`}
            hint="上游必须启用，且至少一个令牌组在暴露矩阵里授予或 include 该工具。"
          />
          <Gate
            ok={visibleCapabilities.length > 0 || capabilitiesQuery.isPending}
            empty={visibleCapabilities.length === 0 && !capabilitiesQuery.isPending}
            label="④ 能力生命周期"
            value={`${visibleCapabilities.length} 个可见`}
            hint="受管能力必须 published；draft/review/deprecated 只留在管理面。"
          />
          <Gate
            ok={rows.length > 0 || capabilitiesQuery.isPending || statsQuery.isPending}
            label="⑤ 发现与调用"
            value={`${rows.length} 个可见 · ${visibleCapabilities.filter((item) => item.callable).length + builtinRows.length + upstreamRows.length} 个可调用`}
            hint="discoverable 决定能否被检索/下发；callable 决定能否被调用，两者可以不同。"
          />
        </ol>
        <p className="hint">
          解析基于管理面台账、组暴露缓存与上游启用状态；上游工具以最近一次缓存为准，本页不触发探测。
        </p>
      </Card>

      <Card
        title="可见工具"
        subtitle="这些工具会出现在该令牌的 tools/list 中"
        actions={statsQuery.isFetching || capabilitiesQuery.isFetching ? <Badge tone="neutral">加载中</Badge> : undefined}
      >
        {(capabilitiesQuery.isPending || statsQuery.isPending || exposureQueries.some((query) => query.isPending)) && (
          <LoadingState rows={6} label="正在解析可见工具" />
        )}
        {(capabilitiesQuery.isError ||
          statsQuery.isError ||
          upstreamsQuery.isError ||
          exposureError !== undefined) && (
          <ErrorState
            error={
              capabilitiesQuery.error ?? statsQuery.error ?? upstreamsQuery.error ?? exposureError
            }
          />
        )}
        {!capabilitiesQuery.isPending &&
          !statsQuery.isPending &&
          !capabilitiesQuery.isError &&
          !statsQuery.isError &&
          exposureError === undefined &&
          rows.length === 0 && (
            <EmptyState hint="该令牌当前看不到任何工具：先确认令牌组、上游启用/暴露与能力生命周期。" />
          )}
        {rows.length > 0 && (
          <DataTable
            label="令牌可见工具"
            meta={`共 ${rows.length} 个 · 内置 ${builtinRows.length} · 受管 ${visibleCapabilities.length} · 上游 ${upstreamRows.length}`}
            columns={columns}
            rows={rows}
            rowKey={(row) =>
              row.kind === 'builtin'
                ? `builtin:${row.row.id}`
                : row.kind === 'capability'
                  ? `capability:${row.capability.id}`
                  : `upstream:${row.row.exposed}`
            }
            minWidth="880px"
          />
        )}
      </Card>

      <Card
        title="被挡在外"
        subtitle="组匹配但生命周期或发现开关未通过；修改后回到本页可复核"
      >
        {blockedCapabilities.length === 0 ? (
          <EmptyState hint="没有组内但被生命周期/可见性挡住的能力。" />
        ) : (
          <DataTable
            label="被挡在外的能力"
            meta={`共 ${blockedCapabilities.length} 个`}
            columns={blockedColumns}
            rows={blockedCapabilities}
            rowKey={(capability) => capability.id}
            minWidth="760px"
          />
        )}
      </Card>
    </PageShell>
  )
}

function Gate({
  ok,
  empty = false,
  label,
  value,
  hint,
}: {
  ok: boolean
  empty?: boolean
  label: string
  value: string
  hint: string
}) {
  const state = ok ? 'visibility-gate-ok' : empty ? 'visibility-gate-empty' : ''
  return (
    <li className={`visibility-gate ${state}`.trim()}>
      <div className="visibility-gate-head">
        <strong>{label}</strong>
        <span>{value}</span>
      </div>
      <p>{hint}</p>
    </li>
  )
}

function capabilityBlockReason(capability: CapabilityItem): string {
  if (capability.status !== 'published') {
    return `生命周期为 ${STATUS_LABEL[capability.status] ?? capability.status}，还未发布`
  }
  if (!capability.discoverable) return 'published，但 discoverable=false：不会出现在发现面'
  return DASH
}

interface UpstreamVisibilityRow {
  id: string
  upstreamId: string
  exposed: string
  group: string
  tool: string
}

type VisibilityRow =
  | { kind: 'builtin'; row: ToolStatsRow }
  | { kind: 'capability'; capability: CapabilityItem }
  | { kind: 'upstream'; row: UpstreamVisibilityRow }

/** 能力台账分页读取到 total：预览要判断「同组内还有没有被挡的能力」，不能只看第一页。 */
async function fetchAllCapabilities(signal: AbortSignal): Promise<CapabilityItem[]> {
  const items: CapabilityItem[] = []
  let offset = 0
  let total = 0
  do {
    const page = await fetchCapabilities({}, offset, signal)
    items.push(...page.items)
    total = page.total
    if (page.items.length === 0) break
    offset += page.items.length
  } while (items.length < total)
  return items
}
