import { lazy, Suspense, useEffect, useRef, useState } from 'react'
import { Navigate, Route, Routes, useLocation } from 'react-router-dom'
import { AuthProvider } from './auth/AuthContext'
import { useAuth } from './auth/session'
import { loginTarget, loginUrl } from './auth/redirect'
import { LoadingState } from './components/PageShell'
import { Sidebar, type NavEntry } from './components/Sidebar'
import { TitleBar } from './components/TitleBar'
import { usePressFeedback } from './motion/usePressFeedback'
import DashboardPage from './pages/dashboard'
import LoginPage, { SessionSplash, SessionUnavailable } from './pages/login'

// 路由级分包：工作台是入口页面保持静态，其余页面按路由懒加载，避免首屏包越过 Rollup 的 500 kB 告警线。
const AuditPage = lazy(() => import('./pages/audit'))
const AdminsPage = lazy(() => import('./pages/admins'))
const GroupsPage = lazy(() => import('./pages/groups'))
const GroupDetailPage = lazy(() => import('./pages/groups/detail'))
const TokensPage = lazy(() => import('./pages/tokens'))
const TokenDetailPage = lazy(() => import('./pages/tokens/detail'))
const ToolsPage = lazy(() => import('./pages/tools'))
const UpstreamsPage = lazy(() => import('./pages/upstreams'))
const UpstreamDetailPage = lazy(() => import('./pages/upstreams/detail'))
const CapabilityDossierPage = lazy(() => import('./pages/capability-dossier'))
const LoopPage = lazy(() => import('./pages/loop'))
const SettingsPage = lazy(() => import('./pages/settings'))
const TokenVisibilityPage = lazy(() => import('./pages/tokens/visibility'))

interface PageMeta extends NavEntry {
  title: string
}

/** 首页是工作台；路由元数据同时驱动侧栏与 TitleBar，避免标题两处维护。 */
const DASHBOARD: PageMeta = {
  to: '/',
  label: '工作台',
  icon: 'dashboard',
  title: '工作台',
}

const NAV_ITEMS: PageMeta[] = [
  DASHBOARD,
  { to: '/loop', label: '治理闭环', icon: 'loop', title: '治理闭环' },
  { to: '/tools', label: '工具', icon: 'tools', title: '工具台账' },
  { to: '/upstreams', label: 'MCP 接入', icon: 'link', title: 'MCP 接入' },
  { to: '/groups', label: '组维护', icon: 'groups', title: '组维护' },
  { to: '/tokens', label: '访问令牌', icon: 'key', title: '访问令牌' },
  // 审核队列是审计页的一个页签，侧栏只保留审计一个入口：两个导航项指向同一路由只会互相干扰。
  { to: '/audit', label: '审计', icon: 'audit', title: '审计' },
  { to: '/settings', label: '系统设置', icon: 'settings', title: '系统设置' },
  { to: '/admins', label: '账户管理', icon: 'account', title: '账户管理' },
]

/** 实体详情页的标题；列表页沿用 NAV_ITEMS，避免侧栏与标题两处各写一份。 */
const DETAIL_TITLES: Array<[prefix: string, title: string]> = [
  ['/capabilities/', '能力档案'],
  ['/groups/', '组详情'],
  ['/tokens/', '令牌详情'],
  ['/upstreams/', '上游详情'],
]

const COLLAPSED_KEY = 'jumcp-admin-nav-collapsed'

function titleForPath(pathname: string): string {
  // 可见性预览也挂在 /tokens/ 下，必须先于「令牌详情」前缀命中。
  if (pathname.startsWith('/tokens/') && pathname.endsWith('/visibility')) return '可见性预览'
  for (const [prefix, title] of DETAIL_TITLES) {
    if (pathname.startsWith(prefix)) return title
  }
  const active = NAV_ITEMS.find((item) =>
    item.to === '/' ? pathname === '/' : pathname.startsWith(item.to),
  )
  return active?.title ?? DASHBOARD.title
}

/**
 * 会话闸门：未登录只能看见登录页，已登录才能进管理台外壳。
 * 管理面用独立端口（容器 8080，线上 52913）同源提供静态产物与 /admin/* 接口，
 * 身份来自 HttpOnly 会话 cookie——前端不持有 Bearer，Authorization 头也不需要注入。
 * 只有 pending（首屏在验会话）与 failed（管理面不可达）会停在闸门内，anonymous 一律重定向登录。
 */
export default function App() {
  return (
    <AuthProvider>
      <AppGate />
    </AuthProvider>
  )
}

function AppGate() {
  const { session, retry } = useAuth()
  const location = useLocation()

  if (session.state === 'pending') return <SessionSplash />
  if (session.state === 'failed') {
    return <SessionUnavailable message={session.message} onRetry={retry} />
  }
  if (session.state === 'anonymous') {
    if (location.pathname === '/login') {
      return (
        <Routes>
          <Route path="/login" element={<LoginPage />} />
          <Route path="*" element={<Navigate to="/login" replace />} />
        </Routes>
      )
    }
    // 保留原始路径：`?from=` 便于刷新/分享，state.from 供无刷新回跳（两者同一份值）。
    return <Navigate to={loginUrl(location)} replace state={{ from: location }} />
  }
  if (location.pathname === '/login') {
    // 登录成功：回到被拦下的原始路径（`?from=` 或 history state），没有则进工作台。
    return <Navigate to={loginTarget(location)} replace />
  }
  return <AdminShell />
}

/**
 * 管理台外壳：侧栏 + TitleBar + content 区。
 * 页面状态全部由 URL 承载（实体 ID、分栏、筛选），刷新/分享/浏览器后退都能还原；
 * 侧栏折叠偏好存 localStorage，存储不可用时按展开渲染——偏好丢失不该白屏。
 * content 区固定 tabIndex=-1：路由切换时把焦点交给它，避免焦点停在已消失的按钮上；同时滚回顶部。
 */
function AdminShell() {
  const { session, signOut } = useAuth()
  // 管理台外壳内注册一次全局按压反馈；登录页不经过这里，因而不会加载按压动效。
  usePressFeedback()
  // AppGate 已保证此处是已登录态；用户名只用于侧栏展示，不参与任何鉴权判断。
  const username = session.state === 'authenticated' ? session.actor.id : ''
  const location = useLocation()
  const [collapsed, setCollapsed] = useState(() => {
    try {
      return window.localStorage.getItem(COLLAPSED_KEY) === '1'
    } catch {
      // 隐私模式/禁用存储时按未折叠渲染，不让整个管理台白屏。
      return false
    }
  })

  useEffect(() => {
    try {
      window.localStorage.setItem(COLLAPSED_KEY, collapsed ? '1' : '0')
    } catch {
      // 折叠偏好只是本地便利设置，写不进去不影响功能。
    }
  }, [collapsed])

  // 跳转链接只改变 hash 不移动键盘焦点：手动把焦点交给 main，下一次 Tab 才从正文开始。
  const focusMain = () => {
    document.getElementById('main-content')?.focus({ preventScroll: true })
  }

  // 换页面（路径变化）时内容换了一屏：滚回顶部，焦点交给 main；仅换 query（分栏/筛选）不动焦点。
  const lastPath = useRef(location.pathname)
  useEffect(() => {
    if (lastPath.current === location.pathname) return
    lastPath.current = location.pathname
    window.scrollTo({ top: 0 })
    focusMain()
  }, [location.pathname])

  return (
    <div className="shell" data-collapsed={collapsed}>
      <a className="skip-link" href="#main-content" onClick={focusMain}>
        跳到主要内容
      </a>
      <Sidebar
        items={NAV_ITEMS}
        collapsed={collapsed}
        username={username}
        onToggleCollapsed={() => setCollapsed((value) => !value)}
        onSignOut={() => {
          // 会话清空后闸门自动跳 /login（带 from），这里不重复导航以免两处竞速。
          void signOut()
        }}
      />
      <div className="shell-main">
        <TitleBar title={titleForPath(location.pathname)} />
        <main className="content" id="main-content" tabIndex={-1}>
          <Suspense
            fallback={
              <div className="page">
                <LoadingState rows={6} label="正在加载页面" />
              </div>
            }
          >
            <Routes>
              <Route path="/" element={<DashboardPage />} />
              {/* 旧深链：/review 落到审计页的「审核队列」页签；/mcp-install 落到接入页的安装目录分栏。 */}
              <Route path="/review" element={<Navigate to="/audit?view=review" replace />} />
              <Route path="/mcp-install" element={<Navigate to="/upstreams?tab=catalog" replace />} />
              {/* 例外与可见性页已并入工具台账（原页只是只读能力清单）。 */}
              <Route path="/exceptions" element={<Navigate to="/tools?tab=managed" replace />} />
              <Route path="/tools" element={<ToolsPage />} />
              <Route path="/loop" element={<LoopPage />} />
              <Route path="/upstreams" element={<UpstreamsPage />} />
              <Route path="/upstreams/:id" element={<UpstreamDetailPage />} />
              <Route path="/capabilities/:id" element={<CapabilityDossierPage />} />
              <Route path="/groups" element={<GroupsPage />} />
              <Route path="/groups/:code" element={<GroupDetailPage />} />
              <Route path="/tokens" element={<TokensPage />} />
              <Route path="/tokens/:id/visibility" element={<TokenVisibilityPage />} />
              <Route path="/tokens/:id" element={<TokenDetailPage />} />
              <Route path="/audit" element={<AuditPage />} />
              <Route path="/settings" element={<SettingsPage />} />
              <Route path="/admins" element={<AdminsPage />} />
              <Route path="*" element={<DashboardPage />} />
            </Routes>
          </Suspense>
        </main>
      </div>
    </div>
  )
}
