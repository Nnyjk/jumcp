import { useState } from 'react'
import type { FormEvent } from 'react'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { fetchRuntimeSettings, updateRuntimeSettings } from '../../api/admin'
import type {
  BudgetOverflowPolicy,
  RuntimeSettingsView,
  SettingsOverrides,
} from '../../api/types'
import { Card } from '../../components/Card'
import { Field } from '../../components/Field'
import { NoticeLayer } from '../../components/NoticeLayer'
import { ErrorState, LoadingState, PageShell } from '../../components/PageShell'
import { noticeMessage, type Notice } from '../../notice'

const SETTINGS_KEY = ['runtime-settings'] as const
const MIN_BUDGET = 800
const EMPTY_OVERRIDES: SettingsOverrides = {
  resident_limit: null,
  flatten_threshold: null,
  budget_overflow: null,
  tenant_budget_cap: null,
  role_budgets: {},
}

const OVERFLOW_LABEL: Record<BudgetOverflowPolicy, string> = {
  fail: 'fail · 超限拒绝',
  truncate: 'truncate · 截断放行',
}

interface Draft {
  resident_limit: string
  flatten_threshold: string
  budget_overflow: '' | BudgetOverflowPolicy
  tenant_budget_cap: string
  role_budgets: Record<string, string>
}

function draftFrom(view: RuntimeSettingsView): Draft {
  const roleBudgets: Record<string, string> = {}
  for (const role of view.effective.roles) {
    roleBudgets[role.code] = view.overrides.role_budgets[role.code]?.toString() ?? ''
  }
  return {
    resident_limit: view.overrides.resident_limit?.toString() ?? '',
    flatten_threshold: view.overrides.flatten_threshold?.toString() ?? '',
    budget_overflow: view.overrides.budget_overflow ?? '',
    tenant_budget_cap: view.overrides.tenant_budget_cap?.toString() ?? '',
    role_budgets: roleBudgets,
  }
}

/** 可选整数解析：空串返回 null（回落默认）；非法/越界返回错误文案。 */
function parseOptionalInt(raw: string, label: string, min: number): number | null | string {
  const text = raw.trim()
  if (text === '') return null
  if (!/^-?\d+$/.test(text)) return `${label}必须是整数。`
  const value = Number(text)
  if (!Number.isSafeInteger(value)) return `${label}超出可表示范围。`
  if (value < min) return `${label}不能小于 ${min}。`
  return value
}

function hasOverrides(overrides: SettingsOverrides): boolean {
  return (
    overrides.resident_limit !== null ||
    overrides.flatten_threshold !== null ||
    overrides.budget_overflow !== null ||
    overrides.tenant_budget_cap !== null ||
    Object.keys(overrides.role_budgets).length > 0
  )
}

/**
 * 系统设置页：把 env / policy.toml 的默认值与 registry 的运行期覆盖放在一起管理。
 * 保存后下一次 MCP 请求即生效；覆盖值为空即回落默认。
 */
export default function SettingsPage() {
  const queryClient = useQueryClient()
  const [notice, setNotice] = useState<Notice | undefined>(undefined)
  const [formError, setFormError] = useState<string | undefined>(undefined)
  // 草稿与它来源的视图绑定：视图刷新（首次加载/保存后）自动回落到由新视图派生的草稿，不在 effect 里同步。
  const [draftState, setDraftState] = useState<
    { view: RuntimeSettingsView; draft: Draft } | undefined
  >(undefined)

  const settingsQuery = useQuery({
    queryKey: SETTINGS_KEY,
    queryFn: ({ signal }) => fetchRuntimeSettings(signal),
  })

  const view = settingsQuery.data
  const draft =
    view === undefined
      ? undefined
      : draftState?.view === view
        ? draftState.draft
        : draftFrom(view)

  const setDraft = (next: Draft) => {
    if (view !== undefined) setDraftState({ view, draft: next })
  }

  const applySaved = (saved: RuntimeSettingsView, title: string, description: string) => {
    queryClient.setQueryData(SETTINGS_KEY, saved)
    setDraftState({ view: saved, draft: draftFrom(saved) })
    setFormError(undefined)
    setNotice({ severity: 'success', title, description, meta: undefined })
    // 角色预算/租户预算变化会影响角色展示与组/令牌相关查询缓存。
    void queryClient.invalidateQueries({ queryKey: ['roles'] })
    void queryClient.invalidateQueries({ queryKey: ['groups'] })
    void queryClient.invalidateQueries({ queryKey: ['token-options'] })
  }

  const mutation = useMutation({
    mutationFn: (overrides: SettingsOverrides) => updateRuntimeSettings(overrides),
    onSuccess: (view) =>
      applySaved(view, '系统设置已保存', '覆盖值已生效，下一次 MCP 请求即按新额度与策略判定。'),
    onError: (error) => setFormError(noticeMessage(error, '保存系统设置失败')),
  })

  const resetMutation = useMutation({
    mutationFn: () => updateRuntimeSettings(EMPTY_OVERRIDES),
    onSuccess: (view) =>
      applySaved(view, '已恢复默认', '全部运行期覆盖已清除，配置回落到环境变量与 policy.toml。'),
    onError: (error) => setFormError(noticeMessage(error, '恢复默认失败')),
  })

  const pending = mutation.isPending || resetMutation.isPending

  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault()
    if (pending || draft === undefined) return
    const resident = parseOptionalInt(draft.resident_limit, '常驻预算上限', MIN_BUDGET)
    if (typeof resident === 'string') return setFormError(resident)
    const flatten = parseOptionalInt(draft.flatten_threshold, '平铺阈值', 0)
    if (typeof flatten === 'string') return setFormError(flatten)
    const tenant = parseOptionalInt(draft.tenant_budget_cap, '租户预算上限', MIN_BUDGET)
    if (typeof tenant === 'string') return setFormError(tenant)
    const roleBudgets: Record<string, number> = {}
    for (const role of settingsQuery.data?.effective.roles ?? []) {
      const raw = draft.role_budgets[role.code] ?? ''
      const value = parseOptionalInt(raw, `角色 ${role.name} 默认预算`, MIN_BUDGET)
      if (typeof value === 'string') return setFormError(value)
      if (value !== null) roleBudgets[role.code] = value
    }
    const overrides: SettingsOverrides = {
      resident_limit: resident,
      flatten_threshold: flatten,
      budget_overflow: draft.budget_overflow === '' ? null : draft.budget_overflow,
      tenant_budget_cap: tenant,
      role_budgets: roleBudgets,
    }
    setFormError(undefined)
    mutation.mutate(overrides)
  }

  const defaultsByRole = new Map((view?.defaults.roles ?? []).map((role) => [role.code, role]))

  return (
    <PageShell>
      <NoticeLayer notice={notice} onDismiss={() => setNotice(undefined)} />
      {settingsQuery.isPending && (
        <Card title="系统设置">
          <LoadingState rows={6} label="正在加载系统设置" />
        </Card>
      )}
      {settingsQuery.isError && (
        <Card title="系统设置">
          <ErrorState error={settingsQuery.error} />
        </Card>
      )}
      {view !== undefined && draft !== undefined && (
        <form className="create-form" onSubmit={submit} noValidate>
          <Card
            title="预算与平铺"
            subtitle="页面覆盖优先于环境变量与 policy.toml；留空即使用默认值，保存后下一次 MCP 请求即生效。"
          >
            <div className="form-row">
              <Field
                label="常驻预算上限"
                title="resident_limit"
                hint={`默认 ${view.defaults.resident_limit} · 当前生效 ${view.effective.resident_limit}（token）`}
              >
                <input
                  className="input mono"
                  inputMode="numeric"
                  placeholder={String(view.defaults.resident_limit)}
                  value={draft.resident_limit}
                  disabled={pending}
                  onChange={(event) => {
                    setDraft({ ...draft, resident_limit: event.target.value })
                    setFormError(undefined)
                  }}
                />
              </Field>
              <Field
                label="平铺阈值"
                title="flatten_threshold"
                hint={`默认 ${view.defaults.flatten_threshold} · 当前生效 ${view.effective.flatten_threshold}（0 表示关闭平铺）`}
              >
                <input
                  className="input mono"
                  inputMode="numeric"
                  placeholder={String(view.defaults.flatten_threshold)}
                  value={draft.flatten_threshold}
                  disabled={pending}
                  onChange={(event) => {
                    setDraft({ ...draft, flatten_threshold: event.target.value })
                    setFormError(undefined)
                  }}
                />
              </Field>
            </div>
            <div className="form-row">
              <Field
                label="预算溢出策略"
                title="budget_overflow"
                hint={`默认 ${OVERFLOW_LABEL[view.defaults.budget_overflow]} · 当前生效 ${OVERFLOW_LABEL[view.effective.budget_overflow]}`}
              >
                <select
                  className="select"
                  value={draft.budget_overflow}
                  disabled={pending}
                  onChange={(event) => {
                    setDraft({
                      ...draft,
                      budget_overflow: event.target.value as Draft['budget_overflow'],
                    })
                    setFormError(undefined)
                  }}
                >
                  <option value="">
                    跟随默认（{OVERFLOW_LABEL[view.defaults.budget_overflow]}）
                  </option>
                  <option value="fail">{OVERFLOW_LABEL.fail}</option>
                  <option value="truncate">{OVERFLOW_LABEL.truncate}</option>
                </select>
              </Field>
              <Field
                label="租户预算上限"
                title="tenant_budget_cap"
                hint={`默认 ${view.defaults.tenant_budget_cap} · 当前生效 ${view.effective.tenant_budget_cap}（token）`}
              >
                <input
                  className="input mono"
                  inputMode="numeric"
                  placeholder={String(view.defaults.tenant_budget_cap)}
                  value={draft.tenant_budget_cap}
                  disabled={pending}
                  onChange={(event) => {
                    setDraft({ ...draft, tenant_budget_cap: event.target.value })
                    setFormError(undefined)
                  }}
                />
              </Field>
            </div>
          </Card>

          <Card
            title="角色默认预算"
            subtitle="覆盖 config/policy.toml 中各角色的 default_budget；留空即使用默认值。"
          >
            <div className="form-row">
              {view.effective.roles.map((role) => {
                const defaultBudget = defaultsByRole.get(role.code)?.default_budget ?? role.default_budget
                return (
                  <Field
                    key={role.code}
                    label={role.name}
                    title={role.code}
                    hint={`默认 ${defaultBudget} · 当前生效 ${role.default_budget}（token）`}
                  >
                    <input
                      className="input mono"
                      inputMode="numeric"
                      placeholder={String(defaultBudget)}
                      value={draft.role_budgets[role.code] ?? ''}
                      disabled={pending}
                      onChange={(event) => {
                        setDraft({
                          ...draft,
                          role_budgets: { ...draft.role_budgets, [role.code]: event.target.value },
                        })
                        setFormError(undefined)
                      }}
                    />
                  </Field>
                )
              })}
            </div>
          </Card>

          {formError !== undefined && (
            <p className="inline-error" role="alert">
              {formError}
            </p>
          )}
          <div className="form-actions">
            <button
              type="button"
              className="btn btn-secondary"
              disabled={pending || !hasOverrides(view.overrides)}
              onClick={() => {
                setNotice(undefined)
                setFormError(undefined)
                resetMutation.mutate()
              }}
            >
              恢复默认
            </button>
            <button type="submit" className="btn btn-primary" disabled={pending}>
              {mutation.isPending ? '保存中…' : '保存设置'}
            </button>
          </div>
        </form>
      )}
    </PageShell>
  )
}
