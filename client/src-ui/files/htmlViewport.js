// 模拟的是 CSS 视口，缩放只改变外层变换，避免放大时触发网页重新排版。
export const viewports = { auto: null, phone: [390, 844], tablet: [768, 1024], desktop: [1440, 900] };

export function fitViewport(mode, width, height) {
  const [w, h] = viewports[mode] ?? [width, height];
  const min = Math.min(1, width / w, height / h);
  return { w, h, width, height, min, scale: min, x: (width - w * min) / 2, y: (height - h * min) / 2 };
}

function bound(offset, space) {
  return space >= 0 ? space / 2 : Math.max(space, Math.min(0, offset));
}

// 让原来在两指中点下的内容跟随新的中点。画面小于容器时始终居中。
export function moveViewport(view, factor, from = [view.width / 2, view.height / 2], to = from) {
  const scale = Math.max(view.min, Math.min(3, view.scale * factor));
  const ratio = scale / view.scale;
  return {
    ...view, scale,
    x: bound(to[0] - (from[0] - view.x) * ratio, view.width - view.w * scale),
    y: bound(to[1] - (from[1] - view.y) * ratio, view.height - view.h * scale),
  };
}
