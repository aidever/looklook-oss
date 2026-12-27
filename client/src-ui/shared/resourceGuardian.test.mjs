import assert from 'node:assert/strict';
import test from 'node:test';
import { guardianError } from './resourceGuardian.js';

test('资源操作展示业务原因，内部异常不泄露详情', () => {
  const translate = () => '出了点问题，请稍后再试';
  const params = { detail: '设备内存压力较高' };
  assert.equal(guardianError('交给助理排查', { code: 'INVALID_ARGUMENT', params }, translate), '交给助理排查失败：设备内存压力较高');
  assert.equal(guardianError('立即体检', { code: 'INTERNAL', params }, translate), '立即体检失败：出了点问题，请稍后再试');
});

test('断线和超时不误报写操作失败', () => {
  assert.match(guardianError('设置助理自动排查', { status: 0 }, () => '连接中断'), /待确认/);
  assert.match(guardianError('执行清理', { status: 0 }, () => '连接中断'), /核对守护流水/);
  assert.match(guardianError('交给助理排查', { code: 'DEADLINE_EXCEEDED' }, () => '超时'), /先查看助理对话/);
});

test('投递结果未知时保留后端核对提示', () => {
  const detail = '排查请求未确认送达，请查看助理对话。';
  const cause = { code: 'INVALID_ARGUMENT', params: { detail, snapshot: { host: { low_memory_guard: true } } } };
  assert.equal(guardianError('交给助理排查', cause, () => '通用错误'), detail);
});
