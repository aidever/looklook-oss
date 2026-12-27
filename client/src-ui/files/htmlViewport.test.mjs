import test from 'node:test';
import assert from 'node:assert/strict';
import { fitViewport, moveViewport } from './htmlViewport.js';

test('自适应使用容器大小，设备视角完整显示且不放大', () => {
  const auto = fitViewport('auto', 372, 690);
  assert.deepEqual([auto.w, auto.h, auto.scale], [372, 690, 1]);
  for (const [mode, width, height] of [['phone', 390, 844], ['tablet', 768, 1024], ['desktop', 1440, 900]]) {
    for (const [w, h] of [[320, 610], [844, 300], [1920, 1080]]) {
      const view = fitViewport(mode, w, h);
      assert.deepEqual([view.w, view.h, view.scale], [width, height, Math.min(1, w / width, h / height)]);
    }
  }
});

test('双指缩放保持指下位置，拖动不越界，缩回后重新居中', () => {
  const fit = fitViewport('desktop', 360, 600);
  const zoom = moveViewport(fit, 4, [150, 300], [170, 310]);
  assert.deepEqual([zoom.scale, zoom.x, zoom.y], [1, -430, -140]);
  const edge = moveViewport(zoom, 1, [0, 0], [-2000, 500]);
  assert.deepEqual([edge.x, edge.y], [-1080, 0]);
  assert.deepEqual(moveViewport(edge, 0.01), fit);
  assert.equal(moveViewport(zoom, 100).scale, 3);
});
