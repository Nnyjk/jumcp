import type {
  CandidateCoverageStatus,
  CandidateTier,
  ToolCandidate,
} from '../../api/types'
import type { BadgeTone } from '../../components/Badge'
import type { CapabilityPreset } from '../tools/CreateCapabilityForm'

/** 候选证据里的 SQL 入参键，与后端前置拦截的 `sql_argument` 同序。 */
const SQL_ARGUMENT_KEYS = ['sql', 'query', 'statement'] as const

/** 候选族的中文名：候选卡与草案描述共用，避免两处叫法漂移。 */
export const CANDIDATE_FAMILY_LABEL: Record<ToolCandidate['family'], string> = {
  sql: 'SQL 表',
  file: '文件',
  http: '接口',
  tool: '工具',
}

export const CANDIDATE_TIER_LABEL: Record<CandidateTier, string> = {
  high: '高优先级',
  medium: '中优先级',
  low: '低优先级',
}

export const CANDIDATE_TIER_TONE: Record<CandidateTier, BadgeTone> = {
  high: 'success',
  medium: 'warning',
  low: 'neutral',
}

export const COVERAGE_STATUS_LABEL: Record<CandidateCoverageStatus, string> = {
  uncovered: '未固化',
  draft_exists: '已有待发草案',
  covered_bypassed: '已固化但被绕过',
  covered_active: '已活跃覆盖',
}

export const COVERAGE_STATUS_TONE: Record<CandidateCoverageStatus, BadgeTone> = {
  uncovered: 'neutral',
  draft_exists: 'neutral',
  covered_bypassed: 'warning',
  covered_active: 'success',
}

/** 机器可读信号标签 → 展示中文名；未收录的信号原样展示。 */
export const CANDIDATE_SIGNAL_LABEL: Record<string, string> = {
  recurring: '跨天复现',
  one_off_burst: '单日突发',
  parameterizable: '可参数化',
  cacheable_repeat: '适合缓存',
  ad_hoc_diverse: '探索发散',
  trial_and_error_converged: '试错收敛',
  multi_token: '多令牌复用',
  high_latency: '高耗时',
  high_token_cost: '大载荷',
  unconverged: '失败未收敛',
  draft_exists: '已有草案',
  covered_bypassed: '存在绕过',
  covered_active: '已覆盖',
  non_sql_manual: '暂仅支持手工固化',
}

export const BREAKDOWN_LABEL: ReadonlyArray<{
  key: keyof ToolCandidate['breakdown']
  label: string
}> = [
  { key: 'recurrence', label: '复现活跃' },
  { key: 'refinement', label: '调参收敛' },
  { key: 'templateability', label: '可模板化' },
  { key: 'cost', label: '耗时/Token 成本' },
  { key: 'breadth', label: '多令牌广度' },
  { key: 'reliability_penalty', label: '未收敛扣分' },
  { key: 'coverage_adjustment', label: '覆盖态调整' },
]

function asRecord(value: unknown): Record<string, unknown> | undefined {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : undefined
}

function argumentRecord(candidate: ToolCandidate): Record<string, unknown> | undefined {
  // 优先使用后端挑选的主结构成功样例，避免最后一次报错 SQL 污染草案预填。
  return asRecord(candidate.sample_arguments) ?? asRecord(candidate.last_arguments)
}

function firstString(args: Record<string, unknown> | undefined, keys: readonly string[]) {
  for (const key of keys) {
    const value = args?.[key]
    if (typeof value === 'string' && value.trim() !== '') return value
  }
  return undefined
}

function slug(value: string): string {
  return value
    .toLowerCase()
    .replace(/[^a-z0-9_]+/g, '_')
    .replace(/^_+|_+$/g, '')
}

/** 模板 ID 必须是至少两段的点号命名空间；候选的 subject 不保证合规，先按规则改写。 */
export function suggestedTemplateId(candidate: ToolCandidate): string {
  const raw =
    candidate.family === 'sql'
      ? candidate.subject
      : `${candidate.upstream_id}_${candidate.upstream_tool}`
  const parts = raw
    .split('.')
    .map(slug)
    .filter((part) => part !== '')
  if (parts.length >= 2) return parts.join('.')
  return `candidate.${parts[0] ?? 'draft'}`
}

/**
 * 候选 → 草案预填：搬运可复现证据（目标上游/工具、主结构成功 SQL、库名），
 * 组、参数与最终模板 ID 仍由管理员在表单里确认。
 */
export function presetFromCandidate(candidate: ToolCandidate): CapabilityPreset {
  const args = argumentRecord(candidate)
  return {
    templateId: suggestedTemplateId(candidate),
    upstream: candidate.upstream_id,
    tool: candidate.upstream_tool,
    database: firstString(args, ['database']),
    description: `${CANDIDATE_FAMILY_LABEL[candidate.family]}候选：${candidate.subject}（${candidate.active_days} 天活跃 / ${candidate.ok_calls} 次成功，评分 ${candidate.score}）`,
    sql: firstString(args, SQL_ARGUMENT_KEYS),
  }
}
