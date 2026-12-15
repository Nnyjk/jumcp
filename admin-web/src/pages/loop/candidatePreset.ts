import type { ToolCandidate } from '../../api/types'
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

function argumentRecord(candidate: ToolCandidate): Record<string, unknown> | undefined {
  const value = candidate.last_arguments
  return typeof value === 'object' && value !== null && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : undefined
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
 * 候选 → 草案预填：只搬可复现的证据（目标上游/工具、最近一次 SQL、库名），
 * 组、参数与最终模板 ID 仍由管理员在表单里确认。
 */
export function presetFromCandidate(candidate: ToolCandidate): CapabilityPreset {
  const args = argumentRecord(candidate)
  return {
    templateId: suggestedTemplateId(candidate),
    upstream: candidate.upstream_id,
    tool: candidate.upstream_tool,
    database: firstString(args, ['database']),
    description: `${CANDIDATE_FAMILY_LABEL[candidate.family]}候选：${candidate.subject}（${candidate.calls} 次调用，评分 ${candidate.score}）`,
    sql: firstString(args, SQL_ARGUMENT_KEYS),
  }
}
