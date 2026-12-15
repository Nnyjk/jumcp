import { useState } from 'react'
import { useParams } from 'react-router-dom'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { deleteUpstream, fetchUpstream, refreshUpstream, updateUpstream } from '../../api/admin'
import {
  UPSTREAMS_KEY,
  indexGroups,
  upstreamToolsQueryKey,
  useGroupsQuery,
  useUpstreamToolsQuery,
} from '../../api/queries'
import type { UpstreamItem } from '../../api/types'
import { Badge, CategoryBadge, UpstreamStatusBadge } from '../../components/Badge'
import { BackButton } from '../../components/BackButton'
import { Card } from '../../components/Card'
import { ConfirmDialog } from '../../components/ConfirmDialog'
import { DetailField, DetailGrid } from '../../components/DetailGrid'
import { EmptyState, ErrorState, LoadingState, PageShell } from '../../components/PageShell'
import { Modal } from '../../components/Modal'
import { NoticeLayer } from '../../components/NoticeLayer'
import { DASH, formatDateTime } from '../../format'
import {
  UPSTREAM_STATUS_LABEL,
  UPSTREAM_TRANSPORT_LABEL,
} from '../../labels'
import { EntityLink } from '../../components/EntityLink'
import { useBackTarget } from '../../navigation'
import { noticeFromError, type Notice } from '../../notice'
import { UpstreamForm } from './UpstreamForm'
import { targetText, toInput } from './upstreamTools'

/**
 * 上游详情：接入清单只给一列摘要，这里展示完整连接配置、授权组与缓存里的工具。
 * GET /tools 只读缓存不触网；「测试连接」才真正探测并刷新缓存。
 */
export default function UpstreamDetailPage() {
  const { id = '' } = useParams()
  const queryClient = useQueryClient()
  const back = useBackTarget('/upstreams')
  const [notice, setNotice] = useState<Notice | undefined>(undefined)
  const [editing, setEditing] = useState(false)
  const [deleteOpen, setDeleteOpen] = useState(false)
  const [deleteError, setDeleteError] = useState<unknown>(undefined)

  const upstreamQuery = useQuery({
    queryKey: ['upstream', id],
    queryFn: ({ signal }) => fetchUpstream(id, signal),
    enabled: id !== '',
    retry: false,
  })
  const toolsQuery = useUpstreamToolsQuery(id === '' ? null : id)
  const groupsQuery = useGroupsQuery()
  const groupIndex = indexGroups(groupsQuery.data)
  const upstream = upstreamQuery.data

  const invalidate = () => {
    void queryClient.invalidateQueries({ queryKey: UPSTREAMS_KEY })
    void queryClient.invalidateQueries({ queryKey: ['upstream', id] })
    void queryClient.invalidateQueries({ queryKey: upstreamToolsQueryKey(id) })
    void queryClient.invalidateQueries({ queryKey: ['tool-stats'] })
  }

  const refreshMutation = useMutation({
    mutationFn: (item: UpstreamItem) => refreshUpstream(item.id),
    onSuccess: (item) => {
      setNotice({
        severity:
          item.status === 'ok' ? 'success' : item.status === 'error' ? 'danger' : 'warning',
        title: item.status === 'ok' ? '连接正常' : '连接测试完成',
        description: `上游 ${item.name}（${item.id}）${UPSTREAM_STATUS_LABEL[item.status]}，当前 ${item.tool_count} 个工具${
          item.status_message.trim() === '' ? '' : ` · ${item.status_message.trim()}`
        }。`,
        meta: `${item.status} · ${formatDateTime(item.last_checked_at)}`,
      })
      invalidate()
    },
    onError: (error) => setNotice(noticeFromError(error, '测试连接失败')),
  })

  const toggleMutation = useMutation({
    mutationFn: (item: UpstreamItem) => updateUpstream(item.id, toInput(item, !item.enabled)),
    onSuccess: (item) => {
      setNotice({
        severity: 'success',
        title: item.enabled ? '上游已启用' : '上游已停用',
        description: `上游 ${item.name}（${item.id}）已${item.enabled ? '启用' : '停用'}，router 将${
          item.enabled ? '重新暴露' : '移除'
        }其工具。`,
        meta: undefined,
      })
      invalidate()
    },
    onError: (error) => setNotice(noticeFromError(error, '更新启用状态失败')),
  })

  const deleteMutation = useMutation({
    mutationFn: (item: UpstreamItem) => deleteUpstream(item.id),
    onSuccess: () => {
      setDeleteOpen(false)
      setDeleteError(undefined)
      invalidate()
      back.onClick()
    },
    onError: (error) => setDeleteError(error),
  })

  if (upstreamQuery.isPending) {
    return (
      <PageShell>
        <BackButton label={back.label} onClick={back.onClick} />
        <LoadingState rows={6} label="正在加载上游详情" />
      </PageShell>
    )
  }

  if (upstreamQuery.isError || upstream === undefined) {
    return (
      <PageShell>
        <BackButton label={back.label} onClick={back.onClick} />
        <Card title="上游详情">
          <ErrorState error={upstreamQuery.error ?? new Error(`上游 ${id} 不存在`)} />
        </Card>
      </PageShell>
    )
  }

  const refreshing = refreshMutation.isPending && refreshMutation.variables?.id === upstream.id
  const toggling = toggleMutation.isPending && toggleMutation.variables?.id === upstream.id
  const tools = toolsQuery.data?.tools ?? []

  return (
    <PageShell>
      <BackButton label={back.label} onClick={back.onClick} />
      <NoticeLayer notice={notice} onDismiss={() => setNotice(undefined)} />

      <Card
        title={`${upstream.name} · ${upstream.id}`}
        subtitle={`${UPSTREAM_TRANSPORT_LABEL[upstream.transport]} · 最近探测 ${formatDateTime(
          upstream.last_checked_at,
        )}`}
        actions={
          <div className="row-actions">
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              disabled={refreshing}
              onClick={() => refreshMutation.mutate(upstream)}
            >
              {refreshing ? '测试中…' : '测试连接'}
            </button>
            <button type="button" className="btn btn-secondary btn-sm" onClick={() => setEditing(true)}>
              编辑
            </button>
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              disabled={toggling}
              onClick={() => toggleMutation.mutate(upstream)}
            >
              {toggling ? '保存中…' : upstream.enabled ? '停用' : '启用'}
            </button>
            <button
              type="button"
              className="btn btn-danger btn-sm"
              onClick={() => {
                setDeleteError(undefined)
                setDeleteOpen(true)
              }}
            >
              删除
            </button>
          </div>
        }
      >
        <DetailGrid>
          <DetailField label="上游 ID" mono title={upstream.id}>
            {upstream.id}
          </DetailField>
          <DetailField label="传输" title={upstream.transport}>
            {UPSTREAM_TRANSPORT_LABEL[upstream.transport]}
          </DetailField>
          <DetailField label="目标" mono wide title={targetText(upstream)}>
            {targetText(upstream)}
          </DetailField>
          <DetailField label="分类" title={upstream.category}>
            <CategoryBadge category={upstream.category} />
          </DetailField>
          <DetailField label="状态" title={upstream.status}>
            <UpstreamStatusBadge status={upstream.status} />{' '}
            <Badge tone={upstream.enabled ? 'success' : 'neutral'} dot>
              {upstream.enabled ? '已启用' : '已停用'}
            </Badge>
          </DetailField>
          <DetailField label="工具数" mono>
            {upstream.tool_count}
          </DetailField>
          <DetailField label="超时" mono>
            {upstream.timeout_ms} ms
          </DetailField>
          <DetailField label="状态说明" wide>
            {upstream.status_message.trim() === '' ? DASH : upstream.status_message}
          </DetailField>
        </DetailGrid>
      </Card>

      <Card
        title="授权组"
        subtitle="这些组通过本上游看到工具；逐工具 include/exclude 在组详情的暴露矩阵里维护"
      >
        {toolsQuery.isPending && <LoadingState rows={3} label="正在加载授权组" />}
        {toolsQuery.isError && <ErrorState error={toolsQuery.error} />}
        {toolsQuery.data !== undefined && toolsQuery.data.groups.length === 0 && (
          <EmptyState hint="尚无组被授予本上游；到组详情 → 暴露矩阵中授予后，工具才会进入调用方的 tools/list。" />
        )}
        {toolsQuery.data !== undefined && toolsQuery.data.groups.length > 0 && (
          <div className="detail-badges">
            {toolsQuery.data.groups.map((code) => (
              <EntityLink key={code} kind="group" id={code} className="code-chip">
                {groupIndex.get(code)?.name ?? code}
              </EntityLink>
            ))}
          </div>
        )}
      </Card>

      <Card
        title="工具清单"
        subtitle={
          toolsQuery.data === undefined
            ? '查询中'
            : `${tools.length} 个工具 · 缓存状态 ${UPSTREAM_STATUS_LABEL[toolsQuery.data.status]}`
        }
        flush
      >
        {toolsQuery.isPending && <LoadingState rows={5} label="正在加载上游工具" />}
        {toolsQuery.isError && <ErrorState error={toolsQuery.error} />}
        {toolsQuery.data !== undefined && tools.length === 0 && (
          <EmptyState
            hint="缓存里没有工具。可点「测试连接」触发一次探测；上游失败时这里保持为空。"
            action={
              <button
                type="button"
                className="btn btn-secondary"
                disabled={refreshing}
                onClick={() => refreshMutation.mutate(upstream)}
              >
                测试连接
              </button>
            }
          />
        )}
        {tools.length > 0 && (
          <div className="mcp-upstream-list">
            <div className="table-scroll">
              <table className="changes-table">
                <thead>
                  <tr>
                    <th scope="col">暴露名</th>
                    <th scope="col">上游原名</th>
                    <th scope="col">维护通道</th>
                    <th scope="col">说明</th>
                  </tr>
                </thead>
                <tbody>
                  {tools.map((tool) => (
                    <tr key={tool.name}>
                      <td className="mono" title={tool.exposed_name}>
                        {tool.exposed_name}
                      </td>
                      <td className="mono" title={tool.name}>
                        {tool.name}
                      </td>
                      <td>
                        {tool.admin_only ? <Badge tone="warning">仅 admin</Badge> : DASH}
                      </td>
                      <td className="changes-value">{tool.description || DASH}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </div>
        )}
      </Card>

      {editing && (
        <Modal
          size="lg"
          title={`编辑上游 · ${upstream.name}`}
          subtitle={`上游 id 不可修改：${upstream.id}`}
          onClose={() => setEditing(false)}
        >
          <UpstreamForm
            target={{ mode: 'edit', item: upstream }}
            onCancel={() => setEditing(false)}
            onSaved={(item) => {
              setEditing(false)
              setNotice({
                severity: 'success',
                title: '上游已更新',
                description: `上游 ${item.name}（${item.id}）已保存，当前 ${item.tool_count} 个工具。`,
                meta: `状态 ${item.status} · ${formatDateTime(item.last_checked_at)}`,
              })
              invalidate()
            }}
            onError={setNotice}
          />
        </Modal>
      )}

      {deleteOpen && (
        <ConfirmDialog
          title={`删除上游 · ${upstream.name}`}
          subtitle={`上游 id：${upstream.id}`}
          confirmLabel="确认删除"
          pendingLabel="删除中…"
          tone="danger"
          pending={deleteMutation.isPending}
          error={deleteError}
          errorTitle="删除上游失败"
          onClose={() => {
            setDeleteOpen(false)
            setDeleteError(undefined)
          }}
          onConfirm={() => deleteMutation.mutate(upstream)}
        >
          <p className="hint">
            将删除上游 {upstream.name}（{upstream.id}）。router 会同步移除其 {upstream.tool_count}{' '}
            个工具，调用方之后不再看到或调用这些工具。删除后不可恢复。
          </p>
        </ConfirmDialog>
      )}
    </PageShell>
  )
}
