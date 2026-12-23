import { useMemo, useState } from 'react'
import { Link, useSearchParams } from 'react-router-dom'
import { useQuery, useQueryClient } from '@tanstack/react-query'
import {
  fetchCapabilities,
  fetchLatestAuditEvents,
  fetchReviewQueue,
  fetchToolCandidates,
} from '../../api/admin'
import type { ToolCandidate } from '../../api/types'
import { AuditObjectLink } from '../../components/AuditObjectLink'
import { Badge } from '../../components/Badge'
import { Card } from '../../components/Card'
import { EntityLink } from '../../components/EntityLink'
import { Modal } from '../../components/Modal'
import { NoticeLayer } from '../../components/NoticeLayer'
import { EmptyState, ErrorState, LoadingState, PageShell } from '../../components/PageShell'
import { DASH, formatDateTime } from '../../format'
import { ACTION_LABEL, APPROVAL_SOURCE_LABEL, TOOL_OUTCOME_LABEL } from '../../labels'
import { paths } from '../../navigation'
import { noticeFromError, type Notice } from '../../notice'
import { CreateCapabilityForm, type CapabilityPreset } from '../tools/CreateCapabilityForm'
import {
  BREAKDOWN_LABEL,
  CANDIDATE_FAMILY_LABEL,
  CANDIDATE_SIGNAL_LABEL,
  CANDIDATE_TIER_LABEL,
  CANDIDATE_TIER_TONE,
  COVERAGE_STATUS_LABEL,
  COVERAGE_STATUS_TONE,
  presetFromCandidate,
} from './candidatePreset'
import '../../styles/loop.css'

const WINDOW_OPTIONS = [1, 7, 30] as const
const CANDIDATE_LIMIT = 20
const RECENT_EVENTS = 12

/** 时间窗进 URL：同一份候选排名可以直接发给别人核对。 */
function windowFromParam(raw: string | null): number {
  const value = Number(raw)
  return WINDOW_OPTIONS.includes(value as (typeof WINDOW_OPTIONS)[number]) ? value : 7
}

function candidateKey(candidate: ToolCandidate): string {
  return `${candidate.family}:${candidate.subject}:${candidate.upstream_id}:${candidate.upstream_tool}`
}

function formatSigned(value: number): string {
  if (value > 0) return `+${value.toFixed(2)}`
  return value.toFixed(2)
}

/**
 * 治理闭环：把"审计发现候选 → 固化成草案 → 提交/自审 → 发布后再次调用"收在一屏。
 * 候选分数、多维拆解、信号标记与覆盖态全部来自后端 `/admin/tools/candidates`，不在前端重算。
 */
export default function LoopPage() {
  const [searchParams, setSearchParams] = useSearchParams()
  const queryClient = useQueryClient()
  const days = windowFromParam(searchParams.get('days'))
  const [onlyActionable, setOnlyActionable] = useState(false)
  const [hideCoveredActive, setHideCoveredActive] = useState(false)
  const [preset, setPreset] = useState<{ candidate: ToolCandidate; preset: CapabilityPreset } | null>(
    null,
  )
  const [notice, setNotice] = useState<Notice | undefined>(undefined)

  const candidatesQuery = useQuery({
    queryKey: ['tool-candidates', days, CANDIDATE_LIMIT],
    queryFn: ({ signal }) => fetchToolCandidates(days, CANDIDATE_LIMIT, signal),
  })
  const queueQuery = useQuery({
    queryKey: ['review-queue'],
    queryFn: ({ signal }) => fetchReviewQueue(signal),
  })
  const publishedQuery = useQuery({
    queryKey: ['capabilities', { status: 'published', scope: 'loop' }],
    queryFn: ({ signal }) => fetchCapabilities({ status: 'published' }, 0, signal),
  })
  const eventsQuery = useQuery({
    queryKey: ['audit-events', { object_type: 'capability', scope: 'loop' }],
    queryFn: ({ signal }) => fetchLatestAuditEvents({ object_type: 'capability' }, RECENT_EVENTS, signal),
  })

  const queue = queueQuery.data?.items ?? []
  const draftCount = queue.filter((item) => item.status === 'draft').length
  const reviewCount = queue.filter((item) => item.status === 'review').length
  const allCandidates = useMemo(
    () => candidatesQuery.data?.candidates ?? [],
    [candidatesQuery.data?.candidates],
  )
  const candidates = useMemo(
    () =>
      allCandidates.filter((item) => {
        if (onlyActionable && !item.actionable) return false
        if (hideCoveredActive && item.coverage.status === 'covered_active') return false
        return true
      }),
    [allCandidates, onlyActionable, hideCoveredActive],
  )
  const events = eventsQuery.data?.events ?? []

  const setDays = (value: number) => {
    const next = new URLSearchParams(searchParams)
    if (value === 7) next.delete('days')
    else next.set('days', String(value))
    setSearchParams(next, { replace: true })
  }

  const refresh = () => {
    void candidatesQuery.refetch()
    void queueQuery.refetch()
    void publishedQuery.refetch()
    void eventsQuery.refetch()
  }

  return (
    <PageShell>
      <NoticeLayer notice={notice} onDismiss={() => setNotice(undefined)} />

      <Card
        title="治理闭环"
        subtitle="审计候选 → 固化草案 → 提交审核 → 发布后再调用；多维价值评分与覆盖态由后端统一计算"
        actions={
          <div className="loop-toolbar">
            <label className="loop-window">
              <span>候选窗口</span>
              <select
                className="select"
                value={days}
                onChange={(event) => setDays(Number(event.target.value))}
              >
                {WINDOW_OPTIONS.map((value) => (
                  <option key={value} value={value}>
                    最近 {value} 天
                  </option>
                ))}
              </select>
            </label>
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              onClick={refresh}
              disabled={candidatesQuery.isFetching || queueQuery.isFetching}
            >
              刷新闭环
            </button>
          </div>
        }
      >
        <div className="loop-steps">
          <a className="loop-step" href="#loop-candidates">
            <span className="loop-step-label">① 候选</span>
            <strong className="loop-step-value">{allCandidates.length}</strong>
            <span className="loop-step-hint">
              {candidatesQuery.data === undefined
                ? '正在扫描'
                : `窗口 ${candidatesQuery.data.window.days} 天 · 扫描 ${candidatesQuery.data.scanned_calls} 次调用`}
            </span>
          </a>
          <Link className="loop-step" to={paths.audit({ view: 'review', queue: 'draft' })}>
            <span className="loop-step-label">② 草案</span>
            <strong className="loop-step-value">{draftCount}</strong>
            <span className="loop-step-hint">未提交审核，可编辑定义</span>
          </Link>
          <Link className="loop-step" to={paths.audit({ view: 'review' })}>
            <span className="loop-step-label">③ 待审 / 自审</span>
            <strong className="loop-step-value">{reviewCount}</strong>
            <span className="loop-step-hint">外部单号审批 / agent 自审留痕</span>
          </Link>
          <Link className="loop-step" to={paths.tools({ tab: 'managed', status: 'published' })}>
            <span className="loop-step-label">④ 已发布</span>
            <strong className="loop-step-value">
              {publishedQuery.data?.total ?? DASH}
            </strong>
            <span className="loop-step-hint">发布后可被持有对应组的令牌发现/调用</span>
          </Link>
        </div>
      </Card>

      <div className="loop-split">
        <Card
          title="固化候选"
          subtitle={
            candidatesQuery.data === undefined
              ? undefined
              : `${candidatesQuery.data.source === 'scheduled' ? '后台快照' : '实时扫描'} · 生成于 ${formatDateTime(
                  candidatesQuery.data.generated_at,
                )}`
          }
          actions={
            <div className="loop-filters">
              <label className="loop-filter-check">
                <input
                  type="checkbox"
                  checked={onlyActionable}
                  onChange={(event) => setOnlyActionable(event.target.checked)}
                />
                <span>仅可固化 SQL</span>
              </label>
              <label className="loop-filter-check">
                <input
                  type="checkbox"
                  checked={hideCoveredActive}
                  onChange={(event) => setHideCoveredActive(event.target.checked)}
                />
                <span>隐藏已活跃覆盖</span>
              </label>
              {candidatesQuery.data?.truncated === true && (
                <Badge tone="warning">结果已截断</Badge>
              )}
            </div>
          }
        >
          <div id="loop-candidates">
            {candidatesQuery.isPending && <LoadingState rows={4} label="正在计算候选" />}
            {candidatesQuery.isError && <ErrorState error={candidatesQuery.error} />}
            {candidatesQuery.data !== undefined && allCandidates.length === 0 && (
              <EmptyState hint="窗口内没有正分候选。可以先通过 MCP 调用工具，或放宽候选窗口后重试。" />
            )}
            {candidatesQuery.data !== undefined &&
              allCandidates.length > 0 &&
              candidates.length === 0 && (
                <EmptyState hint="当前筛选条件下没有候选，可取消勾选过滤项查看全部。" />
              )}
            {candidates.length > 0 && (
              <div className="loop-candidate-list">
                {candidates.map((candidate) => (
                  <article className="loop-candidate" key={candidateKey(candidate)}>
                    <div className="loop-candidate-head">
                      <div className="loop-candidate-title">
                        <span className="mono loop-subject">{candidate.subject}</span>
                        <Badge tone="neutral" title={candidate.family}>
                          {CANDIDATE_FAMILY_LABEL[candidate.family]}
                        </Badge>
                        <Badge tone={CANDIDATE_TIER_TONE[candidate.tier]} title={candidate.tier}>
                          {CANDIDATE_TIER_LABEL[candidate.tier]}
                        </Badge>
                        <Badge tone="accent" title="多维加权评分">
                          {candidate.score.toFixed(2)} 分
                        </Badge>
                        {candidate.coverage.status !== 'uncovered' && (
                          <Badge
                            tone={COVERAGE_STATUS_TONE[candidate.coverage.status]}
                            title={candidate.coverage.status}
                          >
                            {COVERAGE_STATUS_LABEL[candidate.coverage.status]}
                          </Badge>
                        )}
                      </div>
                      {candidate.actionable ? (
                        <button
                          type="button"
                          className="btn btn-primary btn-sm"
                          onClick={() =>
                            setPreset({
                              candidate,
                              preset: presetFromCandidate(candidate),
                            })
                          }
                        >
                          固化草案
                        </button>
                      ) : (
                        <span className="loop-candidate-blocked">
                          当前固化通道只支持 SQL 模板
                        </span>
                      )}
                    </div>

                    {candidate.signals.length > 0 && (
                      <div className="loop-signals">
                        {candidate.signals.map((signal) => (
                          <span className="loop-signal" key={signal} title={signal}>
                            {CANDIDATE_SIGNAL_LABEL[signal] ?? signal}
                          </span>
                        ))}
                      </div>
                    )}

                    <div className="loop-candidate-meta">
                      <span>
                        上游{' '}
                        <EntityLink kind="upstream" id={candidate.upstream_id}>
                          {candidate.upstream_id}
                        </EntityLink>
                      </span>
                      <span>
                        工具 <code>{candidate.upstream_tool}</code>
                      </span>
                      <span>
                        成功 {candidate.ok_calls}/{candidate.calls}
                      </span>
                      <span>活跃 {candidate.active_days} 天</span>
                      {candidate.dominant_shape_ratio !== null && (
                        <span>
                          主结构 {Math.round(candidate.dominant_shape_ratio * 100)}%
                          {candidate.distinct_variants > 0
                            ? ` · ${candidate.distinct_variants} 组参数`
                            : ''}
                        </span>
                      )}
                      {candidate.converged_retries > 0 && (
                        <span>试错收敛 {candidate.converged_retries}</span>
                      )}
                      {candidate.avg_elapsed_ms !== null && (
                        <span>均值 {Math.round(candidate.avg_elapsed_ms)}ms</span>
                      )}
                      {candidate.avg_response_tokens !== null && (
                        <span>响应 {Math.round(candidate.avg_response_tokens)} tok</span>
                      )}
                      <span>令牌 {candidate.distinct_tokens}</span>
                      <span>
                        最近{' '}
                        {candidate.last_call_at === null
                          ? DASH
                          : `${formatDateTime(candidate.last_call_at)}${
                              candidate.last_outcome === null
                                ? ''
                                : ` · ${TOOL_OUTCOME_LABEL[candidate.last_outcome] ?? candidate.last_outcome}`
                            }`}
                      </span>
                    </div>

                    {candidate.coverage.templates.length > 0 && (
                      <div className="loop-coverage-links">
                        <span>关联模板：</span>
                        {candidate.coverage.templates.map((tplId) => (
                          <AuditObjectLink key={tplId} type="capability" id={tplId}>
                            {tplId}
                          </AuditObjectLink>
                        ))}
                        {candidate.coverage.status !== 'draft_exists' && (
                          <span className="loop-coverage-calls">
                            （窗口内模板调用 {candidate.coverage.template_calls} 次）
                          </span>
                        )}
                      </div>
                    )}

                    {candidate.reasons.length > 0 && (
                      <ul className="loop-reasons">
                        {candidate.reasons.map((reason) => (
                          <li key={reason}>{reason}</li>
                        ))}
                      </ul>
                    )}

                    <details className="loop-evidence">
                      <summary>评分拆解与推荐样例</summary>
                      <div className="loop-breakdown">
                        {BREAKDOWN_LABEL.map(({ key, label }) => (
                          <span className="loop-breakdown-item" key={key}>
                            <span>{label}</span>
                            <strong className="mono">{formatSigned(candidate.breakdown[key])}</strong>
                          </span>
                        ))}
                      </div>
                      {candidate.dominant_shape !== null && (
                        <div className="loop-evidence-block">
                          <div className="loop-evidence-label">主 SQL 结构骨架</div>
                          <pre>{candidate.dominant_shape}</pre>
                        </div>
                      )}
                      {candidate.sample_arguments !== null && (
                        <div className="loop-evidence-block">
                          <div className="loop-evidence-label">推荐固化入参（主结构成功样例）</div>
                          <pre>{JSON.stringify(candidate.sample_arguments, null, 2)}</pre>
                        </div>
                      )}
                      {candidate.last_arguments !== null &&
                        JSON.stringify(candidate.last_arguments) !==
                          JSON.stringify(candidate.sample_arguments) && (
                          <div className="loop-evidence-block">
                            <div className="loop-evidence-label">最近一次调用入参</div>
                            <pre>{JSON.stringify(candidate.last_arguments, null, 2)}</pre>
                          </div>
                        )}
                    </details>
                  </article>
                ))}
              </div>
            )}
          </div>
        </Card>

        <Card
          title="最近能力变更"
          subtitle="创建、提交、自审发布与可见性调整留痕"
          actions={
            <Link
              className="btn btn-secondary btn-sm"
              to={paths.audit({ view: 'events', object_type: 'capability' })}
            >
              完整审计
            </Link>
          }
        >
          {eventsQuery.isPending && <LoadingState rows={5} label="正在加载能力审计" />}
          {eventsQuery.isError && <ErrorState error={eventsQuery.error} />}
          {eventsQuery.data !== undefined && events.length === 0 && (
            <EmptyState hint="还没有能力变更事件。固化候选并提交后，这里会出现创建/提审/发布记录。" />
          )}
          {events.length > 0 && (
            <ul className="loop-events">
              {events.map((event) => {
                const objectId = event.payload.object_id
                const approval = event.payload.approval
                const action = event.payload.action
                return (
                  <li className="loop-event" key={event.event_id}>
                    <div className="loop-event-head">
                      <span className="loop-event-time">{formatDateTime(event.ts)}</span>
                      <Badge tone="neutral" title={action}>
                        {action === undefined ? DASH : (ACTION_LABEL[action] ?? action)}
                      </Badge>
                    </div>
                    <div className="loop-event-body">
                      {objectId === undefined ? (
                        <span>{DASH}</span>
                      ) : (
                        <AuditObjectLink type={event.payload.object_type} id={objectId}>
                          {objectId}
                        </AuditObjectLink>
                      )}
                      {approval !== null && approval !== undefined && (
                        <Badge
                          tone={approval.source === 'agent' ? 'success' : 'neutral'}
                          title={approval.id}
                        >
                          {APPROVAL_SOURCE_LABEL[approval.source] ?? approval.source}
                        </Badge>
                      )}
                    </div>
                    <div className="loop-event-meta">
                      主体 <span className="mono">{event.actor.id || DASH}</span>
                    </div>
                  </li>
                )
              })}
            </ul>
          )}
        </Card>
      </div>

      {preset !== null && (
        <Modal
          size="lg"
          title="从候选固化草案"
          subtitle="已优先填入主结构成功 SQL 样例；组与参数需人工确认，创建后进入草稿可提审或由 admin agent 自审发布"
          onClose={() => setPreset(null)}
        >
          <CreateCapabilityForm
            key={candidateKey(preset.candidate)}
            preset={preset.preset}
            onCreated={(created) => {
              setPreset(null)
              void queryClient.invalidateQueries({ queryKey: ['review-queue'] })
              void queryClient.invalidateQueries({ queryKey: ['capabilities'] })
              void queryClient.invalidateQueries({ queryKey: ['tool-candidates'] })
              setNotice({
                severity: 'success',
                title: '候选已固化为草案',
                description: `能力 ${created.id} 已创建为草稿，可在档案页核对定义并提交审核。`,
                meta: `版本 v${created.version} · 定义哈希 ${created.definition_hash}`,
              })
            }}
            onError={(error) => setNotice(noticeFromError(error, '固化候选失败'))}
          />
        </Modal>
      )}
    </PageShell>
  )
}
