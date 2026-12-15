import { useMemo, useState } from 'react'
import { Link, useParams } from 'react-router-dom'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  deleteAccessToken,
  fetchAccessTokens,
  reissueAccessToken,
  revokeAccessToken,
} from '../../api/admin'
import { indexGroups, indexRoles, useGroupsQuery, useRolesQuery } from '../../api/queries'
import type { AccessTokenCreated, AccessTokenItem } from '../../api/types'
import { Badge } from '../../components/Badge'
import { BackButton } from '../../components/BackButton'
import { Card } from '../../components/Card'
import { DetailField, DetailGrid } from '../../components/DetailGrid'
import { NoticeLayer } from '../../components/NoticeLayer'
import { EmptyState, ErrorState, LoadingState, PageShell } from '../../components/PageShell'
import { DASH, formatDateTime } from '../../format'
import { STATUS_TONE, TOKEN_STATUS_LABEL } from '../../labels'
import { EntityLink } from '../../components/EntityLink'
import { paths, useBackTarget } from '../../navigation'
import { noticeMessage, type Notice } from '../../notice'
import { TokenDialogs } from './TokenDialogs'
import { copyToClipboard, mcpConfigJson, tokenDeleteMessage } from './tokenConfig'

/**
 * 令牌详情：列表卡片只给摘要，这里补齐角色/组/内置工具/时间线，并提供与列表一致的生命周期操作。
 * 没有单条 GET 接口，整份列表一次拉全后按 id 取；列表本身不分页。
 */
export default function TokenDetailPage() {
  const { id = '' } = useParams()
  const queryClient = useQueryClient()
  const back = useBackTarget('/tokens')
  const [notice, setNotice] = useState<Notice | undefined>(undefined)
  const [editTarget, setEditTarget] = useState<AccessTokenItem | null>(null)
  const [created, setCreated] = useState<AccessTokenCreated | null>(null)
  const [deleteTarget, setDeleteTarget] = useState<AccessTokenItem | null>(null)
  const [deleteError, setDeleteError] = useState<string | undefined>(undefined)
  const [revokeTarget, setRevokeTarget] = useState<AccessTokenItem | null>(null)
  const [revokeError, setRevokeError] = useState<string | undefined>(undefined)
  const [reissueTarget, setReissueTarget] = useState<AccessTokenItem | null>(null)
  const [reissueError, setReissueError] = useState<string | undefined>(undefined)
  /** 明文只来自本次会话的创建/重签响应，刷新即丢失，不写任何持久存储。 */
  const [knownSecrets, setKnownSecrets] = useState<Record<string, string>>({})

  const tokensQuery = useQuery({
    queryKey: ['access-tokens'],
    queryFn: ({ signal }) => fetchAccessTokens(signal),
  })
  const groupsQuery = useGroupsQuery()
  const rolesQuery = useRolesQuery()
  const groupIndex = useMemo(() => indexGroups(groupsQuery.data), [groupsQuery.data])
  const roleIndex = useMemo(() => indexRoles(rolesQuery.data), [rolesQuery.data])
  const token = tokensQuery.data?.items.find((item) => item.id === id)

  const refresh = () => {
    void queryClient.invalidateQueries({ queryKey: ['access-tokens'] })
    void queryClient.invalidateQueries({ queryKey: ['groups'] })
  }

  const copyConfig = async (item: AccessTokenItem, secret: string) => {
    const copied = await copyToClipboard(mcpConfigJson(secret))
    setNotice(
      copied
        ? {
            severity: 'success',
            title: 'MCP 接入配置已复制',
            description: `${item.name} 的 HTTP 接入配置已写入剪贴板。`,
            meta: undefined,
          }
        : {
            severity: 'danger',
            title: '复制失败',
            description: '请确认页面在 HTTPS 或本机地址下，并允许剪贴板权限后重试。',
            meta: undefined,
          },
    )
  }

  const reissueMutation = useMutation({
    mutationFn: (item: AccessTokenItem) => reissueAccessToken(item.id),
    onSuccess: (result) => {
      setReissueTarget(null)
      setReissueError(undefined)
      setKnownSecrets((current) => ({ ...current, [result.item.id]: result.token }))
      setCreated(result)
      refresh()
    },
    onError: (error) => setReissueError(noticeMessage(error, '重新签发访问令牌失败')),
  })

  const revokeMutation = useMutation({
    mutationFn: (item: AccessTokenItem) => revokeAccessToken(item.id),
    onSuccess: (item) => {
      setRevokeTarget(null)
      setRevokeError(undefined)
      setNotice({
        severity: 'success',
        title: '访问令牌已撤销',
        description: `访问令牌 ${item.name}（${item.token_prefix}）已撤销。`,
        meta: undefined,
      })
      refresh()
    },
    onError: (error) => setRevokeError(noticeMessage(error, '撤销访问令牌失败')),
  })

  const deleteMutation = useMutation({
    mutationFn: (item: AccessTokenItem) => deleteAccessToken(item.id),
    onSuccess: () => {
      setDeleteTarget(null)
      setDeleteError(undefined)
      refresh()
      setNotice({
        severity: 'success',
        title: '访问令牌已删除',
        description: '记录已删除，关联的审计事件仍保留。',
        meta: undefined,
      })
      back.onClick()
    },
    onError: (error) => setDeleteError(tokenDeleteMessage(error)),
  })

  if (tokensQuery.isPending) {
    return (
      <PageShell>
        <BackButton label={back.label} onClick={back.onClick} />
        <LoadingState rows={6} label="正在加载访问令牌" />
      </PageShell>
    )
  }

  if (tokensQuery.isError) {
    return (
      <PageShell>
        <BackButton label={back.label} onClick={back.onClick} />
        <Card title="令牌详情">
          <ErrorState error={tokensQuery.error} />
        </Card>
      </PageShell>
    )
  }

  if (token === undefined) {
    return (
      <PageShell>
        <BackButton label={back.label} onClick={back.onClick} />
        <Card title="令牌详情">
          <EmptyState hint={`访问令牌 ${id} 不存在，或已被删除。`} />
        </Card>
      </PageShell>
    )
  }

  return (
    <PageShell>
      <BackButton label={back.label} onClick={back.onClick} />
      <NoticeLayer notice={notice} onDismiss={() => setNotice(undefined)} />

      <Card
        title={token.name}
        subtitle={`${token.token_prefix} · ${TOKEN_STATUS_LABEL[token.status] ?? token.status}`}
        actions={
          <div className="row-actions">
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              onClick={() => {
                setNotice(undefined)
                setEditTarget(token)
              }}
            >
              编辑
            </button>
            <button
              type="button"
              className="btn btn-secondary btn-sm"
              disabled={token.status !== 'active'}
              title={token.status === 'active' ? '复制 MCP 接入配置；无明文时先重新签发' : '仅生效中的令牌可接入'}
              onClick={() => {
                setNotice(undefined)
                const secret = knownSecrets[token.id]
                if (secret !== undefined) {
                  void copyConfig(token, secret)
                } else {
                  setReissueError(undefined)
                  setReissueTarget(token)
                }
              }}
            >
              MCP 接入
            </button>
            <Link
              className="btn btn-secondary btn-sm"
              to={paths.tokenVisibility(token.id)}
            >
              可见性预览
            </Link>
            <Link
              className="btn btn-secondary btn-sm"
              to={paths.audit({ token_id: token.id })}
            >
              调用记录
            </Link>
            {token.status === 'active' ? (
              <button
                type="button"
                className="btn btn-danger btn-sm"
                onClick={() => {
                  setNotice(undefined)
                  setRevokeError(undefined)
                  setRevokeTarget(token)
                }}
              >
                撤销
              </button>
            ) : (
              <button
                type="button"
                className="btn btn-danger btn-sm"
                onClick={() => {
                  setNotice(undefined)
                  setDeleteError(undefined)
                  setDeleteTarget(token)
                }}
              >
                删除
              </button>
            )}
          </div>
        }
      >
        <DetailGrid>
          <DetailField label="令牌 ID" mono title={token.id}>
            {token.id}
          </DetailField>
          <DetailField label="状态" title={token.status}>
            <Badge tone={STATUS_TONE[token.status] ?? 'neutral'} dot>
              {TOKEN_STATUS_LABEL[token.status] ?? token.status}
            </Badge>{' '}
            {token.revoked_at === null ? '' : `撤销于 ${formatDateTime(token.revoked_at)}`}
          </DetailField>
          <DetailField label="租户" mono>
            {token.tenant}
          </DetailField>
          <DetailField label="来源" mono>
            {token.source || DASH}
          </DetailField>
          <DetailField label="调用者" mono>
            {token.caller || DASH}
          </DetailField>
          <DetailField label="角色" title={token.role}>
            {roleIndex.get(token.role)?.name ?? token.role}
          </DetailField>
          <DetailField label="授权组" wide>
            {token.groups.length === 0 ? (
              DASH
            ) : (
              <span className="detail-badges">
                {token.groups.map((code) => (
                  <EntityLink key={code} kind="group" id={code}>
                    {groupIndex.get(code)?.name ?? code}
                  </EntityLink>
                ))}
              </span>
            )}
          </DetailField>
          <DetailField label="创建人" mono>
            {token.created_by || DASH}
          </DetailField>
          <DetailField label="创建时间" mono>
            {formatDateTime(token.created_at)}
          </DetailField>
          <DetailField label="到期时间" mono>
            {token.expires_at === null ? '永不过期' : formatDateTime(token.expires_at)}
          </DetailField>
          <DetailField label="最近使用" mono>
            {formatDateTime(token.last_used_at)}
          </DetailField>
        </DetailGrid>
      </Card>

      <TokenDialogs
        createOpen={false}
        onCloseCreate={() => undefined}
        editTarget={editTarget}
        onCloseEdit={() => setEditTarget(null)}
        roles={rolesQuery.data?.items ?? []}
        groups={groupsQuery.data?.items ?? []}
        onSaved={(result) => {
          if ('token' in result) {
            setKnownSecrets((current) => ({ ...current, [result.item.id]: result.token }))
            setCreated(result)
          } else {
            setEditTarget(null)
            setNotice({
              severity: 'success',
              title: '访问令牌已保存',
              description: `${result.name} 的名称、组与到期时间已更新，密钥保持不变。`,
              meta: undefined,
            })
          }
          refresh()
        }}
        created={created}
        onCloseCreated={() => setCreated(null)}
        deleteTarget={deleteTarget}
        deleteError={deleteError}
        deletePending={deleteMutation.isPending}
        onDelete={(item) => deleteMutation.mutate(item)}
        onCloseDelete={() => {
          setDeleteTarget(null)
          setDeleteError(undefined)
        }}
        revokeTarget={revokeTarget}
        revokeError={revokeError}
        revokePending={revokeMutation.isPending}
        onRevoke={(tokenId) => {
          const item = token.id === tokenId ? token : undefined
          if (item !== undefined) revokeMutation.mutate(item)
        }}
        onCloseRevoke={() => {
          setRevokeTarget(null)
          setRevokeError(undefined)
        }}
        reissueTarget={reissueTarget}
        reissueError={reissueError}
        reissuePending={reissueMutation.isPending}
        onReissue={(item) => reissueMutation.mutate(item)}
        onCloseReissue={() => {
          setReissueTarget(null)
          setReissueError(undefined)
        }}
      />
    </PageShell>
  )
}
