import { useMemo, useState } from 'react'
import { Link, useParams } from 'react-router-dom'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import { fetchAccessTokens, fetchCapabilities, fetchGroupExposure } from '../../api/admin'
import { GROUPS_KEY, indexGroups, indexRoles, useGroupsQuery, useRolesQuery } from '../../api/queries'
import { Badge, LifecycleBadge, RiskBadge } from '../../components/Badge'
import { BackButton } from '../../components/BackButton'
import { Card } from '../../components/Card'
import { DataTable, type DataTableColumn } from '../../components/DataTable'
import { DetailField, DetailGrid } from '../../components/DetailGrid'
import { NoticeLayer } from '../../components/NoticeLayer'
import { EmptyState, ErrorState, LoadingState, PageShell } from '../../components/PageShell'
import { DASH, formatDateTime } from '../../format'
import { GROUP_SOURCE_LABEL, STATUS_TONE, TOKEN_STATUS_LABEL } from '../../labels'
import { EntityLink } from '../../components/EntityLink'
import { paths, useBackTarget } from '../../navigation'
import type { Notice } from '../../notice'
import type { AccessTokenItem, CapabilityItem } from '../../api/types'
import { ExposureDialog } from './ExposureDialog'
import { GroupForm } from './GroupForm'

/**
 * 组详情：把此前散在「组列表计数 / 工具台账筛选 / 令牌列表」的同一组数据收在一页。
 * 组定义只读展示，写操作（改定义、暴露矩阵）仍复用列表页的弹窗，避免两套表单。
 */
export default function GroupDetailPage() {
  const { code = '' } = useParams()
  const queryClient = useQueryClient()
  const back = useBackTarget('/groups')
  const [notice, setNotice] = useState<Notice | undefined>(undefined)
  const [editing, setEditing] = useState(false)
  const [exposing, setExposing] = useState(false)

  const groupsQuery = useGroupsQuery()
  const rolesQuery = useRolesQuery()
  const tokensQuery = useQuery({
    queryKey: ['access-tokens'],
    queryFn: ({ signal }) => fetchAccessTokens(signal),
  })
  const capabilitiesQuery = useQuery({
    queryKey: ['capabilities', { group: code }],
    queryFn: ({ signal }) => fetchCapabilities({ group: code }, 0, signal),
    enabled: code !== '',
  })
  const exposureQuery = useQuery({
    queryKey: ['group-exposure', code],
    queryFn: ({ signal }) => fetchGroupExposure(code, signal),
    enabled: code !== '',
  })

  const group = useMemo(() => indexGroups(groupsQuery.data).get(code), [groupsQuery.data, code])
  const roleIndex = useMemo(() => indexRoles(rolesQuery.data), [rolesQuery.data])
  const capabilities = capabilitiesQuery.data?.items ?? []
  const tokens = (tokensQuery.data?.items ?? []).filter((item) => item.groups.includes(code))
  const grantedUpstreams = (exposureQuery.data?.upstreams ?? []).filter((item) => item.granted)

  const refresh = () => {
    void queryClient.invalidateQueries({ queryKey: GROUPS_KEY })
    void queryClient.invalidateQueries({ queryKey: ['tool-stats'] })
    void queryClient.invalidateQueries({ queryKey: ['access-tokens'] })
    void queryClient.invalidateQueries({ queryKey: ['capabilities'] })
    void queryClient.invalidateQueries({ queryKey: ['group-exposure', code] })
  }

  const capabilityColumns: Array<DataTableColumn<CapabilityItem>> = [
    {
      key: 'id',
      header: '能力',
      mono: true,
      width: '260px',
      cell: (row) => <EntityLink kind="capability" id={row.id} />,
    },
    {
      key: 'status',
      header: '生命周期',
      width: '96px',
      cell: (row) => <LifecycleBadge status={row.status} />,
    },
    {
      key: 'risk',
      header: '风险',
      width: '80px',
      cell: (row) => <RiskBadge risk={row.risk} />,
    },
    {
      key: 'visibility',
      header: '可见性',
      width: '132px',
      cell: (row) => (
        <Badge title={`discoverable=${row.discoverable} callable=${row.callable}`}>
          {row.discoverable ? '可发现' : '不可发现'} · {row.callable ? '可调用' : '不可调用'}
        </Badge>
      ),
    },
    {
      key: 'version',
      header: '版本',
      numeric: true,
      width: '72px',
      cell: (row) => `v${row.version}`,
    },
    {
      key: 'changed',
      header: '最近变更',
      mono: true,
      width: '168px',
      cell: (row) => formatDateTime(row.last_changed_at),
    },
  ]

  const tokenColumns: Array<DataTableColumn<AccessTokenItem>> = [
    {
      key: 'name',
      header: '令牌',
      width: '220px',
      cell: (row) => (
        <span className="cell-stack">
          <EntityLink kind="token" id={row.id}>{row.name}</EntityLink>
          <span className="cell-sub mono">{row.token_prefix}</span>
        </span>
      ),
    },
    {
      key: 'status',
      header: '状态',
      width: '96px',
      cell: (row) => (
        <Badge tone={STATUS_TONE[row.status] ?? 'neutral'}>
          {TOKEN_STATUS_LABEL[row.status] ?? row.status}
        </Badge>
      ),
    },
    {
      key: 'role',
      header: '角色',
      width: '140px',
      cell: (row) => roleIndex.get(row.role)?.name ?? row.role,
    },
    {
      key: 'last_used',
      header: '最近使用',
      mono: true,
      width: '168px',
      cell: (row) => formatDateTime(row.last_used_at),
    },
  ]

  if (groupsQuery.isPending) {
    return (
      <PageShell>
        <BackButton label={back.label} onClick={back.onClick} />
        <LoadingState rows={6} label="正在加载组详情" />
      </PageShell>
    )
  }

  if (groupsQuery.isError) {
    return (
      <PageShell>
        <BackButton label={back.label} onClick={back.onClick} />
        <Card title="组详情">
          <ErrorState error={groupsQuery.error} />
        </Card>
      </PageShell>
    )
  }

  if (group === undefined) {
    return (
      <PageShell>
        <BackButton label={back.label} onClick={back.onClick} />
        <Card title="组详情">
          <EmptyState hint={`组 ${code} 不存在，或已被删除。`} />
        </Card>
      </PageShell>
    )
  }

  return (
    <PageShell>
      <BackButton label={back.label} onClick={back.onClick} />
      <NoticeLayer notice={notice} onDismiss={() => setNotice(undefined)} />

      <Card
        title={`${group.name} · ${group.code}`}
        subtitle={
          group.source === 'managed'
            ? '受管组：定义可在管理台维护'
            : group.source === 'builtin'
              ? '内置组：名称与角色组合由后端内置定义，不可改'
              : '策略组：来自 config/policy.toml，不可在管理台编辑'
        }
        actions={
          <div className="row-actions">
            <button type="button" className="btn btn-secondary btn-sm" onClick={() => setExposing(true)}>
              暴露矩阵
            </button>
            {group.source === 'managed' && (
              <button type="button" className="btn btn-primary btn-sm" onClick={() => setEditing(true)}>
                编辑组
              </button>
            )}
          </div>
        }
      >
        <DetailGrid>
          <DetailField label="组 code" mono title={group.code}>
            {group.code}
          </DetailField>
          <DetailField label="来源" title={group.source}>
            {GROUP_SOURCE_LABEL[group.source] ?? group.source}
          </DetailField>
          <DetailField label="优先级">
            {group.priority}
          </DetailField>
          <DetailField label="最小预算">
            {group.min_budget}
          </DetailField>
          <DetailField label="关联角色" wide>
            {group.roles.length === 0 ? (
              DASH
            ) : (
              <span className="detail-badges">
                {group.roles.map((role) => (
                  <Badge key={role} title={role}>
                    {roleIndex.get(role)?.name ?? role}
                  </Badge>
                ))}
              </span>
            )}
          </DetailField>
          <DetailField label="引用计数">
            <Link to={paths.tools({ group: group.code })}>{group.capability_count} 个能力</Link>{' '}
            · <Link to={paths.tokens({ group: group.code })}>{group.token_count} 个令牌</Link>
          </DetailField>
        </DetailGrid>
      </Card>

      <Card
        title="组内能力"
        subtitle={`${capabilities.length} 个受管能力（按能力清单，不含内置工具）`}
        actions={
          <Link
            className="btn btn-secondary btn-sm"
            to={paths.tools({ group: group.code })}
            title="在工具台账中按该组筛选（含内置工具与调用统计）"
          >
            在工具台账中查看
          </Link>
        }
        flush
      >
        {capabilitiesQuery.isPending && <LoadingState rows={4} label="正在加载组内能力" />}
        {capabilitiesQuery.isError && <ErrorState error={capabilitiesQuery.error} />}
        {capabilitiesQuery.data !== undefined && capabilities.length === 0 && (
          <EmptyState hint="该组下暂无受管能力。新草案创建时可以选择是否归入本组。" />
        )}
        {capabilities.length > 0 && (
          <DataTable
            label={`组 ${group.code} 的能力`}
            columns={capabilityColumns}
            rows={capabilities}
            rowKey={(row) => row.id}
            minWidth="888px"
          />
        )}
      </Card>

      <Card
        title="引用该组的访问令牌"
        subtitle={`${tokens.length} 个访问令牌`}
        actions={
          <Link
            className="btn btn-secondary btn-sm"
            to={paths.tokens({ group: group.code })}
            title="在访问令牌页按该组筛选"
          >
            在令牌页中查看
          </Link>
        }
        flush
      >
        {tokensQuery.isPending && <LoadingState rows={4} label="正在加载访问令牌" />}
        {tokensQuery.isError && <ErrorState error={tokensQuery.error} />}
        {tokensQuery.data !== undefined && tokens.length === 0 && (
          <EmptyState hint="暂无访问令牌引用该组；生成令牌时勾选本组即可。" />
        )}
        {tokens.length > 0 && (
          <DataTable
            label={`组 ${group.code} 的访问令牌`}
            columns={tokenColumns}
            rows={tokens}
            rowKey={(row) => row.id}
            minWidth="760px"
          />
        )}
      </Card>

      <Card
        title="上游暴露"
        subtitle={`${grantedUpstreams.length} 台上游已授予本组；逐工具例外在暴露矩阵里维护`}
        actions={
          <button type="button" className="btn btn-secondary btn-sm" onClick={() => setExposing(true)}>
            管理暴露矩阵
          </button>
        }
      >
        {exposureQuery.isPending && <LoadingState rows={3} label="正在加载暴露矩阵" />}
        {exposureQuery.isError && <ErrorState error={exposureQuery.error} />}
        {exposureQuery.data !== undefined && grantedUpstreams.length === 0 && (
          <EmptyState hint="该组尚未被授予任何上游；调用方通过本组只能看到按组归属的能力与常驻元工具。" />
        )}
        {grantedUpstreams.length > 0 && (
          <ul className="gov-list">
            {grantedUpstreams.map((upstream) => (
              <li key={upstream.id} className="gov-item">
                <div className="gov-head">
                  <EntityLink kind="upstream" id={upstream.id} className="mono">
                    {upstream.name}
                  </EntityLink>
                  <Badge tone={upstream.enabled ? 'success' : 'neutral'} dot>
                    {upstream.enabled ? '已启用' : '已停用'}
                  </Badge>
                  <span className="gov-actor">{upstream.tool_count} 个工具</span>
                </div>
              </li>
            ))}
          </ul>
        )}
      </Card>

      {editing && (
        <GroupForm
          target={{ mode: 'edit', group }}
          roles={rolesQuery.data?.items ?? []}
          rolesLoading={rolesQuery.isPending}
          onClose={() => setEditing(false)}
          onSaved={(saved) => {
            setEditing(false)
            setNotice({
              severity: 'success',
              title: '组已更新',
              description: `组 ${saved.name}（${saved.code}）已保存。`,
              meta: undefined,
            })
            refresh()
          }}
        />
      )}

      {exposing && (
        <ExposureDialog
          code={group.code}
          name={group.name}
          onClose={() => setExposing(false)}
          onSaved={() => {
            setExposing(false)
            setNotice({
              severity: 'success',
              title: '暴露矩阵已更新',
              description: `组 ${group.name}（${group.code}）的上游授予与逐工具规则已保存。`,
              meta: undefined,
            })
            refresh()
          }}
        />
      )}
    </PageShell>
  )
}
