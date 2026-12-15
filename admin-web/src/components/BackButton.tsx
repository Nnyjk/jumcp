/**
 * 详情页的返回入口：目标来自链接携带的 `state.from`（含来源筛选），
 * 直接打开详情页时回落到实体列表页；标签写清具体去向，不能只写「返回」。
 */
export function BackButton({ label, onClick }: { label: string; onClick: () => void }) {
  return (
    <div className="view-back">
      <button type="button" className="btn btn-subtle btn-sm" onClick={onClick}>
        ← {label}
      </button>
    </div>
  )
}
