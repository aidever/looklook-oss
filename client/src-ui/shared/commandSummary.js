/**
 * 命令卡片的公共纯逻辑：多行/heredoc 首行清洗、失败关键报错提取、退出码解析、运行耗时分级。
 */

const HEREDOC_RE = /\s*<<[-~]?\s*(?:['"][A-Za-z0-9_.-]+['"]|[A-Za-z0-9_.-]+).*$/;
const ERROR_LINE_RE = /(?:^|\b)(?:error(?:\[[^\]]+\])?:|fatal:|panic\b|panicked at|exception\b|failed\b|enoent\b|eacces\b|permission denied|command not found|not found:|syntaxerror|typeerror|referenceerror|traceback\b|exit(?:ed with)?\s+(?:code|status))/i;
const EXIT_CODE_RE = /exit(?:ed with)?\s+(?:code|status)\s*:?\s*(-?\d+)/i;

/**
 * 把原始命令拆成摘要与行数信息：
 * - 多行命令只取第一条非空行作为单行摘要，避免把脚本正文或 heredoc 内容挤进单行；
 * - 若首行含 heredoc（`<<'EOF'` / `<<EOF` / `<<-EOF`），把 `<<...` 尾巴去掉，视觉更干净。
 */
export function parseCommandSummary(raw) {
  const normalized = String(raw ?? '').replace(/\r\n?/g, '\n').replace(/\s+$/, '');
  if (!normalized) {
    return { raw: '', summary: '', lines: [], lineCount: 0, isMultiLine: false, isHeredoc: false };
  }
  const lines = normalized.split('\n');
  const firstLine = (lines.find((l) => l.trim().length > 0) ?? lines[0]).trim();
  const isHeredoc = HEREDOC_RE.test(firstLine);
  const summary = (isHeredoc ? firstLine.replace(HEREDOC_RE, '') : firstLine).trim() || firstLine;
  return {
    raw: normalized,
    summary,
    lines,
    lineCount: lines.length,
    isMultiLine: lines.length > 1,
    isHeredoc,
  };
}

/** 运行耗时三级反馈：<30s 普通，30s~119s 轻提醒，>=120s 长耗时高亮 */
export function elapsedTier(secs) {
  const n = Number(secs) || 0;
  if (n >= 120) return 'long';
  if (n >= 30) return 'mid';
  return 'normal';
}

/** 从失败命令的输出中挑出一行最有信息量的报错摘要，供收起态预览 */
export function extractErrorPreview(output, maxLen = 180) {
  const text = String(output ?? '').replace(/\r\n?/g, '\n').trim();
  if (!text) return '';
  const lines = text.split('\n').map((l) => l.trim()).filter(Boolean);
  if (lines.length === 0) return '';
  const hit = lines.find((l) => ERROR_LINE_RE.test(l)) ?? lines[lines.length - 1];
  return hit.length > maxLen ? `${hit.slice(0, maxLen - 1)}…` : hit;
}

/** 尝试从工具结果（extra 或文本）中提取退出码 */
export function extractExitCode(result) {
  if (!result) return null;
  const extraCode = result.extra?.exit_code ?? result.extra?.exitCode;
  if (typeof extraCode === 'number' && Number.isFinite(extraCode)) return extraCode;
  const content = typeof result.content === 'string' ? result.content : '';
  const m = content.match(EXIT_CODE_RE);
  if (m) {
    const n = Number(m[1]);
    if (Number.isFinite(n)) return n;
  }
  return null;
}

// 旧客户端没有上报命令起点时，不把整轮耗时算进命令。
export function commandSeconds(status, now) {
  const start = status?.cmd_started_ms;
  if (!Number.isFinite(start) || start <= 0 || status.cmd_name !== status.activity) return 0;
  return Math.max(0, Math.floor((now - start) / 1000));
}
