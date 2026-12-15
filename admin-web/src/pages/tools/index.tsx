import { useEffect, useMemo, useRef, useState } from 'react'
import { gsap } from 'gsap'
import { Link, useLocation, useSearchParams } from 'react-router-dom'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import { fetchToolStats } from '../../api/admin'
import { groupLabel, indexGroups, useGroupsQuery } from '../../api/queries'
import type { CapabilityRisk, ToolHealth, ToolSource, ToolStatsRow } from '../../api/types'
import {
  CategoryBadge,
  HealthBadge,
  LifecycleBadge,
  OutcomeBadge,
  RiskBadge,
  Badge,
} from '../../components/Badge'
import { Card } from '../../components/Card'
import { DataTable, type DataTableColumn } from '../../components/DataTable'
import { Modal } from '../../components/Modal'
import { AuditScopeNote } from '../../components/ScopeNote'
import { NoticeLayer } from '../../components/NoticeLayer'
import { InfoBar } from '../../components/InfoBar'
import { noticeFromError, type Notice } from '../../notice'
import { EmptyState, ErrorState, LoadingState, PageShell } from '../../components/PageShell'
import { MOTION_DURATION, MOTION_EASE, useGsapScope } from '../../motion/useGsap'
import { DASH, formatDateTime, formatPercent } from '../../format'
import {
  TOOL_KIND_LABEL,
  toolGroupLabel as groupCodeLabel,
  visibilityText,
} from '../../labels'
import { EntityLink } from '../../components/EntityLink'
import { paths } from '../../navigation'
import { WINDOW_OPTIONS } from '../../constants'
import { CreateCapabilityForm } from './CreateCapabilityForm'
import { ToolFilterBar } from './ToolFilterBar'
import { HEALTH_OPTIONS, RISK_OPTIONS, SOURCE_OPTIONS, filterTools } from './toolFormat'


export default function ToolsPage() {
  const queryClient = useQueryClient()
  const location = useLocation()
  const [searchParams, setSearchParams] = useSearchParams()
  /** 分栏、时间窗与全部筛选条件都在 URL 里：从组页/审计页跳进来或刷新都能还原同一屏。 */
  const tab: ToolSource = searchParams.get('tab') === 'builtin' ? 'builtin' : 'managed'
  const windowParam = Number(searchParams.get('window'))
  const windowDays = (WINDOW_OPTIONS as readonly number[]).includes(windowParam) ? windowParam : 7
  const healthParam = searchParams.get('health') ?? ''
  const health: '' | ToolHealth = HEALTH_OPTIONS.some((option) => option.value === healthParam)
    ? (healthParam as '' | ToolHealth)
    : ''
  const riskParam = searchParams.get('risk') ?? ''
  const risk: '' | CapabilityRisk = RISK_OPTIONS.some((option) => option.value === riskParam)
    ? (riskParam as '' | CapabilityRisk)
    : ''
  const category = searchParams.get('category') ?? ''
  const status = searchParams.get('status') ?? ''
  const groupFilter = searchParams.get('group') ?? ''
  const [q, setQ] = useState('')
  const [createOpen, setCreateOpen] = useState(false)
  const [notice, setNotice] = useState<Notice | undefined>(undefined)

  const setParam = (key: string, value: string | number) => {
    const next = new URLSearchParams(searchParams)
    if (value === '') next.delete(key)
    else next.set(key, String(value))
    setSearchParams(next, { replace: true })
  }

  const statsQuery = useQuery({
    queryKey: ['tool-stats', windowDays],
    queryFn: ({ signal }) => fetchToolStats(windowDays, signal),
  })

  const groupsQuery = useGroupsQuery()
  const groups = groupsQuery.data?.items ?? []
  const groupIndex = useMemo(() => indexGroups(groupsQuery.data), [groupsQuery.data])

  const allTools = useMemo(() => statsQuery.data?.tools ?? [], [statsQuery.data])
  const builtinCount = allTools.filter((row) => row.source === 'builtin').length
  const managedCount = allTools.length - builtinCount

  const rows = useMemo(
    () =>
      filterTools(
        allTools,
        {
          source: tab,
          health,
          risk,
          category,
          group: groupFilter,
          // 内置工具没有生命周期字段，分栏切到内置时忽略残留的 status，避免整表为空。
          status: tab === 'managed' ? status : '',
          q,
        },
        groupIndex,
      ),
    [allTools, tab, health, risk, category, q, groupFilter, status, groupIndex],
  )

  /** 切换数据源：生命周期只对受管能力有意义，切栏时一并清掉，防止隐藏筛选继续生效。 */
  const switchTab = (next: 'builtin' | 'managed') => {
    const params = new URLSearchParams(searchParams)
    params.delete('status')
    if (next === 'builtin') params.set('tab', 'builtin')
    else params.delete('tab')
    setSearchParams(params, { replace: true })
  }

  /** 清空筛选：保留分栏与时间窗，只清掉维度筛选；筛选条按钮与空态里的「清空筛选」共用。 */
  const clearFilters = () => {
    const next = new URLSearchParams(searchParams)
    for (const key of ['group', 'status', 'health', 'risk', 'category']) next.delete(key)
    setSearchParams(next, { replace: true })
    setQ('')
  }

  /**
   * 内容区重播：筛选签名变化后延迟 160ms（输入过程中不打断）再重放一次淡入。
   * contentKey 初始为 undefined：首屏不重播，避免与 PageShell 的页面入场动画叠加。
   */
  const filterSignature = `${tab}|${windowDays}|${health}|${risk}|${category}|${groupFilter}|${status}|${q}`
  const lastSignature = useRef(filterSignature)
  const [contentKey, setContentKey] = useState<string | undefined>(undefined)
  useEffect(() => {
    if (lastSignature.current === filterSignature) return
    lastSignature.current = filterSignature
    const timer = window.setTimeout(() => setContentKey(filterSignature), 160)
    return () => window.clearTimeout(timer)
  }, [filterSignature])

  const contentRef = useGsapScope<HTMLDivElement>(
    (scope) => {
      if (contentKey === undefined) return
      gsap.from(scope, {
        opacity: 0,
        y: 6,
        duration: MOTION_DURATION.fast,
        ease: MOTION_EASE,
        clearProps: 'opacity,transform',
      })
    },
    [contentKey],
  )

  /**
   * 列顺序按首屏可见性排：768 内容区约 672px，冻结操作列占 76px，
   * 所以 ID 之后紧跟 调用/失败、成功率、健康，其余维度顺次右移靠横向滚动补齐。
   * 列宽合计 1212px（含新增分类列），1440 视口下无横向滚动。
   */
  const columns: Array<DataTableColumn<ToolStatsRow>> = [
    {
      key: 'id',
      header: '工具 ID',
      mono: true,
      width: '200px',
      cell: (row) => (
        <span className="cell-stack">
          <EntityLink kind="capability" id={row.id} title={row.id}>
            {row.id}
          </EntityLink>
          <span className="cell-sub">
            {TOOL_KIND_LABEL[row.kind] ?? row.kind}
            {row.version === null ? '' : ` · v${row.version}`}
          </span>
        </span>
      ),
      title: (row) => row.id,
    },
    {
      key: 'calls',
      header: '调用 / 失败',
      numeric: true,
      width: '88px',
      cell: (row) => (
        <span className="cell-stack cell-stack-end">
          <span>{row.calls}</span>
          <span className={`cell-sub${row.failure > 0 ? ' cell-sub-danger' : ''}`}>
            失败 {row.failure}
          </span>
        </span>
      ),
      title: (row) => `调用 ${row.calls} · 失败 ${row.failure} · 失败后重试 ${row.retries}`,
    },
    {
      key: 'success_rate',
      header: '成功率',
      numeric: true,
      width: '76px',
      cell: (row) => formatPercent(row.success_rate),
    },
    {
      key: 'health',
      header: '健康',
      width: '88px',
      cell: (row) => <HealthBadge health={row.health} />,
    },
    {
      key: 'lifecycle',
      header: '生命周期',
      width: '88px',
      cell: (row) => <LifecycleBadge status={row.lifecycle_status} />,
    },
    {
      key: 'risk',
      header: '风险',
      width: '72px',
      cell: (row) => (row.risk === null ? DASH : <RiskBadge risk={row.risk} />),
    },
    {
      key: 'visibility',
      header: '可见性',
      width: '132px',
      cell: (row) =>
        typeof row.discoverable === 'boolean' && typeof row.callable === 'boolean' ? (
          <Badge title={`discoverable=${row.discoverable} callable=${row.callable}`}>
            {visibilityText(row.discoverable, row.callable)}
          </Badge>
        ) : (
          DASH
        ),
    },
    {
      key: 'group',
      header: '组',
      width: '132px',
      cell: (row) =>
        row.group === '' ? (
          DASH
        ) : (
          <EntityLink
            kind="group"
            id={row.group}
            title={groupCodeLabel(row.group, groupLabel(groupIndex, row.group))}
          >
            {groupCodeLabel(row.group, groupLabel(groupIndex, row.group))}
          </EntityLink>
        ),
    },
    {
      key: 'category',
      header: '分类',
      width: '92px',
      cell: (row) =>
        row.category === undefined || row.category === '' ? (
          DASH
        ) : (
          <CategoryBadge category={row.category} />
        ),
    },
    {
      key: 'last_call',
      header: '最近调用',
      mono: true,
      width: '168px',
      cell: (row) => (
        <span className="cell-stack">
          <span>{formatDateTime(row.last_call_at)}</span>
          {row.last_outcome !== null && (
            <span className="cell-sub">
              <OutcomeBadge outcome={row.last_outcome} />
            </span>
          )}
        </span>
      ),
      title: (row) => row.last_call_at ?? DASH,
    },
    {
      key: 'actions',
      header: '操作',
      width: '76px',
      sticky: true,
      cell: (row) => (
        <Link
          className="btn btn-secondary btn-sm"
          to={paths.capability(row.id)}
          state={{ from: location.pathname + location.search }}
          aria-label={`查看 ${row.id} 能力档案`}
        >
          详情
        </Link>
      ),
    },
  ]

  return (
    <PageShell>
      <NoticeLayer notice={notice} onDismiss={() => setNotice(undefined)} />

      <ToolFilterBar
        windowDays={windowDays}
        onWindowDaysChange={(days) => setParam('window', days)}
        health={health}
        onHealthChange={(value) => setParam('health', value)}
        risk={risk}
        onRiskChange={(value) => setParam('risk', value)}
        category={category}
        onCategoryChange={(value) => setParam('category', value)}
        status={status}
        onStatusChange={(value) => setParam('status', value)}
        statusEnabled={tab === 'managed'}
        groupFilter={groupFilter}
        onGroupFilterChange={(value) => setParam('group', value)}
        q={q}
        onQueryChange={setQ}
        groups={groups}
        groupsPending={groupsQuery.isPending}
        groupsError={groupsQuery.isError}
        refreshing={statsQuery.isFetching}
        onRefresh={() => void statsQuery.refetch()}
        onClear={clearFilters}
      />

      {statsQuery.data?.truncated === true && (
        <InfoBar
          severity="warning"
          title="统计结果已截断"
          description="后端返回的工具数达到上限（200），列表只展示前 200 条；缩窄时间窗可降低基数。"
        />
      )}

      <Card
        title={tab === 'builtin' ? '内置工具清单' : '受管能力清单'}
        subtitle={
          statsQuery.data === undefined
            ? statsQuery.isError
              ? '查询失败'
              : '查询中'
            : `最近 ${windowDays} 天`
        }
        actions={
          <>
            <div className="segmented" role="group" aria-label="工具来源">
              {SOURCE_OPTIONS.map((option) => (
                <button
                  key={option.value}
                  type="button"
                  aria-pressed={tab === option.value}
                  onClick={() => switchTab(option.value)}
                >
                  {option.label}{' '}
                  <span className="segmented-count">
                    {option.value === 'builtin' ? builtinCount : managedCount}
                  </span>
                </button>
              ))}
            </div>
            <button
              type="button"
              className="btn btn-primary btn-sm"
              onClick={() => setCreateOpen(true)}
            >
              新建草案
            </button>
          </>
        }
        flush
      >
        {/* 内容区：筛选条件变化后重播一次淡入，切换数据源/筛选时读起来是「换了一张表」。 */}
        <div ref={contentRef}>
          <AuditScopeNote />
          {statsQuery.isPending && <LoadingState rows={8} label="正在加载工具统计" />}
          {statsQuery.isError && (
            <div className="state-wrap">
              <ErrorState error={statsQuery.error} />
              <button
                type="button"
                className="btn btn-secondary"
                onClick={() => statsQuery.refetch()}
                disabled={statsQuery.isFetching}
              >
                重试
              </button>
            </div>
          )}
          {statsQuery.data !== undefined && allTools.length === 0 && (
            <EmptyState hint="时间窗内没有任何工具调用记录。可先「新建草案」，或放宽时间窗后刷新。" />
          )}
          {allTools.length > 0 && rows.length === 0 && (
            <EmptyState
              hint={`「${tab === 'builtin' ? '内置工具' : '受管能力'}」下没有符合${
                tab === 'managed' ? '健康/风险/生命周期/组/搜索' : '健康/风险/组/搜索'
              }条件的记录。`}
              action={
                <button
                  type="button"
                  className="btn btn-secondary"
                  onClick={clearFilters}
                >
                  清空筛选
                </button>
              }
            />
          )}
          {rows.length > 0 && (
            <DataTable
              label={`${tab === 'builtin' ? '内置工具' : '受管能力'}台账`}
              meta={`共 ${rows.length} 行 · 按调用次数降序`}
              columns={columns}
              rows={rows}
              rowKey={(row) => row.id}
              minWidth="1212px"
            />
          )}
        </div>
      </Card>

      {createOpen && (
        <Modal
          size="lg"
          title="新建草案"
          subtitle="创建后进入草稿，需在能力档案的「审批」分栏提交审核"
          onClose={() => setCreateOpen(false)}
        >
          <CreateCapabilityForm
            onCreated={(created) => {
              setCreateOpen(false)
              setParam('tab', '')
              setNotice({
                severity: 'success',
                title: '草案已创建',
                description: `能力 ${created.id} 已创建为草稿，可在档案页提交审核。`,
                meta: `版本 v${created.version} · 定义哈希 ${created.definition_hash}`,
              })
              void queryClient.invalidateQueries({ queryKey: ['tool-stats'] })
            }}
            onError={(error) => setNotice(noticeFromError(error, '新建草案失败'))}
          />
        </Modal>
      )}
    </PageShell>
  )
}
