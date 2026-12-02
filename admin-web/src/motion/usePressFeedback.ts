import { useEffect } from 'react'
import { gsap } from 'gsap'
import { MOTION_DURATION, MOTION_EASE, prefersReducedMotion } from './useGsap'

/**
 * 可按压控件的统一命中范围。
 * 用事件委托而不是给每个按钮挂 hook：按钮散落在几十个页面、列表行和弹窗里，动态挂载的节点
 * 无法提前绑定，一处 document 委托才能覆盖后续新增的控件，也避免几百个监听器实例。
 */
const PRESS_TARGET =
  '.btn, .tab, .segmented button, .theme-option, .modal-close, .nav-collapse, .nav-link'

/**
 * 只在 transform 上做缩放：按下"跟手"需要 0.09s 内到 0.96，回弹用全站统一的 0.18s 缓动；
 * 缩放走合成层，不触发布局，也不引入 Material 式水波纹。
 */
const PRESS_DURATION = 0.09
const PRESS_SCALE = 0.96

function isPressTarget(target: EventTarget | null): HTMLElement | null {
  if (!(target instanceof Element)) return null
  const el = target.closest<HTMLElement>(PRESS_TARGET)
  if (el === null) return null
  // 禁用控件不接受任何输入，按下态也不该出现。
  return el.matches(':disabled, [aria-disabled="true"]') ? null : el
}

/**
 * 管理台外壳内的一次性全局按压反馈：登录页不装，避免未鉴权页也跑动画。
 * 指针与键盘共用同一份"当前按下的元素"记录，两者不会叠加成两段动画。
 */
export function usePressFeedback(): void {
  useEffect(() => {
    // 减少动态效果是系统级无障碍偏好，按压缩放同样属于运动，整体不注册。
    if (prefersReducedMotion()) return

    let pressed: { el: HTMLElement; source: 'pointer' | 'keyboard' } | null = null

    const release = (source?: 'pointer' | 'keyboard') => {
      if (pressed === null) return
      // 指针抬起不该打断键盘按住的状态，反之亦然——两种输入各自收自己的尾。
      if (source !== undefined && pressed.source !== source) return
      const el = pressed.el
      pressed = null
      gsap.to(el, {
        scale: 1,
        duration: MOTION_DURATION.fast,
        ease: MOTION_EASE,
        // clearProps 在回弹结束后清掉内联 transform，否则残留的 scale(1) 会让后续动画的初始值失真。
        clearProps: 'transform',
        overwrite: 'auto',
      })
    }

    const press = (el: HTMLElement, source: 'pointer' | 'keyboard') => {
      // 同一元素已被另一种输入按下（指针按着又按了键）时不重启动画，避免手势叠加。
      if (pressed?.el === el) return
      // 旧的按下态没等到抬起（指针移出后按键、拖拽离开等）时先回弹，防止元素永久停在缩小态。
      release()
      pressed = { el, source }
      gsap.to(el, {
        scale: PRESS_SCALE,
        duration: PRESS_DURATION,
        ease: 'power1.out',
        // 只做 2D 缩放：不进 translate3d 的 3D 上下文，computed transform 保持标准 matrix。
        force3D: false,
        overwrite: 'auto',
      })
    }

    const onPointerDown = (event: PointerEvent) => {
      // 只响应主键：右键/中键的菜单与滚动不该带出按压。
      if (event.button !== 0) return
      const el = isPressTarget(event.target)
      if (el !== null) press(el, 'pointer')
    }

    // pointerup、pointercancel 都意味着这次按压结束；pointerup 可能落在别处，统一释放当前记录。
    const onPointerEnd = () => release('pointer')

    // pointerleave 不冒泡，用捕获阶段拿到；只有离开被按下的元素本身才回弹，
    // 从按钮内的图标/文字移到按钮另一处不属于离开按钮。
    const onPointerLeave = (event: PointerEvent) => {
      if (event.target === pressed?.el) release('pointer')
    }

    const onKeyDown = (event: KeyboardEvent) => {
      // Enter/Space 是按钮的激活键；长按的重复 keydown 不反复起动画，按住一次就保持按下态。
      if (event.repeat || (event.key !== 'Enter' && event.key !== ' ')) return
      const el = isPressTarget(event.target)
      if (el !== null) press(el, 'keyboard')
    }

    const onKeyUp = (event: KeyboardEvent) => {
      if (event.key !== 'Enter' && event.key !== ' ') return
      release('keyboard')
    }

    document.addEventListener('pointerdown', onPointerDown)
    document.addEventListener('pointerup', onPointerEnd)
    document.addEventListener('pointercancel', onPointerEnd)
    document.addEventListener('pointerleave', onPointerLeave, true)
    document.addEventListener('keydown', onKeyDown)
    document.addEventListener('keyup', onKeyUp)

    // 清理与注册严格成对：StrictMode 的挂载-清理-重挂载不会留下重复监听。
    return () => {
      document.removeEventListener('pointerdown', onPointerDown)
      document.removeEventListener('pointerup', onPointerEnd)
      document.removeEventListener('pointercancel', onPointerEnd)
      document.removeEventListener('pointerleave', onPointerLeave, true)
      document.removeEventListener('keydown', onKeyDown)
      document.removeEventListener('keyup', onKeyUp)
    }
  }, [])
}
