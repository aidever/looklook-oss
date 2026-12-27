// 只显示资源接口明确给用户的业务提示，内部异常仍走通用翻译。
export function guardianError(action, error, translate) {
  const detail = error?.code === 'INVALID_ARGUMENT' && error.params?.detail;
  const reason = typeof detail === 'string' && detail.trim() ? detail.trim() : translate(error);
  const uncertain = error?.status === 0 || error?.code === 'DEADLINE_EXCEEDED';
  if (uncertain && (action === '设置助理自动排查' || action === '切换自动守护')) return '设置保存结果待确认，请核对当前设备的开关状态。';
  if (uncertain && action === '执行清理') return `清理结果待确认：${reason}。请先核对守护流水，避免重复执行。`;
  if (action === '交给助理排查' && error?.params?.snapshot) return reason;
  if (uncertain && action === '交给助理排查') return `排查请求是否送达待确认：${reason}。请先查看助理对话。`;
  return `${action}失败：${reason}`;
}
